// The uploader under a bad network: a dropped connection, server failures, 429s, aborts and the
// retry bounds.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { bytesOf, fakeUploads, patterned, type Injection } from './fake-uploads.ts';
import { CHUNK_BYTES, MAX_RETRIES, UploadFailure, backoffMs, uploadFile } from './upload.ts';

beforeEach(() => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
});

afterEach(() => {
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
	vi.useRealTimers();
});

// Runs the upload while letting the fake clock run, and returns its outcome.
async function run(
	blob: Blob,
	injections: Injection[],
	opts: { signal?: AbortSignal } = {}
): Promise<{ server: ReturnType<typeof fakeUploads>; error: unknown; waited: number }> {
	const server = fakeUploads({ injections });
	vi.stubGlobal('fetch', server.fetch);
	const start = Date.now();
	let error: unknown = null;
	const done = uploadFile(blob, 'post_image', () => {}, opts).catch((e) => (error = e));
	await vi.runAllTimersAsync();
	await done;
	return { server, error, waited: Date.now() - start };
}

describe('backoffMs', () => {
	it('doubles from half a second up to 8 seconds, with jitter between half and all of it', () => {
		expect(backoffMs(0, () => 0)).toBe(250);
		expect(backoffMs(0, () => 1)).toBe(500);
		expect(backoffMs(1, () => 1)).toBe(1000);
		expect(backoffMs(3, () => 1)).toBe(4000);
		expect(backoffMs(10, () => 1)).toBe(8000);
		expect(backoffMs(10, () => 0)).toBe(4000);
		expect(backoffMs(2, () => 0.5)).toBe(1500);
	});
});

