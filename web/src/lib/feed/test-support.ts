// Fakes shared by the feed, follow, search and notification tests: posts, users and a manual clock.
import { vi } from 'vitest';
import type { FeedPage, MediaView, PostView, UserBrief } from '#lib/api/types.ts';

export function user(id: string, username = `user_${id}`): UserBrief {
	return { id, username, display_name: username, avatar: null, is_private: false };
}

export function post(id: string, author = user('1', 'ada')): PostView {
	return {
		id,
		author,
		kind: 'photo',
		state: 'published',
		caption: `caption ${id}`,
		media: [],
		created_at: '2026-12-01T10:00:00Z',
		published_at: '2026-12-01T10:00:00Z',
		expires_at: null,
		counts: { likes: 0, comments: 0 },
		liked: false
	};
}

// One photo in `state`: a ready one is 4:5 with one rendition, a failed one carries `failure`.
export function medium(state: MediaView['state'], failure: MediaView['failure'] = null): MediaView {
	const ready = state === 'ready';
	return {
		id: '5',
		kind: 'image',
		state,
		failure,
		width: ready ? 1080 : null,
		height: ready ? 1350 : null,
		duration_ms: null,
		thumbhash: null,
		renditions: ready
			? [{ url: 'https://media.example.org/m/a.webp', width: 1080, height: 1350 }]
			: [],
		poster: null,
		hls: null
	};
}

// A chronological feed of `total` posts, newest first, with ids counting down from 900000 + total.
// The cursor is opaque text that only this server understands.
export function feedServer(total: number, pageSize = 20) {
	const ids = Array.from({ length: total }, (_, i) => String(900000 + total - i));
	const calls: (string | null)[] = [];
	const fetchPage = async (cursor: string | null, _signal: AbortSignal): Promise<FeedPage> => {
		calls.push(cursor);
		const start = cursor === null ? 0 : Number(cursor.slice('opaque~'.length));
		const slice = ids.slice(start, start + pageSize);
		const end = start + slice.length;
		return {
			items: slice.map((id) => post(id)),
			next_cursor: end < ids.length ? `opaque~${end}` : null,
			request_id: 'ab'.repeat(16),
			mode: 'chronological'
		};
	};
	return { ids, calls, fetchPage, prepend: (id: string) => ids.unshift(id) };
}

// The same feed with keyset cursors as the real server has them: a cursor names the last post
// seen, so a post prepended later does not move the pages below it.
export function keysetServer(total: number, pageSize = 20) {
	const ids = Array.from({ length: total }, (_, i) => String(900000 + total - i));
	const calls: (string | null)[] = [];
	const fetchPage = async (cursor: string | null, _signal: AbortSignal): Promise<FeedPage> => {
		calls.push(cursor);
		const start = cursor === null ? 0 : ids.indexOf(cursor.slice('after~'.length)) + 1;
		const slice = ids.slice(start, start + pageSize);
		const end = start + slice.length;
		return {
			items: slice.map((id) => post(id)),
			next_cursor: end < ids.length ? `after~${ids[end - 1]}` : null,
			request_id: 'ab'.repeat(16),
			mode: 'chronological'
		};
	};
	return { ids, calls, fetchPage, prepend: (id: string) => ids.unshift(id) };
}

// A feed that answers from a script of pages, one per request, the last one repeated.
export function scriptedServer(script: { items: string[]; next: string | null }[]) {
	const calls: (string | null)[] = [];
	const fetchPage = async (cursor: string | null, _signal: AbortSignal): Promise<FeedPage> => {
		const step = script[Math.min(calls.length, script.length - 1)];
		calls.push(cursor);
		return {
			items: step.items.map((id) => post(id)),
			next_cursor: step.next,
			request_id: 'ab'.repeat(16),
			mode: 'chronological'
		};
	};
	return { calls, fetchPage };
}

export type Deferred<T> = {
	promise: Promise<T>;
	resolve: (v: T) => void;
	reject: (e: unknown) => void;
};

export function deferred<T>(): Deferred<T> {
	let resolve!: (v: T) => void;
	let reject!: (e: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

// A manual clock: timers fire only when the test advances time.
export function manualClock() {
	let now = 0;
	let seq = 0;
	const timers = new Map<number, { at: number; fn: () => void }>();
	const timer = (fn: () => void, ms: number) => {
		const id = ++seq;
		timers.set(id, { at: now + ms, fn });
		return () => {
			timers.delete(id);
		};
	};
	async function advance(ms: number): Promise<void> {
		const until = now + ms;
		for (;;) {
			const due = [...timers.entries()]
				.filter(([, t]) => t.at <= until)
				.sort((a, b) => a[1].at - b[1].at)[0];
			if (!due) break;
			timers.delete(due[0]);
			now = due[1].at;
			due[1].fn();
			await flush();
		}
		now = until;
		await flush();
	}
	return { timer, advance, now: () => now, pending: () => timers.size };
}

// Lets every settled promise run its continuations.
export async function flush(): Promise<void> {
	for (let i = 0; i < 20; i++) await Promise.resolve();
}

// A JSON answer of the fake server below.
export function json(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json', ...headers }
	});
}

// A feed page of the given post ids, as the server sends it.
export function feedPage(ids: string[], next: string | null, rid: string, mode: string): FeedPage {
	return { items: ids.map((id) => post(id)), next_cursor: next, request_id: rid, mode } as FeedPage;
}

// A fake server in place of fetch, answering each request from a function of its path under
// /api/v1 and recording the paths. The caller unstubs the globals after the test.
export function stubServer(answer: (path: string) => Response | Promise<Response>): string[] {
	const calls: string[] = [];
	vi.stubGlobal('fetch', async (url: string) => {
		const path = url.slice('/api/v1'.length);
		calls.push(path);
		return answer(path);
	});
	return calls;
}
