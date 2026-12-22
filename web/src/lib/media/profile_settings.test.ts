import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Me, MediaView, UserBrief } from '#lib/api/types.ts';
import { me, setMe, updateMe } from '#lib/auth/session.svelte.ts';
import ProfilePage from '../../routes/(app)/settings/profile/+page.svelte';
import { fakeUploads, patterned } from './fake-uploads.ts';
import { avatarMessage } from './messages.ts';
import {
	MediaFailed,
	changeAvatar,
	profilePatch,
	refusedField,
	validateProfile
} from './profile.ts';
import {
	BIO_MAX,
	CAPTION_MAX,
	DISPLAY_NAME_MAX,
	captionProblem,
	codePoints,
	profileTextProblem
} from './text.ts';

const user: Me = {
	user: { id: '9', username: 'ada', display_name: 'Ada', avatar: null, is_private: false },
	role: 'user',
	is_minor: false,
	settings: {
		feed_mode_default: 'ranked',
		reels_mode_default: 'ranked',
		is_private: false,
		show_activity: true
	},
	bio: 'Counts things.',
	pending_deletion_at: null,
	has_password: true,
	security_events_since_last_seen: 0
};

afterEach(() => {
	vi.unstubAllGlobals();
	vi.useRealTimers();
	setMe(null);
});

describe('text rules, as sn-accounts counts and refuses', () => {
	it('counts code points, as Rust chars().count() and PostgreSQL char_length do', () => {
		expect(codePoints('abc')).toBe(3);
		expect(codePoints('😀')).toBe(1);
		// A family emoji is three people joined by two zero width joiners: five code points.
		expect(codePoints('👨‍👩‍👧')).toBe(5);
		expect(codePoints('é')).toBe(2);
	});

	it('accepts exactly the maximum and refuses one more, saying both numbers', () => {
		expect(profileTextProblem('a'.repeat(DISPLAY_NAME_MAX), DISPLAY_NAME_MAX)).toBeNull();
		expect(profileTextProblem('😀'.repeat(DISPLAY_NAME_MAX), DISPLAY_NAME_MAX)).toBeNull();
		expect(profileTextProblem('a'.repeat(DISPLAY_NAME_MAX + 1), DISPLAY_NAME_MAX)).toBe(
			'Use at most 64 characters; this has 65.'
		);
		expect(profileTextProblem('b'.repeat(BIO_MAX + 2), BIO_MAX)).toBe(
			'Use at most 300 characters; this has 302.'
		);
	});

	it('refuses line breaks and tabs, naming the place', () => {
		expect(profileTextProblem('one\ntwo', BIO_MAX)).toBe(
			'Remove the line break or tab at character 4.'
		);
		expect(profileTextProblem('a\tb', BIO_MAX)).toBe(
			'Remove the line break or tab at character 2.'
		);
		expect(profileTextProblem('😀\r', BIO_MAX)).toBe(
			'Remove the line break or tab at character 2.'
		);
	});

	it('refuses every other character the server refuses, naming the place', () => {
		const refused = [
			'\u0000',
			'\u001f',
			'\u007f',
			'\u0080',
			'\u009f',
			'‪',
			'‫',
			'‬',
			'‭',
			'‮',
			'⁦',
			'⁧',
			'⁨',
			'⁩',
			' ',
			' ',
			'﻿',
			'\ud800'
		];
		for (const c of refused) {
			const text = profileTextProblem(`ab${c}`, BIO_MAX);
			expect(text, c.codePointAt(0)?.toString(16)).toBe(
				'Character 3 is an invisible formatting character that cannot be saved. Remove it.'
			);
		}
	});

	it('accepts the joiners, the direction marks, emoji, Arabic and Hebrew', () => {
		for (const ok of ['‍', '‌', '‎', '‏', '👨‍👩‍👧', 'مرحبا', 'שלום', 'Zoë', 'a b']) {
			expect(profileTextProblem(ok, BIO_MAX), ok).toBeNull();
		}
	});

	it('lets a caption hold line breaks up to 2,200 characters, and refuses NUL', () => {
		expect(captionProblem('line one\nline two')).toBeNull();
		expect(captionProblem('x'.repeat(CAPTION_MAX))).toBeNull();
		expect(captionProblem('x'.repeat(CAPTION_MAX + 1))).toBe(
			'Use at most 2,200 characters; this has 2,201.'
		);
		expect(captionProblem('a\u0000')).toBe('Character 2 cannot be saved. Remove it.');
		// The server gives captions only the length and NUL rules; the client adds none of its own.
		expect(captionProblem('a\udc00b')).toBeNull();
		expect(captionProblem('a‮b\u0007')).toBeNull();
	});
});