describe('uploadFile under a bad network', () => {
	it('learns the offset by HEAD after a dropped connection and resumes from it', async () => {
		const blob = patterned(2 * CHUNK_BYTES);
		const { server, error } = await run(blob, [
			{ on: 'put', at: CHUNK_BYTES, answer: 'network', keep: 123_456 }
		]);
		expect(error).toBeNull();
		const trail = server.requests
			.filter((r) => r.method !== 'POST')
			.map((r) => [r.method, r.offset]);
		expect(trail).toEqual([
			['PUT', 0],
			['PUT', CHUNK_BYTES],
			['HEAD', null],
			['PUT', CHUNK_BYTES + 123_456]
		]);
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('treats 500, 502, 503 and 504 on a chunk like a dropped connection', async () => {
		for (const status of [500, 502, 503, 504]) {
			const blob = patterned(CHUNK_BYTES + 1);
			const { server, error } = await run(blob, [
				{
					on: 'put',
					at: 0,
					answer: 'status',
					status,
					code: status === 500 ? 'internal' : 'unavailable'
				}
			]);
			expect(error, String(status)).toBeNull();
			expect(server.requests.filter((r) => r.method === 'HEAD')).toHaveLength(1);
			expect(server.received()).toEqual(await bytesOf(blob));
		}
	});

	it('gives up with a network failure after the bounded number of tries without progress', async () => {
		const injections: Injection[] = [];
		for (let i = 0; i <= MAX_RETRIES + 2; i++)
			injections.push({ on: 'put', at: 0, answer: 'network' });
		vi.spyOn(Math, 'random').mockReturnValue(1);
		const { server, error, waited } = await run(patterned(10), injections);
		expect(error).toBeInstanceOf(UploadFailure);
		expect(error).toMatchObject({ kind: 'network' });
		expect(server.requests.filter((r) => r.method === 'PUT')).toHaveLength(MAX_RETRIES + 1);
		// The waits between tries: 0.5, 1, 2, 4 and 8 seconds.
		expect(waited).toBe(500 + 1000 + 2000 + 4000 + 8000);
	});

	it('counts a failed HEAD as a try and still resumes', async () => {
		const blob = patterned(CHUNK_BYTES + 10);
		const { server, error } = await run(blob, [
			{ on: 'put', at: CHUNK_BYTES, answer: 'network', keep: 4 },
			{ on: 'head', answer: 'network' }
		]);
		expect(error).toBeNull();
		expect(server.requests.filter((r) => r.method === 'HEAD')).toHaveLength(2);
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('starts the count again after a chunk goes through', async () => {
		// MAX_RETRIES failures before the first chunk and MAX_RETRIES before the second: each run of
		// failures is within the bound, so the upload succeeds.
		const injections: Injection[] = [];
		for (let i = 0; i < MAX_RETRIES; i++) injections.push({ on: 'put', at: 0, answer: 'network' });
		for (let i = 0; i < MAX_RETRIES; i++)
			injections.push({ on: 'put', at: CHUNK_BYTES, answer: 'network' });
		const blob = patterned(CHUNK_BYTES + 1);
		const { error, server } = await run(blob, injections);
		expect(error).toBeNull();
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('waits Retry-After on a 429 for a chunk, then sends it again', async () => {
		const { server, error, waited } = await run(patterned(10), [
			{ on: 'put', at: 0, answer: 'status', status: 429, code: 'rate_limited', retryAfter: '7' }
		]);
		expect(error).toBeNull();
		expect(waited).toBe(7000);
		expect(server.requests.filter((r) => r.method === 'PUT')).toHaveLength(2);
	});

	it('gives a 429 with a long wait back to the caller with its wait', async () => {
		const { error } = await run(patterned(10), [
			{ on: 'put', at: 0, answer: 'status', status: 429, code: 'rate_limited', retryAfter: '600' }
		]);
		expect(error).toBeInstanceOf(UploadFailure);
		expect(error).toMatchObject({ kind: 'busy' });
		expect(error).toMatchObject({ retryAfter: 600 });
	});

	it('maps a quota refusal at create to its quota, and sends no chunk', async () => {
		for (const quota of ['daily', 'total'] as const) {
			const { server, error } = await run(patterned(10), [
				{ on: 'create', answer: 'status', status: 403, code: 'quota_exceeded', extra: { quota } }
			]);
			expect(error).toMatchObject({ kind: `quota_${quota}` });
			expect(server.requests.filter((r) => r.method === 'PUT')).toHaveLength(0);
		}
	});

	it('maps 413 to too large and 415 to an unsupported type', async () => {
		let r = await run(patterned(10), [
			{ on: 'create', answer: 'status', status: 413, code: 'payload_too_large' }
		]);
		expect(r.error).toMatchObject({ kind: 'too_large' });
		r = await run(patterned(10), [
			{ on: 'create', answer: 'status', status: 415, code: 'unsupported_media_type' }
		]);
		expect(r.error).toMatchObject({ kind: 'unsupported_type' });
		r = await run(patterned(10), [
			{ on: 'put', at: 0, answer: 'status', status: 413, code: 'payload_too_large' }
		]);
		expect(r.error).toMatchObject({ kind: 'too_large' });
	});

	it('maps an upload that vanished (404) to gone', async () => {
		const { error } = await run(patterned(10), [
			{ on: 'put', at: 0, answer: 'status', status: 404, code: 'not_found' }
		]);
		expect(error).toMatchObject({ kind: 'gone' });
	});

	it('retries complete after a dropped connection', async () => {
		const { error, server } = await run(patterned(10), [{ on: 'complete', answer: 'network' }]);
		expect(error).toBeNull();
		expect(server.requests.filter((r) => r.path === '/uploads/7/complete')).toHaveLength(2);
	});

	it('stops at once on abort, with an AbortError and no further request', async () => {
		const controller = new AbortController();
		const server = fakeUploads();
		let puts = 0;
		vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
			if (init.method === 'PUT' && ++puts === 2) controller.abort();
			return server.fetch(url, init);
		});
		let error: unknown = null;
		await uploadFile(patterned(3 * CHUNK_BYTES), 'post_image', () => {}, {
			signal: controller.signal
		}).catch((e) => (error = e));
		expect(error).toMatchObject({ name: 'AbortError' });
		expect(server.requests.filter((r) => r.method === 'PUT')).toHaveLength(2);
		expect(server.requests.some((r) => r.path.endsWith('/complete'))).toBe(false);
	});

	it('stops during a back off wait on abort', async () => {
		const controller = new AbortController();
		const server = fakeUploads({ injections: [{ on: 'put', at: 0, answer: 'network' }] });
		vi.stubGlobal('fetch', server.fetch);
		let error: unknown = null;
		const done = uploadFile(patterned(10), 'post_image', () => {}, {
			signal: controller.signal
		}).catch((e) => (error = e));
		await vi.advanceTimersByTimeAsync(10);
		controller.abort();
		await vi.runAllTimersAsync();
		await done;
		expect(error).toMatchObject({ name: 'AbortError' });
		expect(server.requests.filter((r) => r.method === 'PUT')).toHaveLength(1);
		expect(server.requests.some((r) => r.method === 'HEAD')).toBe(false);
	});

	it('refuses to start with an already aborted signal', async () => {
		const server = fakeUploads();
		vi.stubGlobal('fetch', server.fetch);
		const controller = new AbortController();
		controller.abort();
		await expect(
			uploadFile(patterned(10), 'post_image', () => {}, { signal: controller.signal })
		).rejects.toMatchObject({ name: 'AbortError' });
		expect(server.requests).toHaveLength(0);
	});
});
