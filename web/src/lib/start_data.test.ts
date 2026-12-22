import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { homeFeed } from '#lib/feed/home.ts';
import { forgetHomeFeed } from '#lib/feed/home_slot.ts';
import { fetchNotifications } from '#lib/feed/notifications.ts';
import { gridFor } from '#lib/feed/profile_grid.ts';
import { post, user } from '#lib/feed/test-support.ts';
import {
	beginStart,
	bootStart,
	markSignedIn,
	endStart,
	profilePath,
	postPath,
	settleStart,
	takeStart
} from './start_data.ts';

// A signed in screen used to ask for its data only once its own module had arrived and run, about
// 600 ms after the session was known at 4x CPU on Fast 4G. The app now asks for the first data
// of the screen it opens on as it starts, beside GET /me, and the screen takes that answer.

function json(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json' }
	});
}

const profile = {
	user: user('42', 'ada'),
	bio: '',
	post_count: 3,
	follower_count: 0,
	following_count: 0,
	relationship: null,
	can_view_posts: true
};

function server(answer: (path: string) => Response = (path) => json(body(path))): string[] {
	const calls: string[] = [];
	vi.stubGlobal('fetch', async (url: string) => {
		calls.push(url.slice('/api/v1'.length));
		return answer(url.slice('/api/v1'.length));
	});
	return calls;
}

function body(path: string): unknown {
	if (path.startsWith('/users/by-username/')) return profile;
	if (path.startsWith('/posts/')) return post(path.slice('/posts/'.length));
	if (path.startsWith('/feed/home'))
		return {
			items: [post('7')],
			next_cursor: null,
			request_id: 'ab'.repeat(16),
			mode: 'chronological'
		};
	return { items: [], next_cursor: null };
}

const settle = () => new Promise((r) => setTimeout(r, 0));

// The start GET /me named the account the data was asked for.
beforeEach(() => settleStart('1'));

afterEach(() => {
	endStart();
	forgetHomeFeed();
	vi.unstubAllGlobals();
});

describe('the first data of the screen the app opens on', () => {
	it('asks for the home feed as the app starts, and the feed takes that answer', async () => {
		const calls = server();
		beginStart('/');
		// The story tray is not asked for here: on a server without it, the 404 of an early request
		// is one more error in the console on every start.
		expect(calls).toEqual(['/feed/home']);
		const feed = homeFeed('1');
		await feed.loadMore();
		expect(feed.snapshot.entries.map((e) => e.post.id)).toEqual(['7']);
		expect(calls).toEqual(['/feed/home']);
	});

	it('asks for a profile, then its first grid page once the profile allows it', async () => {
		const calls = server();
		beginStart('/u/ada');
		expect(calls).toEqual(['/users/by-username/ada']);
		await expect(takeStart(profilePath('ada'))).resolves.toEqual(profile);
		await settle();
		expect(calls).toEqual(['/users/by-username/ada', '/users/42/posts?kind=grid&limit=24']);
		const grid = gridFor('42');
		await grid.loadMore();
		expect(calls).toHaveLength(2);
	});

	it('asks for no grid page of a profile whose posts the viewer may not see', async () => {
		const calls = server((path) =>
			json(path.startsWith('/users/by-') ? { ...profile, can_view_posts: false } : {})
		);
		beginStart('/u/ada/');
		await settle();
		expect(calls).toEqual(['/users/by-username/ada']);
	});

	it('asks for a post and for the notifications', async () => {
		const calls = server();
		beginStart('/p/123');
		await expect(takeStart(postPath('123'))).resolves.toMatchObject({ id: '123' });
		beginStart('/notifications');
		await fetchNotifications(null, new AbortController().signal);
		expect(calls).toEqual(['/posts/123', '/notifications']);
	});

	it('asks for nothing on screens without a first request or with a malformed address', () => {
		const calls = server();
		for (const path of [
			'/search',
			'/new',
			'/login',
			'/u/a',
			'/u/<b>',
			'/p/12x',
			'/u/ada/followers',
			'/settings/profile'
		])
			beginStart(path);
		expect(calls).toEqual([]);
	});

	it('gives each answer once, so Try again and later pages reach the server', async () => {
		const calls = server();
		beginStart('/p/9');
		expect(takeStart(postPath('9'))).not.toBeNull();
		expect(takeStart(postPath('9'))).toBeNull();
		expect(calls).toHaveLength(1);
	});

	it('passes a failure to the screen once, without an unhandled rejection', async () => {
		server(() => json({ error: { code: 'unavailable', message: 'x' } }, 503));
		beginStart('/p/9');
		await settle();
		await expect(takeStart(postPath('9'))).rejects.toMatchObject({ code: 'unavailable' });
	});

	it('drops every answer at the first navigation, a grid page still to come included', async () => {
		let release: (r: Response) => void = () => {};
		const calls = server((path) => (path.startsWith('/users/by-') ? json(profile) : json({})));
		vi.stubGlobal('fetch', async (url: string) => {
			calls.push(url.slice('/api/v1'.length));
			return new Promise<Response>((r) => (release = r));
		});
		beginStart('/u/ada');
		endStart();
		release(json(profile));
		await settle();
		expect(takeStart(profilePath('ada'))).toBeNull();
		expect(calls).toEqual(['/users/by-username/ada']);
	});
});

describe('a visitor the browser last saw signed out', () => {
	function storage(fail = false) {
		const items = new Map<string, string>();
		const no = () => {
			throw new Error('denied');
		};
		return {
			items,
			api: {
				getItem: (k: string) => (fail ? no() : (items.get(k) ?? null)),
				setItem: (k: string, v: string) => (fail ? no() : void items.set(k, v)),
				removeItem: (k: string) => (fail ? no() : void items.delete(k))
			}
		};
	}

	it('gets no request at start, since it would only answer 401', () => {
		vi.stubGlobal('localStorage', storage().api);
		const asked: string[] = [];
		bootStart('/', async (p) => void asked.push(p));
		bootStart('/u/ada', async (p) => void asked.push(p));
		expect(asked).toEqual([]);
	});

	it('gets the start data once a GET /me succeeded, until the session ends', () => {
		const s = storage();
		vi.stubGlobal('localStorage', s.api);
		const asked: string[] = [];
		markSignedIn(true);
		expect([...s.items.values()]).toEqual(['1']);
		bootStart('/notifications', async (p) => void asked.push(p));
		markSignedIn(false);
		bootStart('/', async (p) => void asked.push(p));
		expect(asked).toEqual(['/notifications']);
		expect(s.items.size).toBe(0);
	});

	it('counts storage that refuses access as signed out', () => {
		vi.stubGlobal('localStorage', storage(true).api);
		const asked: string[] = [];
		expect(() => markSignedIn(true)).not.toThrow();
		bootStart('/', async (p) => void asked.push(p));
		expect(asked).toEqual([]);
		vi.stubGlobal('localStorage', undefined);
		bootStart('/', async (p) => void asked.push(p));
		expect(asked).toEqual([]);
	});
});
