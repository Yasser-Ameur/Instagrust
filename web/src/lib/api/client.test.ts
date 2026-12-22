import { afterEach, describe, expect, it, vi } from 'vitest';
import { api, ApiFailure, failureFrom } from './client.ts';

type Call = { url: string; init: RequestInit };

function stubFetch(response: Response | Error): Call[] {
	const calls: Call[] = [];
	vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
		calls.push({ url, init });
		if (response instanceof Error) throw response;
		return response;
	});
	return calls;
}

function json(status: number, body: unknown, headers: Record<string, string> = {}): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json', ...headers }
	});
}

async function failure(promise: Promise<unknown>): Promise<ApiFailure> {
	try {
		await promise;
	} catch (e) {
		expect(e).toBeInstanceOf(ApiFailure);
		return e as ApiFailure;
	}
	throw new Error('the call did not fail');
}

afterEach(() => {
	vi.unstubAllGlobals();
});

describe('api', () => {
	it('prefixes the base path and parses the JSON body', async () => {
		const calls = stubFetch(json(200, { id: '42', username: 'ada' }));
		const user = await api<{ id: string; username: string }>('GET', '/users/ada');
		expect(user).toEqual({ id: '42', username: 'ada' });
		expect(calls).toHaveLength(1);
		expect(calls[0].url).toBe('/api/v1/users/ada');
		expect(calls[0].init.method).toBe('GET');
		expect(calls[0].init.credentials).toBe('same-origin');
		expect(calls[0].init.body).toBeUndefined();
	});

	it('sends a body as JSON', async () => {
		const calls = stubFetch(json(200, { ok: true }));
		await api('POST', '/posts/7/comments', { body: 'hello' });
		expect(calls[0].init.method).toBe('POST');
		expect(calls[0].init.body).toBe('{"body":"hello"}');
		expect(new Headers(calls[0].init.headers).get('Content-Type')).toBe('application/json');
	});

	it('returns undefined for an empty answer', async () => {
		stubFetch(new Response(null, { status: 204 }));
		await expect(api('DELETE', '/posts/7/like')).resolves.toBeUndefined();
	});

	it('throws the error body as an ApiFailure', async () => {
		stubFetch(json(404, { error: { code: 'not_found', message: 'no such post' } }));
		const e = await failure(api('GET', '/posts/9'));
		expect(e.code).toBe('not_found');
		expect(e.status).toBe(404);
		expect(e.message).toBe('no such post');
		expect(e.retryAfter).toBeNull();
		expect(e.extra).toBeNull();
	});

	it('keeps extra', async () => {
		stubFetch(
			json(409, {
				error: {
					code: 'offset_mismatch',
					message: 'upload offset is 1048576',
					extra: { offset: 1048576 }
				}
			})
		);
		const e = await failure(api('PATCH', '/uploads/3', {}));
		expect(e.code).toBe('offset_mismatch');
		expect(e.status).toBe(409);
		expect(e.extra).toEqual({ offset: 1048576 });
	});

	it('reads Retry-After on rate_limited', async () => {
		stubFetch(
			json(429, { error: { code: 'rate_limited', message: 'slow down' } }, { 'Retry-After': '30' })
		);
		const e = await failure(api('POST', '/posts', {}));
		expect(e.code).toBe('rate_limited');
		expect(e.retryAfter).toBe(30);
	});

	it('clamps Retry-After to a day and drops a negative or unreadable value', async () => {
		const read = async (value: string) => {
			stubFetch(
				json(429, { error: { code: 'rate_limited', message: 'x' } }, { 'Retry-After': value })
			);
			return (await failure(api('POST', '/posts', {}))).retryAfter;
		};
		expect(await read('999999')).toBe(86400);
		expect(await read('-5')).toBeNull();
		expect(await read('soon')).toBeNull();
		expect(await read(new Date(Date.now() - 60_000).toUTCString())).toBeNull();
		expect(await read(new Date(Date.now() + 3 * 86_400_000).toUTCString())).toBe(86400);
		expect(await read('0')).toBe(0);
	});

	it('names the code from the status when the body is not the error shape', async () => {
		stubFetch(new Response('<html>Bad Gateway</html>', { status: 503 }));
		const e = await failure(api('GET', '/me'));
		expect(e.code).toBe('unavailable');
		expect(e.status).toBe(503);
	});

	it('hands the answer headers to a caller that asks, such as the Date of a stories answer', async () => {
		stubFetch(json(200, [], { Date: 'Fri, 11 Dec 2026 12:00:00 GMT' }));
		let date: string | null = null;
		await api('GET', '/users/5/stories', undefined, { headers: (h) => (date = h.get('Date')) });
		expect(date).toBe('Fri, 11 Dec 2026 12:00:00 GMT');
	});

	it('passes the abort signal', async () => {
		const calls = stubFetch(json(200, {}));
		const controller = new AbortController();
		await api('GET', '/me', undefined, { signal: controller.signal });
		expect(calls[0].init.signal).toBe(controller.signal);
	});

	it('throws internal when a 2xx body is not JSON', async () => {
		stubFetch(new Response('<html>ok</html>', { status: 200 }));
		const e = await failure(api('GET', '/me'));
		expect(e.code).toBe('internal');
		expect(e.status).toBe(200);
	});

	it('refuses a path that does not start with a slash', async () => {
		const calls = stubFetch(json(200, {}));
		await expect(api('GET', 'me')).rejects.toThrow(TypeError);
		expect(calls).toHaveLength(0);
	});

	it('turns a network failure into unavailable with status 0', async () => {
		stubFetch(new TypeError('Failed to fetch'));
		const e = await failure(api('GET', '/me'));
		expect(e.code).toBe('unavailable');
		expect(e.status).toBe(0);
	});
});

describe('failureFrom', () => {
	it('reads an error response for callers that use fetch directly', async () => {
		const e = await failureFrom(
			json(
				409,
				{ error: { code: 'offset_mismatch', message: 'm', extra: { offset: 7 } } },
				{ 'Upload-Offset': '7' }
			)
		);
		expect(e).toBeInstanceOf(ApiFailure);
		expect(e.code).toBe('offset_mismatch');
		expect(e.extra).toEqual({ offset: 7 });
	});
});
