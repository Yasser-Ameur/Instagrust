import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { LikeControl, likeApi, likeMessage, requestIdOf } from './like.ts';

// PUT /posts/{post_id}/like takes `{"request_id": "<32 hex>" | null}` (DESIGN 4.4.3, DECISIONS
// Revision 28): the id of the feed page the post was shown on, so the event log can bind the like
// to that impression, and null anywhere else. DELETE takes no body.

type Call = { url: string; init: RequestInit };

const RID = 'ab'.repeat(16);
let calls: Call[];
let answers: Response[];

beforeEach(() => {
	calls = [];
	answers = [];
	vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
		calls.push({ url, init });
		return answers.shift() ?? new Response(null, { status: 204 });
	});
});

afterEach(() => vi.unstubAllGlobals());

const body = (call: Call) => JSON.parse(String(call.init.body));

describe('like requests', () => {
	it('sends the feed page request id with a like', async () => {
		const like = new LikeControl('7', false, likeApi);
		like.toggle(RID);
		await like.settled();
		expect(calls).toHaveLength(1);
		expect(calls[0].url).toBe('/api/v1/posts/7/like');
		expect(calls[0].init.method).toBe('PUT');
		expect(body(calls[0])).toEqual({ request_id: RID });
	});

	it('sends a null request id for a post shown outside a feed page', async () => {
		for (const outside of [undefined, '', 'not-hex', 'ab'.repeat(15)]) {
			calls.length = 0;
			const like = new LikeControl('7', false, likeApi);
			like.toggle(outside);
			await like.settled();
			expect(body(calls[0]), String(outside)).toEqual({ request_id: null });
		}
	});

	it('unlikes with a DELETE that carries no body', async () => {
		const like = new LikeControl('7', true, likeApi);
		like.toggle(RID);
		await like.settled();
		expect(calls).toHaveLength(1);
		expect(calls[0].url).toBe('/api/v1/posts/7/like');
		expect(calls[0].init.method).toBe('DELETE');
		expect(calls[0].init.body).toBeUndefined();
	});

	it('shows a tap at once, sends one request at a time and ends on what the user wants', async () => {
		const like = new LikeControl('7', false, likeApi);
		like.toggle(RID);
		expect(like.liked).toBe(true);
		like.toggle(RID);
		like.toggle(RID);
		like.toggle(RID);
		expect(like.liked).toBe(false);
		await like.settled();
		expect(calls.map((c) => c.init.method)).toEqual(['PUT', 'DELETE']);
		expect(like.liked).toBe(false);
		expect(like.confirmed).toBe(false);
	});

	it('rolls back to what the server holds when a like fails', async () => {
		answers.push(
			new Response(JSON.stringify({ error: { code: 'not_found', message: 'x' } }), {
				status: 404
			})
		);
		const like = new LikeControl('7', false, likeApi);
		like.toggle(RID);
		await like.settled();
		expect(like.liked).toBe(false);
		expect(like.error).toBeInstanceOf(ApiFailure);
		expect(like.error?.code).toBe('not_found');
	});

	it('ignores taps until the Retry-After of a 429 has passed', async () => {
		let now = 0;
		answers.push(
			new Response(JSON.stringify({ error: { code: 'rate_limited', message: 'x' } }), {
				status: 429,
				headers: { 'Retry-After': '5' }
			})
		);
		const like = new LikeControl(
			'7',
			false,
			likeApi,
			() => {},
			() => now
		);
		like.toggle(RID);
		await like.settled();
		now = 4_999;
		like.toggle(RID);
		expect(like.liked).toBe(false);
		now = 5_000;
		like.toggle(RID);
		await like.settled();
		expect(like.liked).toBe(true);
		expect(calls).toHaveLength(2);
	});
});

describe('likeMessage', () => {
	it('names a post that is gone and uses the shared words otherwise', () => {
		expect(likeMessage(new ApiFailure('not_found', 404, 'x'))).toBe(
			'This post is no longer available.'
		);
		expect(likeMessage(new ApiFailure('rate_limited', 429, 'x', 5))).toBe(
			'Too many attempts. Try again in 5 seconds.'
		);
	});
});

describe('requestIdOf', () => {
	it('keeps exactly 32 hex digits, either case, and turns anything else into null', () => {
		expect(requestIdOf(RID)).toBe(RID);
		expect(requestIdOf('AB'.repeat(16))).toBe('AB'.repeat(16));
		expect(requestIdOf(` ${RID}`)).toBeNull();
		expect(requestIdOf('')).toBeNull();
		expect(requestIdOf(undefined)).toBeNull();
		expect(requestIdOf('g'.repeat(32))).toBeNull();
	});
});
