// An upload the person cancels or that fails is discarded at once with DELETE /uploads/{id}
// (DECISIONS Revision 66), so its part and its declared bytes do not wait for the 24 hours of
// upload.gc. Only a caller that asks for it (`discardOnFailure`) discards; a caller that resumes
// a failed upload with its id keeps it.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fakeUploads, patterned, type Injection } from './fake-uploads.ts';
import { CHUNK_BYTES, UploadFailure, uploadFile } from './upload.ts';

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
	injections: Injection[],
	opts: { discardOnFailure?: boolean; abortAt?: number; failDiscard?: boolean } = {}
) {
	const server = fakeUploads({ injections });
	if (opts.failDiscard) server.failDiscards();
	vi.stubGlobal('fetch', server.fetch);
	const controller = new AbortController();
	const blob = patterned(CHUNK_BYTES * 2);
	let error: unknown = null;
	let result: unknown = null;
	const done = uploadFile(
		blob,
		'chat_attachment',
		(sent) => {
			if (opts.abortAt !== undefined && sent >= opts.abortAt) controller.abort();
		},
		{ signal: controller.signal, discardOnFailure: opts.discardOnFailure }
	)
		.then((r) => (result = r))
		.catch((e) => (error = e));
	await vi.runAllTimersAsync();
	await done;
	return { server, error, result };
}

const deletes = (server: ReturnType<typeof fakeUploads>) =>
	server.requests.filter((r) => r.method === 'DELETE');

describe('discarding an upload', () => {
	it('is asked for when the person cancels after the upload began', async () => {
		const { server, error } = await run([], { discardOnFailure: true, abortAt: CHUNK_BYTES });
		expect(error).not.toBeNull();
		expect(deletes(server)).toEqual([
			{ method: 'DELETE', path: '/uploads/7', offset: null, bodyBytes: 0 }
		]);
		expect(server.discarded()).toBe(true);
	});

	it('is asked for when the upload fails for good', async () => {
		const { server, error } = await run(
			[{ on: 'put', at: CHUNK_BYTES, answer: 'status', status: 413, code: 'payload_too_large' }],
			{ discardOnFailure: true }
		);
		expect(error).toBeInstanceOf(UploadFailure);
		expect(deletes(server)).toHaveLength(1);
		expect(server.discarded()).toBe(true);
	});

	it('is not asked for when the upload completes', async () => {
		const { server, error, result } = await run([], { discardOnFailure: true });
		expect(error).toBeNull();
		expect(result).not.toBeNull();
		expect(deletes(server)).toHaveLength(0);
	});

	it('is not asked for when the caller did not ask, so it can resume the upload by its id', async () => {
		const { server, error } = await run(
			[{ on: 'put', at: CHUNK_BYTES, answer: 'status', status: 413, code: 'payload_too_large' }],
			{}
		);
		expect(error).toBeInstanceOf(UploadFailure);
		expect(deletes(server)).toHaveLength(0);
	});

	it('is not asked for when the upload was never created', async () => {
		const { server, error } = await run(
			[{ on: 'create', answer: 'status', status: 403, code: 'quota_exceeded' }],
			{ discardOnFailure: true }
		);
		expect(error).toBeInstanceOf(UploadFailure);
		expect(deletes(server)).toHaveLength(0);
	});

	it('leaves the original failure as it was when the discard itself cannot be sent', async () => {
		const { server, error } = await run(
			[{ on: 'put', at: CHUNK_BYTES, answer: 'status', status: 413, code: 'payload_too_large' }],
			{ discardOnFailure: true, failDiscard: true }
		);
		expect(error).toBeInstanceOf(UploadFailure);
		expect((error as UploadFailure).kind).toBe('too_large');
		expect(deletes(server)).toHaveLength(1);
		expect(server.discarded()).toBe(false);
	});
});
