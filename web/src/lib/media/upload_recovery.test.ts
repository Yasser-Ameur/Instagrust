// The uploader when a request stalls, a reply is lost, or the server sends an offset it should not:
// timeouts per request, resuming the same upload, and complete whose outcome is unknown.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { bytesOf, fakeUploads, patterned, type Injection } from './fake-uploads.ts';
import {
	CHUNK_BYTES,
	CHUNK_TIMEOUT_MS,
	CREATE_TIMEOUT_MS,
	MAX_RETRIES,
	UploadFailure,
	uploadFile
} from './upload.ts';

beforeEach(() => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
	vi.spyOn(Math, 'random').mockReturnValue(1);
});

afterEach(() => {
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
	vi.useRealTimers();
});

async function run(
	blob: Blob,
	injections: Injection[],
	opts: { uploadId?: string; server?: ReturnType<typeof fakeUploads> } = {}
) {
	const server = opts.server ?? fakeUploads({ injections });
	vi.stubGlobal('fetch', server.fetch);
	const start = Date.now();
	let error: unknown = null;
	let result: unknown = null;
	const done = uploadFile(blob, 'post_image', () => {}, { uploadId: opts.uploadId })
		.then((r) => (result = r))
		.catch((e) => (error = e));
	await vi.runAllTimersAsync();
	await done;
	return { server, error, result, waited: Date.now() - start };
}