describe('validateProfile and profilePatch', () => {
	it('gives each field its own sentence', () => {
		expect(validateProfile({ display_name: 'Ada', bio: 'ok' })).toEqual({});
		expect(validateProfile({ display_name: 'a‮b', bio: 'x\ny' })).toEqual({
			display_name:
				'Character 2 is an invisible formatting character that cannot be saved. Remove it.',
			bio: 'Remove the line break or tab at character 2.'
		});
	});

	it('sends only the fields that changed, and nothing when none did', () => {
		expect(profilePatch(user, { display_name: 'Ada', bio: 'Counts things.' })).toBeNull();
		expect(profilePatch(user, { display_name: 'Ada L.', bio: 'Counts things.' })).toEqual({
			display_name: 'Ada L.'
		});
		expect(profilePatch(user, { display_name: 'Ada', bio: '' })).toEqual({ bio: '' });
	});
});

describe('the session store after PATCH /me', () => {
	it('changes only after the server answers 200, with the server’s answer', async () => {
		setMe(user);
		let release: (r: Response) => void = () => {};
		vi.stubGlobal('fetch', () => new Promise<Response>((r) => (release = r)));
		const saving = updateMe({ display_name: 'Ada L.' });
		await Promise.resolve();
		expect(me.value?.user.display_name).toBe('Ada');
		const answer = { ...user, user: { ...user.user, display_name: 'Ada Lovelace' } };
		release(new Response(JSON.stringify(answer), { status: 200 }));
		await saving;
		expect(me.value?.user.display_name).toBe('Ada Lovelace');
	});

	it('stays as it was when the server refuses', async () => {
		setMe(user);
		vi.stubGlobal(
			'fetch',
			async () =>
				new Response(JSON.stringify({ error: { code: 'validation_failed', message: 'x' } }), {
					status: 422
				})
		);
		await expect(updateMe({ display_name: 'x' })).rejects.toMatchObject({
			code: 'validation_failed'
		});
		expect(me.value?.user.display_name).toBe('Ada');
	});
});

