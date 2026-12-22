// The create post page's flow as a pure state machine: a newer choice always wins, a stale step
// can neither set the media id nor leave a preview behind, and leaving the page stops everything.
import { describe, expect, it } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { MediaView } from '#lib/api/types.ts';
import { initialFlow, step, type Effect, type FlowEvent, type FlowState } from './post_flow.ts';
import { UploadFailure } from './upload.ts';

const now = new Date('2026-12-06T12:00:00Z');
const fileA = new File(['a'], 'a.jpg');
const fileB = new File(['b'], 'b.jpg');
const blobA = new Blob(['A'], { type: 'image/jpeg' });
const blobB = new Blob(['B'], { type: 'image/jpeg' });

function media(id: string, state: MediaView['state'], failure: string | null = null): MediaView {
	return {
		id,
		kind: 'image',
		state,
		failure: failure as MediaView['failure'],
		width: null,
		height: null,
		duration_ms: null,
		thumbhash: null,
		renditions: [],
		poster: null,
		hls: null
	};
}

// Runs events through the machine, keeping every effect and the object URLs still alive (made by
// a prepared event, revoked by a revoke effect).
function run(events: (FlowEvent | ((s: FlowState) => FlowEvent))[], start = initialFlow(null)) {
	let state = start;
	const effects: Effect[] = [];
	const live = new Set<string>();
	for (const e of events) {
		const event = typeof e === 'function' ? e(state) : e;
		if (event.type === 'prepared') live.add(event.url);
		const out = step(state, event, now);
		state = out.state;
		for (const fx of out.effects) {
			effects.push(fx);
			if (fx.type === 'revoke') live.delete(fx.url);
		}
	}
	return { state, effects, live };
}

const prepared = (gen: number, blob: Blob, url: string): FlowEvent => ({
	type: 'prepared',
	gen,
	blob,
	url
});

describe('a newer choice wins', () => {
	it('A then B while A is being prepared: only B is uploaded, A leaves no preview', () => {
		const { state, effects, live } = run([
			{ type: 'choose', file: fileA },
			{ type: 'choose', file: fileB },
			prepared(1, blobA, 'blob:a'),
			prepared(2, blobB, 'blob:b')
		]);
		const uploads = effects.filter((e) => e.type === 'upload');
		expect(uploads).toEqual([{ type: 'upload', gen: 2, blob: blobB, uploadId: null }]);
		expect(state.preview).toBe('blob:b');
		expect([...live]).toEqual(['blob:b']);
	});

	it('A then B while A uploads: A is aborted and revoked at once, its late answers change nothing, and only B can be posted', () => {
		const { state, effects, live } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'progress', gen: 1, sent: 10, total: 100 },
			{ type: 'choose', file: fileB },
			{ type: 'uploaded', gen: 1, media: media('A', 'ready') },
			{ type: 'upload_failed', gen: 1, error: new DOMException('aborted', 'AbortError') },
			prepared(2, blobB, 'blob:b'),
			{ type: 'uploaded', gen: 2, media: media('B', 'ready') },
			{ type: 'submit', caption: 'hi' }
		]);
		const i = effects.findIndex((e) => e.type === 'prepare' && e.gen === 2);
		expect(effects.slice(0, i)).toContainEqual({ type: 'abort', gen: 1 });
		expect(effects.slice(0, i)).toContainEqual({ type: 'revoke', url: 'blob:a' });
		expect(state.status).not.toContain('cancelled');
		const posts = effects.filter((e) => e.type === 'post');
		expect(posts).toEqual([{ type: 'post', gen: 2, mediaId: 'B', caption: 'hi' }]);
		expect([...live]).toEqual(['blob:b']);
	});

	it('Share does nothing until the current choice is uploaded, and only once', () => {
		const { effects } = run([
			{ type: 'choose', file: fileA },
			{ type: 'submit', caption: '' },
			prepared(1, blobA, 'blob:a'),
			{ type: 'submit', caption: '' },
			{ type: 'uploaded', gen: 1, media: media('A', 'ready') },
			{ type: 'submit', caption: '' },
			{ type: 'submit', caption: '' }
		]);
		expect(effects.filter((e) => e.type === 'post')).toHaveLength(1);
	});
});

describe('leaving the page', () => {
	it('stops a choice still being prepared: no upload starts and its preview is revoked', () => {
		const { effects, live } = run([
			{ type: 'choose', file: fileA },
			{ type: 'leave' },
			prepared(1, blobA, 'blob:a')
		]);
		expect(effects.some((e) => e.type === 'upload')).toBe(false);
		expect(live.size).toBe(0);
	});

	it('aborts an upload in flight and revokes its preview', () => {
		const { effects, live } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'leave' }
		]);
		expect(effects).toContainEqual({ type: 'abort', gen: 1 });
		expect(live.size).toBe(0);
	});
});