describe('timeouts', () => {
	it('ends a stalled chunk after 60 seconds, asks HEAD and goes on', async () => {
		const blob = patterned(CHUNK_BYTES + 10);
		const { server, error, waited } = await run(blob, [
			{ on: 'put', at: CHUNK_BYTES, answer: 'stall' }
		]);
		expect(error).toBeNull();
		expect(CHUNK_TIMEOUT_MS).toBe(60_000);
		expect(waited).toBeGreaterThanOrEqual(CHUNK_TIMEOUT_MS);
		const trail = server.requests.filter((r) => r.method !== 'POST').map((r) => r.method);
		expect(trail).toEqual(['PUT', 'PUT', 'HEAD', 'PUT']);
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('ends a stalled POST /uploads after 30 seconds as a network failure with nothing to resume', async () => {
		const { error, waited } = await run(patterned(10), [{ on: 'create', answer: 'stall' }]);
		expect(CREATE_TIMEOUT_MS).toBe(30_000);
		expect(waited).toBe(CREATE_TIMEOUT_MS);
		expect(error).toMatchObject({ kind: 'network', uploadId: null });
	});

	it('retries a stalled complete', async () => {
		const { error, result, server } = await run(patterned(10), [
			{ on: 'complete', answer: 'stall' }
		]);
		expect(error).toBeNull();
		expect(result).toMatchObject({ media: { id: '42' } });
		expect(server.requests.filter((r) => r.path.endsWith('/complete'))).toHaveLength(2);
	});
});

describe('resuming the same upload', () => {
	it('gives the upload id with a failure that happened after the upload was created', async () => {
		const injections: Injection[] = [];
		for (let i = 0; i <= MAX_RETRIES; i++)
			injections.push({ on: 'put', at: CHUNK_BYTES, answer: 'network' });
		const blob = patterned(2 * CHUNK_BYTES);
		const first = await run(blob, injections);
		expect(first.error).toBeInstanceOf(UploadFailure);
		expect(first.error).toMatchObject({ kind: 'network', uploadId: '7' });

		// Try again: no new upload, HEAD first, then only the missing bytes.
		const n0 = first.server.requests.length;
		const again = await run(blob, [], { uploadId: '7', server: first.server });
		expect(again.error).toBeNull();
		const trail = first.server.requests.slice(n0).map((r) => [r.method, r.path, r.offset]);
		expect(trail[0]).toEqual(['HEAD', '/uploads/7', null]);
		expect(trail.some(([m, p]) => m === 'POST' && p === '/uploads')).toBe(false);
		expect(trail[1]).toEqual(['PUT', '/uploads/7', CHUNK_BYTES]);
		expect(first.server.received()).toEqual(await bytesOf(blob));
	});
});

describe('complete whose answer is unknown', () => {
	it('repeats complete after a lost reply and gets the first answer again', async () => {
		const { error, result } = await run(patterned(10), [{ on: 'complete', answer: 'lost' }]);
		expect(error).toBeNull();
		expect(result).toMatchObject({ media: { id: '42' } });
	});

	it('asks HEAD after a 409 at complete and sends what the server lacks, then completes', async () => {
		const server = fakeUploads({
			injections: [{ on: 'complete', answer: 'status', status: 409, code: 'conflict' }]
		});
		const blob = patterned(CHUNK_BYTES + 10);
		// The server lost the tail of what it acknowledged: complete then answers 409.
		const original = server.fetch;
		let trimmed = false;
		const fetch = async (url: string, init: RequestInit = {}) => {
			if (url.endsWith('/complete') && !trimmed) {
				trimmed = true;
				server.truncate(CHUNK_BYTES);
			}
			return original(url, init);
		};
		vi.stubGlobal('fetch', fetch);
		let error: unknown = null;
		const done = uploadFile(blob, 'post_image', () => {}).catch((e) => (error = e));
		await vi.runAllTimersAsync();
		await done;
		expect(error).toBeNull();
		const after = server.requests.slice(
			server.requests.findIndex((r) => r.path.endsWith('/complete'))
		);
		expect(after.map((r) => r.method)).toEqual(['POST', 'HEAD', 'PUT', 'POST']);
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('says the upload is gone, never the connection, when complete and HEAD both answer 404', async () => {
		const { error } = await run(patterned(10), [
			{ on: 'complete', answer: 'status', status: 404, code: 'not_found' },
			{ on: 'head', answer: 'status', status: 404, code: 'not_found' }
		]);
		expect(error).toMatchObject({ kind: 'gone' });
	});
});

describe('what the server says', () => {
	it('does not trust an Upload-Offset beyond the end of the chunk just sent', async () => {
		const blob = patterned(2 * CHUNK_BYTES);
		const { server, error } = await run(blob, [
			{ on: 'put', at: 0, answer: 'bad_offset', header: String(2 * CHUNK_BYTES) }
		]);
		expect(error).toBeNull();
		expect(server.requests.some((r) => r.method === 'HEAD')).toBe(true);
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('ends repeated 429s on a chunk as busy, with the wait', async () => {
		const injections: Injection[] = [];
		for (let i = 0; i <= MAX_RETRIES; i++)
			injections.push({
				on: 'put',
				at: 0,
				answer: 'status',
				status: 429,
				code: 'rate_limited',
				retryAfter: '3'
			});
		const { error } = await run(patterned(10), injections);
		expect(error).toMatchObject({ kind: 'busy', retryAfter: 3, uploadId: '7' });
	});
});

describe('what HEAD answers', () => {
	// A dropped connection on the second chunk makes the uploader ask HEAD.
	const drop: Injection = { on: 'put', at: CHUNK_BYTES, answer: 'network' };

	it('retries a HEAD offset beyond the file, negative or not a number, keeping the upload', async () => {
		const blob = patterned(2 * CHUNK_BYTES);
		const bad = ['999999999', '-1', 'abc'].map((header): Injection => ({
			on: 'head',
			answer: 'bad_offset',
			header
		}));
		const { server, error } = await run(blob, [drop, ...bad]);
		expect(error).toBeNull();
		expect(server.requests.filter((r) => r.method === 'HEAD')).toHaveLength(4);
		expect(server.requests.filter((r) => r.path === '/uploads')).toHaveLength(1);
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('ends bad HEAD offsets past the bound as a network failure that keeps the upload id', async () => {
		const bad: Injection[] = [];
		for (let i = 0; i <= MAX_RETRIES; i++)
			bad.push({ on: 'head', answer: 'bad_offset', header: '-5' });
		const { error } = await run(patterned(2 * CHUNK_BYTES), [drop, ...bad]);
		expect(error).toMatchObject({ kind: 'network', uploadId: '7' });
	});

	it('waits the Retry-After of a 429 on HEAD, then goes on', async () => {
		const blob = patterned(2 * CHUNK_BYTES);
		const { server, error, waited } = await run(blob, [
			drop,
			{ on: 'head', answer: 'status', status: 429, code: 'rate_limited', retryAfter: '3' }
		]);
		expect(error).toBeNull();
		expect(waited).toBeGreaterThanOrEqual(3000);
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('ends a 429 on HEAD asking for more than a minute as busy, its wait clamped to a day', async () => {
		const { error } = await run(patterned(2 * CHUNK_BYTES), [
			drop,
			{ on: 'head', answer: 'status', status: 429, code: 'rate_limited', retryAfter: '999999' }
		]);
		expect(error).toMatchObject({ kind: 'busy', retryAfter: 86_400, uploadId: '7' });
	});
});