describe('changeAvatar', () => {
	const ready: MediaView = {
		id: '42',
		kind: 'image',
		state: 'ready',
		failure: null,
		width: 640,
		height: 640,
		duration_ms: null,
		thumbhash: 'AAAA',
		renditions: [{ url: 'https://media.example.org/m/a.jpg', width: 640, height: 640 }],
		poster: null,
		hls: null
	};
	const brief: UserBrief = {
		...user.user,
		avatar: { thumbhash: 'AAAA', width: 640, height: 640, renditions: ready.renditions }
	};

	function avatarServer(
		states: MediaView['state'][],
		failure: string | null = null,
		unavailableOnce = false
	) {
		const uploads = fakeUploads();
		const calls: string[] = [];
		let refuse = unavailableOnce;
		const fetch = async (url: string, init: RequestInit = {}) => {
			const method = init.method ?? 'GET';
			calls.push(`${method} ${url}`);
			if (url === '/api/v1/media/42' && refuse) {
				refuse = false;
				return new Response('{"error":{"code":"unavailable","message":"x"}}', { status: 503 });
			}
			if (url === '/api/v1/media/42') {
				const state = states.length > 1 ? states.shift()! : states[0];
				return new Response(
					JSON.stringify({ ...ready, state, failure: state === 'failed' ? failure : null }),
					{ status: 200 }
				);
			}
			if (url === '/api/v1/me/avatar') {
				calls.push(`body ${String(init.body)}`);
				return new Response(JSON.stringify(brief), { status: 200 });
			}
			return uploads.fetch(url, init);
		};
		return { fetch, calls };
	}

	beforeEach(() => setMe(user));

	it('uploads with the avatar purpose, waits until the media is ready, then sets it', async () => {
		const server = avatarServer(['uploaded', 'processing', 'ready']);
		vi.stubGlobal('fetch', server.fetch);
		const result = await changeAvatar(patterned(10), () => {}, { pollMs: 1 });
		expect(result).toEqual(brief);
		const puts = server.calls.filter((c) => c.startsWith('PUT /api/v1/me/avatar'));
		expect(puts).toHaveLength(1);
		expect(server.calls).toContain('body {"media_id":"42"}');
		expect(server.calls.filter((c) => c === 'GET /api/v1/media/42')).toHaveLength(3);
		expect(me.value?.user.avatar).toEqual(brief.avatar);
	});

	it('sends the avatar purpose to POST /uploads', async () => {
		const server = avatarServer(['ready']);
		const bodies: string[] = [];
		vi.stubGlobal('fetch', (url: string, init: RequestInit = {}) => {
			if (url === '/api/v1/uploads') bodies.push(String(init.body));
			return server.fetch(url, init);
		});
		await changeAvatar(patterned(10), () => {}, { pollMs: 1 });
		expect(bodies).toHaveLength(1);
		expect(JSON.parse(bodies[0]).purpose).toBe('avatar');
	});

	it('reports a failed media with its code and leaves the session store alone', async () => {
		const server = avatarServer(['processing', 'failed'], 'corrupt');
		vi.stubGlobal('fetch', server.fetch);
		const error = await changeAvatar(patterned(10), () => {}, { pollMs: 1 }).catch((e) => e);
		expect(error).toBeInstanceOf(MediaFailed);
		expect((error as MediaFailed).code).toBe('corrupt');
		expect(server.calls.some((c) => c.startsWith('PUT /api/v1/me/avatar'))).toBe(false);
		expect(me.value?.user.avatar).toBeNull();
	});

	it('gives up waiting after its time limit', async () => {
		const server = avatarServer(['processing']);
		vi.stubGlobal('fetch', server.fetch);
		const error = await changeAvatar(patterned(10), () => {}, { pollMs: 1, timeoutMs: 20 }).catch(
			(e) => e
		);
		expect(error).toBeInstanceOf(MediaFailed);
		expect((error as MediaFailed).code).toBe('taking_long');
		expect(avatarMessage(error)).toBe(
			'The photo is taking longer than usual. Try again in a minute.'
		);
	});

	it('reads GET /media again after a transient failure', async () => {
		const server = avatarServer(['processing', 'ready'], null, true);
		vi.stubGlobal('fetch', server.fetch);
		await expect(changeAvatar(patterned(10), () => {}, { pollMs: 1 })).resolves.toEqual(brief);
	});
});

describe('a refused PATCH /me', () => {
	it('belongs to the one field the patch held, or to the form', () => {
		expect(refusedField({ display_name: 'x' })).toBe('display_name');
		expect(refusedField({ bio: 'x' })).toBe('bio');
		expect(refusedField({ display_name: 'x', bio: 'y' })).toBeNull();
	});
});

describe('profile settings page', () => {
	const html = render(ProfilePage, { props: {} }).body;

	it('links to the security settings, which have no entry in the bar', () => {
		expect(html).toMatch(/<a[^>]*href="\/settings\/security"[^>]*>Security<\/a>/);
	});

	it('labels the display name and bio fields and lets user text set its own direction', () => {
		expect(html).toMatch(/<label[^>]*for="profile-display-name"/);
		expect(html).toMatch(/<label[^>]*for="profile-bio"/);
		expect(html).toMatch(
			/<input[^>]*id="profile-display-name"[^>]*dir="auto"|<input[^>]*dir="auto"[^>]*id="profile-display-name"/
		);
		expect(html).toMatch(/<textarea[^>]*id="profile-bio"/);
		expect(html).toMatch(/id="profile-avatar-input"/);
		expect(html).toContain('accept="image/jpeg,image/png,image/webp,image/heic,image/heif"');
	});

	it('has a live region for upload status', () => {
		expect(html).toMatch(/role="status"|aria-live="polite"/);
	});
});
