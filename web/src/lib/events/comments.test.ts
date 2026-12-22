import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import {
	COMMENT_TOO_LONG,
	addComment,
	commentMessage,
	commentTooLong,
	deleteComment,
	loadComments
} from './comments.ts';

// Comments (DESIGN 4.4.3, DECISIONS Revision 28): a page oldest first, a new comment carrying the
// feed page's request id, a body of 1 to 2,200 characters counted as the server counts them, and
// the words for each refusal, a 503 for a busy post included.

type Call = { url: string; init: RequestInit };

const RID = 'ab'.repeat(16);
let calls: Call[];

beforeEach(() => {
	calls = [];
	vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
		calls.push({ url, init });
		if (init.method === 'DELETE') return new Response(null, { status: 204 });
		return new Response(JSON.stringify({ items: [], next_cursor: null }), { status: 200 });
	});
});

afterEach(() => vi.unstubAllGlobals());

describe('comment requests', () => {
	it('asks for the first page, then the page after the cursor', async () => {
		await loadComments('7', null);
		await loadComments('7', '123');
		expect(calls.map((c) => c.url)).toEqual([
			'/api/v1/posts/7/comments?limit=20',
			'/api/v1/posts/7/comments?limit=20&cursor=123'
		]);
	});

	it('sends the body as typed with the feed page request id, or null outside a feed', async () => {
		await addComment('7', ' hello\n', RID);
		await addComment('7', 'hi', undefined);
		expect(calls[0].url).toBe('/api/v1/posts/7/comments');
		expect(calls[0].init.method).toBe('POST');
		expect(JSON.parse(String(calls[0].init.body))).toEqual({ body: ' hello\n', request_id: RID });
		expect(JSON.parse(String(calls[1].init.body))).toEqual({ body: 'hi', request_id: null });
	});

	it('deletes a comment by its id', async () => {
		await deleteComment('55');
		expect(calls[0].url).toBe('/api/v1/comments/55');
		expect(calls[0].init.method).toBe('DELETE');
	});
});

describe('comment length', () => {
	it('counts characters as the server does, so 2,200 emoji fit and one more does not', () => {
		expect(commentTooLong('😀'.repeat(2200))).toBe(false);
		expect(commentTooLong('😀'.repeat(2201))).toBe(true);
		expect(commentTooLong('a'.repeat(2201))).toBe(true);
		expect(COMMENT_TOO_LONG).toBe('A comment can be at most 2,200 characters.');
	});
});

describe('commentMessage', () => {
	it('says a busy post kept the comment out, from the 503 of the comment queue', () => {
		const busy = new ApiFailure('unavailable', 503, 'x', 1);
		expect(commentMessage('add', busy)).toBe(
			'Many people are commenting on this post. Your comment was not posted. Try again in a moment.'
		);
	});

	it('names a post that is gone, a refused comment and a comment that cannot be deleted', () => {
		expect(commentMessage('add', new ApiFailure('not_found', 404, 'x'))).toBe(
			'This post is no longer available.'
		);
		expect(commentMessage('load', new ApiFailure('not_found', 404, 'x'))).toBe(
			'This post is no longer available.'
		);
		expect(commentMessage('add', new ApiFailure('validation_failed', 422, 'x'))).toBe(
			'This comment was not accepted. Check it and try again.'
		);
		expect(commentMessage('delete', new ApiFailure('forbidden', 403, 'x'))).toBe(
			'You cannot delete this comment.'
		);
		expect(commentMessage('delete', new ApiFailure('not_found', 404, 'x'))).toBe(
			'This comment is no longer available.'
		);
	});

	it('uses the shared words for a wait and for no connection', () => {
		expect(commentMessage('add', new ApiFailure('rate_limited', 429, 'x', 30))).toBe(
			'Too many attempts. Try again in 30 seconds.'
		);
		expect(commentMessage('load', new ApiFailure('unavailable', 0, 'x'))).toBe(
			'The server could not be reached. Check your connection and try again.'
		);
	});
});
