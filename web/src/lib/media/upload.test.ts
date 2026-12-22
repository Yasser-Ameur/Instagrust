import { afterEach, describe, expect, it, vi } from 'vitest';
import { bytesOf, fakeUploads, patterned } from './fake-uploads.ts';
import { CHUNK_BYTES, uploadFile } from './upload.ts';

afterEach(() => {
	vi.unstubAllGlobals();
	vi.useRealTimers();
});

describe('uploadFile', () => {
	it('creates the upload, sends chunks in order with their offsets, and completes', async () => {
		const server = fakeUploads();
		vi.stubGlobal('fetch', server.fetch);
		const blob = patterned(2 * CHUNK_BYTES + 5);
		const result = await uploadFile(blob, 'post_image', () => {});
		expect(result.media?.id).toBe('42');
		expect(server.requests.map((r) => [r.method, r.path, r.offset])).toEqual([
			['POST', '/uploads', null],
			['PUT', '/uploads/7', 0],
			['PUT', '/uploads/7', CHUNK_BYTES],
			['PUT', '/uploads/7', 2 * CHUNK_BYTES],
			['POST', '/uploads/7/complete', null]
		]);
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('declares the size and the content type of the blob for its purpose', async () => {
		const sent: unknown[] = [];
		const server = fakeUploads();
		vi.stubGlobal('fetch', (url: string, init: RequestInit) => {
			if (url === '/api/v1/uploads') sent.push(JSON.parse(String(init.body)));
			return server.fetch(url, init);
		});
		await uploadFile(patterned(10, 'image/jpeg'), 'avatar', () => {});
		expect(sent).toEqual([{ purpose: 'avatar', byte_size: 10, content_type: 'image/jpeg' }]);
	});

	it('resumes from extra.offset after a 409 offset_mismatch, without asking HEAD', async () => {
		const server = fakeUploads({
			injections: [{ on: 'put', at: CHUNK_BYTES, answer: 'offset_mismatch', offset: 300_000 }]
		});
		vi.stubGlobal('fetch', server.fetch);
		const blob = patterned(2 * CHUNK_BYTES);
		await uploadFile(blob, 'post_image', () => {});
		const puts = server.requests.filter((r) => r.method === 'PUT').map((r) => r.offset);
		expect(puts).toEqual([0, CHUNK_BYTES, 300_000, 300_000 + CHUNK_BYTES]);
		expect(server.requests.some((r) => r.method === 'HEAD')).toBe(false);
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('asks HEAD when a 409 carries an offset it cannot use', async () => {
		const server = fakeUploads({
			injections: [
				{ on: 'put', at: CHUNK_BYTES, answer: 'offset_mismatch', offset: 99 * CHUNK_BYTES }
			]
		});
		vi.stubGlobal('fetch', server.fetch);
		const blob = patterned(2 * CHUNK_BYTES);
		await uploadFile(blob, 'post_image', () => {});
		expect(server.requests.filter((r) => r.method === 'HEAD')).toHaveLength(1);
		expect(server.received()).toEqual(await bytesOf(blob));
	});

	it('keeps at most one chunk in flight, sends each as a slice of at most one chunk, and never copies the whole file', async () => {
		const server = fakeUploads();
		vi.stubGlobal('fetch', server.fetch);
		const blob = patterned(3 * CHUNK_BYTES + 1);
		const copies = vi.spyOn(blob, 'arrayBuffer');
		const streams = vi.spyOn(blob, 'stream');
		await uploadFile(blob, 'post_image', () => {});
		expect(server.maxInFlight()).toBe(1);
		const puts = server.bodies;
		expect(puts).toHaveLength(4);
		for (const body of puts) {
			expect(body).toBeInstanceOf(Blob);
			expect((body as Blob).size).toBeLessThanOrEqual(CHUNK_BYTES);
		}
		expect(copies).not.toHaveBeenCalled();
		expect(streams).not.toHaveBeenCalled();
	});

	it('reports progress that never goes back, from 0 to the full size', async () => {
		const server = fakeUploads({
			injections: [
				{ on: 'put', at: CHUNK_BYTES, answer: 'offset_mismatch', offset: 1000 },
				{ on: 'put', at: 1000 + CHUNK_BYTES, answer: 'network', keep: 10 }
			]
		});
		vi.stubGlobal('fetch', server.fetch);
		vi.spyOn(Math, 'random').mockReturnValue(0);
		const seen: [number, number][] = [];
		const size = 3 * CHUNK_BYTES;
		await uploadFile(patterned(size), 'post_image', (sent, total) => seen.push([sent, total]));
		expect(seen[0]).toEqual([0, size]);
		expect(seen.at(-1)).toEqual([size, size]);
		for (let i = 1; i < seen.length; i++) {
			expect(seen[i][0]).toBeGreaterThan(seen[i - 1][0]);
			expect(seen[i][1]).toBe(size);
		}
	});

	it('sends the requests uncached and with the session cookie', async () => {
		const inits: RequestInit[] = [];
		const server = fakeUploads();
		vi.stubGlobal('fetch', (url: string, init: RequestInit) => {
			inits.push(init);
			return server.fetch(url, init);
		});
		await uploadFile(patterned(10), 'post_image', () => {});
		expect(inits.length).toBeGreaterThanOrEqual(3);
		for (const init of inits) {
			expect(init.cache).toBe('no-store');
			expect(init.credentials).toBe('same-origin');
		}
	});
});