describe('the medium on the server', () => {
	it('a failed image job shows its reason and returns to choosing', () => {
		const { state, live } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'uploaded', gen: 1, media: media('A', 'failed', 'corrupt') }
		]);
		expect(state.phase).toBe('empty');
		expect(state.mediaId).toBeNull();
		expect(state.alert).toBe('The file is damaged.');
		expect(live.size).toBe(0);
	});

	it('a medium still processing can be shared, says so, and is watched', () => {
		const { state, effects } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'uploaded', gen: 1, media: media('A', 'uploaded') }
		]);
		expect(state.phase).toBe('uploaded');
		expect(state.status).toBe(
			'Photo uploaded. It is still being processed: you can share it now, and the post appears when processing ends.'
		);
		expect(effects).toContainEqual({ type: 'watch', gen: 1, mediaId: 'A' });
	});

	it('a photo that fails as too small is called a photo, not a video', () => {
		const { state } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'uploaded', gen: 1, media: media('A', 'failed', 'too_small') }
		]);
		expect(state.alert).toBe('The photo is too small.');
	});

	it('a watched medium that fails before Share returns to choosing with its reason', () => {
		const { state } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'uploaded', gen: 1, media: media('A', 'processing') },
			{ type: 'media', gen: 1, media: media('A', 'failed', 'too_many_pixels') }
		]);
		expect(state.phase).toBe('empty');
		expect(state.mediaId).toBeNull();
		expect(state.alert).toBe('The photo has too many pixels.');
	});

	it('a 404 from POST /posts clears the medium and returns to choosing', () => {
		const { state, live } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'uploaded', gen: 1, media: media('A', 'ready') },
			{ type: 'submit', caption: '' },
			{ type: 'post_failed', gen: 1, error: new ApiFailure('not_found', 404, 'x') }
		]);
		expect(state.phase).toBe('empty');
		expect(state.mediaId).toBeNull();
		expect(state.alert).toBe('The uploaded photo is no longer available. Choose it again.');
		expect(live.size).toBe(0);
	});
});

describe('too many unfinished posts', () => {
	const cap = () => new ApiFailure('conflict', 409, 'x', null, { limit: 'unpublished' });

	it('says the sentence of PRD section 6 with a link to the profile, and keeps the photo', () => {
		const { state, effects } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'uploaded', gen: 1, media: media('A', 'ready') },
			{ type: 'submit', caption: '' },
			{ type: 'post_failed', gen: 1, error: cap() }
		]);
		expect(state.phase).toBe('uploaded');
		expect(state.mediaId).toBe('A');
		expect(state.alert).toBe(
			'You have 50 posts that are processing or failed. Delete the failed ones from your profile, then share again.'
		);
		expect(state.alertLink).toBe('profile');
		expect(effects).toContainEqual({ type: 'focus', id: 'new-alert' });
	});

	it('links nothing for any other failure, and a later share clears the link', () => {
		const { state } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'uploaded', gen: 1, media: media('A', 'ready') },
			{ type: 'submit', caption: '' },
			{ type: 'post_failed', gen: 1, error: cap() },
			{ type: 'submit', caption: '' },
			{ type: 'post_failed', gen: 1, error: new ApiFailure('internal', 500, 'x') }
		]);
		expect(state.alertLink).toBeNull();
	});
});

describe('a stalled upload', () => {
	it('keeps the prepared photo and the upload id, and Try again resumes the same upload', () => {
		const { state, effects } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'upload_failed', gen: 1, error: new UploadFailure('network', null, '7') },
			{ type: 'retry' }
		]);
		expect(state.phase).toBe('uploading');
		expect(state.preview).toBe('blob:a');
		expect(effects.filter((e) => e.type === 'upload').at(-1)).toEqual({
			type: 'upload',
			gen: 1,
			blob: blobA,
			uploadId: '7'
		});
	});

	it('shows the failure and the Try again state', () => {
		const { state } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'upload_failed', gen: 1, error: new UploadFailure('network', null, '7') }
		]);
		expect(state.phase).toBe('stalled');
		expect(state.alert).toBe('The upload kept failing. Check your connection and try again.');
	});

	it('keeps the photo for Try again when the user has too many open uploads', () => {
		const { state, effects } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'upload_failed', gen: 1, error: new UploadFailure('open_uploads', 30) }
		]);
		expect(state.phase).toBe('stalled');
		expect(state.preview).toBe('blob:a');
		expect(state.alert).toContain('too many unfinished uploads');
		expect(effects).toContainEqual({ type: 'lock', ms: 30_000 });
	});

	it('cancel ends it, revokes the preview and says so', () => {
		const { state, live } = run([
			{ type: 'choose', file: fileA },
			prepared(1, blobA, 'blob:a'),
			{ type: 'cancel' }
		]);
		expect(state.phase).toBe('empty');
		expect(state.status).toBe('Upload cancelled.');
		expect(live.size).toBe(0);
	});
});
