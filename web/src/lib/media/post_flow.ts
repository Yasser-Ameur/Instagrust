// The create post page's flow as a pure state machine: events in, the next state and the effects
// to run out; the page runs the effects (src/routes/(app)/new/+page.svelte) and sends their
// outcomes back as events.
//
// Every choice of a photo starts a new generation. Its effects carry the generation, and an
// event from an older one is ignored, except that its preview URL is revoked; choosing again,
// cancelling or leaving aborts the running generation and revokes its preview at once. So a stale
// preparation or upload can neither set the media id nor enable Share, only the current choice
// can reach POST /posts, and exactly one preview URL is alive at a time.
import { ApiFailure } from '#lib/api/client.ts';
import type { MediaView, StorageView } from '#lib/api/types.ts';
import { retryWait } from '#lib/auth/errors.ts';
import {
	mediaFailureMessage,
	normalizeMessage,
	postMessage,
	UNPUBLISHED_CAP,
	progressAnnouncement,
	quotaBlock,
	quotaMessage,
	uploadMessage
} from './messages.ts';
import { NormalizeError } from './normalize.ts';
import { captionProblem } from './text.ts';
import { UploadFailure } from './upload.ts';

export type Phase =
	'empty' | 'preparing' | 'uploading' | 'stalled' | 'uploaded' | 'posting' | 'posted' | 'left';

export type FlowState = {
	gen: number;
	phase: Phase;
	preview: string | null;
	blob: Blob | null;
	uploadId: string | null;
	mediaId: string | null;
	sent: number;
	total: number;
	announced: number;
	alert: string;
	status: string;
	captionError: string;
	storage: StorageView | null;
	// What part of the alert is a link: the profile, for the cap on unfinished posts.
	alertLink: 'profile' | null;
};

export type Effect =
	| { type: 'prepare'; gen: number; file: File }
	| { type: 'upload'; gen: number; blob: Blob; uploadId: string | null }
	| { type: 'abort'; gen: number }
	| { type: 'revoke'; url: string }
	| { type: 'watch'; gen: number; mediaId: string }
	| { type: 'post'; gen: number; mediaId: string; caption: string }
	| { type: 'open_profile' }
	| { type: 'lock'; ms: number }
	| { type: 'focus'; id: 'new-alert' | 'new-caption' }
	| { type: 'refresh_storage' };

export type FlowEvent =
	| { type: 'choose'; file: File }
	| { type: 'prepared'; gen: number; blob: Blob; url: string }
	| { type: 'prepare_failed'; gen: number; error: unknown }
	| { type: 'progress'; gen: number; sent: number; total: number }
	| { type: 'uploaded'; gen: number; media: MediaView }
	| { type: 'upload_failed'; gen: number; error: unknown }
	| { type: 'media'; gen: number; media: MediaView }
	| { type: 'cancel' }
	| { type: 'retry' }
	| { type: 'submit'; caption: string }
	| { type: 'posted'; gen: number }
	| { type: 'post_failed'; gen: number; error: unknown }
	| { type: 'storage'; storage: StorageView | null }
	| { type: 'leave' };

export function initialFlow(storage: StorageView | null): FlowState {
	return {
		gen: 0,
		phase: 'empty',
		preview: null,
		blob: null,
		uploadId: null,
		mediaId: null,
		sent: 0,
		total: 0,
		announced: -1,
		alert: '',
		status: '',
		captionError: '',
		storage,
		alertLink: null
	};
}

const READY = 'Photo uploaded. Add a caption, then share it.';
const PROCESSING =
	'Photo uploaded. It is still being processed: you can share it now, and the post appears when processing ends.';
const PROCESSED = 'The photo is processed and ready to share.';
const GONE = 'The uploaded photo is no longer available. Choose it again.';

function isAbort(e: unknown): boolean {
	return e instanceof Error && e.name === 'AbortError';
}

type Out = { state: FlowState; effects: Effect[] };

// Back to choosing, the current preview revoked, with a sentence for the user.
function toChoosing(state: FlowState, alert: string, effects: Effect[] = []): Out {
	const out: Effect[] = [...effects];
	if (state.preview) out.push({ type: 'revoke', url: state.preview });
	if (alert) out.push({ type: 'focus', id: 'new-alert' });
	return {
		state: {
			...state,
			phase: 'empty',
			preview: null,
			blob: null,
			uploadId: null,
			mediaId: null,
			alert,
			status: ''
		},
		effects: out
	};
}

export function step(state: FlowState, event: FlowEvent, now: Date): Out {
	const out = next(state, event, now);
	const alertLink = out.state.alert === UNPUBLISHED_CAP ? 'profile' : null;
	return out.state.alertLink === alertLink ? out : { ...out, state: { ...out.state, alertLink } };
}

function next(state: FlowState, event: FlowEvent, now: Date): Out {
	const same = (s: FlowState) => ({ state: s, effects: [] });
	if (state.phase === 'left') {
		// After leaving, only revoke what a late preparation made.
		return {
			state,
			effects: event.type === 'prepared' ? [{ type: 'revoke', url: event.url }] : []
		};
	}
	const busy =
		state.phase === 'preparing' || state.phase === 'uploading' || state.phase === 'stalled';
	switch (event.type) {
		case 'storage':
			return same({ ...state, storage: event.storage });

		case 'choose': {
			if (state.phase === 'posting' || state.phase === 'posted') return same(state);
			const effects: Effect[] = [];
			if (busy || state.phase === 'uploaded') effects.push({ type: 'abort', gen: state.gen });
			if (state.preview) effects.push({ type: 'revoke', url: state.preview });
			const gen = state.gen + 1;
			effects.push({ type: 'prepare', gen, file: event.file });
			return {
				state: {
					...state,
					gen,
					phase: 'preparing',
					preview: null,
					blob: null,
					uploadId: null,
					mediaId: null,
					sent: 0,
					total: 0,
					announced: -1,
					alert: '',
					status: 'Preparing the photo.'
				},
				effects
			};
		}

		case 'prepared': {
			if (event.gen !== state.gen || state.phase !== 'preparing')
				return { state, effects: [{ type: 'revoke', url: event.url }] };
			const quota = quotaBlock(state.storage, event.blob.size);
			if (quota)
				return toChoosing(state, quotaMessage(quota, state.storage, now), [
					{ type: 'revoke', url: event.url }
				]);
			return {
				state: {
					...state,
					phase: 'uploading',
					preview: event.url,
					blob: event.blob,
					sent: 0,
					total: event.blob.size
				},
				effects: [{ type: 'upload', gen: state.gen, blob: event.blob, uploadId: null }]
			};
		}

		case 'prepare_failed': {
			if (event.gen !== state.gen || state.phase !== 'preparing') return same(state);
			const e =
				event.error instanceof NormalizeError ? event.error : new NormalizeError('unreadable');
			return toChoosing(state, normalizeMessage(e));
		}

		case 'progress': {
			if (event.gen !== state.gen || state.phase !== 'uploading') return same(state);
			const a = progressAnnouncement(state.announced, event.sent, event.total);
			return same({
				...state,
				sent: event.sent,
				total: event.total,
				announced: a.step,
				status: a.text ?? state.status
			});
		}

		case 'uploaded': {
			if (event.gen !== state.gen || state.phase !== 'uploading') return same(state);
			const m = event.media;
			if (m.state === 'failed')
				return toChoosing(state, mediaFailureMessage(m.failure ?? 'internal', m.kind));
			const ready = m.state === 'ready';
			return {
				state: {
					...state,
					phase: 'uploaded',
					mediaId: m.id,
					uploadId: null,
					status: ready ? READY : PROCESSING
				},
				effects: [
					{ type: 'refresh_storage' },
					...(ready ? [] : [{ type: 'watch', gen: state.gen, mediaId: m.id } as Effect])
				]
			};
		}

		case 'upload_failed': {
			if (event.gen !== state.gen || state.phase !== 'uploading' || isAbort(event.error))
				return same(state);
			const f = event.error instanceof UploadFailure ? event.error : new UploadFailure('server');
			const text = uploadMessage(f, state.storage, now);
			const busy = f.kind === 'busy' || f.kind === 'processing' || f.kind === 'open_uploads';
			if (f.kind === 'network' || f.kind === 'unavailable' || busy) {
				const effects: Effect[] = [{ type: 'focus', id: 'new-alert' }];
				if (busy) effects.push({ type: 'lock', ms: (f.retryAfter ?? 10) * 1000 });
				return {
					state: { ...state, phase: 'stalled', uploadId: f.uploadId, alert: text, status: '' },
					effects
				};
			}
			const out = toChoosing(state, text);
			if (f.kind === 'quota_daily' || f.kind === 'quota_total')
				out.effects.push({ type: 'refresh_storage' });
			return out;
		}

		case 'media': {
			if (event.gen !== state.gen || state.phase !== 'uploaded') return same(state);
			if (event.media.state === 'failed')
				return toChoosing(
					state,
					mediaFailureMessage(event.media.failure ?? 'internal', event.media.kind)
				);
			if (event.media.state === 'ready') return same({ ...state, status: PROCESSED });
			return same(state);
		}

		case 'retry': {
			if (state.phase !== 'stalled' || !state.blob) return same(state);
			return {
				state: { ...state, phase: 'uploading', alert: '', announced: -1 },
				effects: [{ type: 'upload', gen: state.gen, blob: state.blob, uploadId: state.uploadId }]
			};
		}

		case 'cancel': {
			if (!busy) return same(state);
			const out = toChoosing({ ...state, gen: state.gen + 1 }, '', [
				{ type: 'abort', gen: state.gen }
			]);
			out.state.status = 'Upload cancelled.';
			return out;
		}

		case 'submit': {
			if (state.phase !== 'uploaded' || !state.mediaId) return same(state);
			const problem = captionProblem(event.caption);
			if (problem)
				return {
					state: { ...state, captionError: problem },
					effects: [{ type: 'focus', id: 'new-caption' }]
				};
			return {
				state: {
					...state,
					phase: 'posting',
					captionError: '',
					alert: '',
					status: 'Sharing the post.'
				},
				effects: [{ type: 'post', gen: state.gen, mediaId: state.mediaId, caption: event.caption }]
			};
		}

		case 'posted': {
			if (event.gen !== state.gen || state.phase !== 'posting') return same(state);
			const effects: Effect[] = [];
			if (state.preview) effects.push({ type: 'revoke', url: state.preview });
			effects.push({ type: 'abort', gen: state.gen }, { type: 'open_profile' });
			return {
				state: { ...state, phase: 'posted', preview: null, blob: null, status: 'Post shared.' },
				effects
			};
		}

		case 'post_failed': {
			if (event.gen !== state.gen || state.phase !== 'posting') return same(state);
			if (event.error instanceof ApiFailure && event.error.code === 'not_found')
				return toChoosing(state, GONE, [{ type: 'abort', gen: state.gen }]);
			const effects: Effect[] = [{ type: 'focus', id: 'new-alert' }];
			const wait = retryWait(event.error);
			if (wait) effects.push({ type: 'lock', ms: wait.ms });
			return {
				state: { ...state, phase: 'uploaded', alert: postMessage(event.error), status: '' },
				effects
			};
		}

		case 'leave': {
			const effects: Effect[] = [{ type: 'abort', gen: state.gen }];
			if (state.preview) effects.push({ type: 'revoke', url: state.preview });
			return {
				state: { ...state, gen: state.gen + 1, phase: 'left', preview: null, blob: null },
				effects
			};
		}
	}
}
