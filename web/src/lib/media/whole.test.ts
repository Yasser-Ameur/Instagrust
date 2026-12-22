// The completeness walk off the main thread: in the page it runs in slices that each examine at
// most 1 MiB and last at most 8 ms, stops when the generation is cancelled, and gives the same
// verdict as the walk the worker runs in one go.
import { describe, expect, it } from 'vitest';
import { SOS, jpegHeader, jpegSegment, pngChunk, pngHeader, webpLossy } from './fixtures.ts';
import { normalizeInWorker } from './normalize.worker.ts';
import {
	MAX_PNG_CHUNKS,
	SLICE_MS,
	SLICE_UNITS,
	wholeInSlices,
	wholeNow,
	type WholeKind
} from './whole.ts';

const MiB = 1024 * 1024;

// A JPEG whose scan is `n` bytes of the given two byte pattern, then the end of image marker.
function jpegScan(n: number, pair: (k: number) => [number, number]): Uint8Array<ArrayBuffer> {
	const head = jpegHeader(4000, 3000);
	const b = new Uint8Array(head.length + n + 2);
	b.set(head);
	for (let i = 0; i < n; i += 2) {
		const [x, y] = pair(i >> 1);
		b[head.length + i] = x;
		b[head.length + i + 1] = y;
	}
	b[b.length - 2] = 0xff;
	b[b.length - 1] = 0xd9;
	return b;
}
const stuffing = (n: number) => jpegScan(n, () => [0xff, 0x00]);
const restarts = (n: number) => jpegScan(n, (k) => [0xff, 0xd0 + (k % 8)]);

// A PNG of IHDR, `count` empty tEXt chunks and IEND.
function pngWithChunks(count: number): Uint8Array<ArrayBuffer> {
	const head = pngHeader(800, 600).slice(0, 33);
	const empty = pngChunk('tEXt', []);
	const iend = pngChunk('IEND', []);
	const b = new Uint8Array(head.length + count * empty.length + iend.length);
	b.set(head);
	for (let i = 0; i < count; i++) b.set(empty, head.length + i * empty.length);
	b.set(iend, head.length + count * empty.length);
	return b;
}

async function slices(b: Uint8Array, kind: WholeKind, now: () => number = () => 0) {
	const seen: number[] = [];
	const verdict = await wholeInSlices(b, kind, {
		pause: async () => {},
		now,
		onSlice: (units) => seen.push(units)
	});
	return { verdict, seen };
}

describe('the walk in the page', () => {
	it('splits 30 MiB of FF 00 stuffing into slices of at most 1 MiB each', async () => {
		const { verdict, seen } = await slices(stuffing(30 * MiB), 'jpeg');
		expect(verdict).toBe(true);
		expect(seen.length).toBeGreaterThan(1);
		expect(Math.max(...seen)).toBeLessThanOrEqual(SLICE_UNITS);
	});

	it('splits 30 MiB of restart markers the same way', async () => {
		const { verdict, seen } = await slices(restarts(30 * MiB), 'jpeg');
		expect(verdict).toBe(true);
		expect(seen.length).toBeGreaterThan(1);
		expect(Math.max(...seen)).toBeLessThanOrEqual(SLICE_UNITS);
	});

	it('splits a PNG of many chunks too', async () => {
		const { verdict, seen } = await slices(pngWithChunks(MAX_PNG_CHUNKS - 2), 'png');
		expect(verdict).toBe(true);
		expect(seen.length).toBeGreaterThan(1);
		expect(Math.max(...seen)).toBeLessThanOrEqual(SLICE_UNITS);
	});

	it('also ends a slice once 8 ms have passed by the clock', async () => {
		let t = 0;
		const { verdict, seen } = await slices(stuffing(4 * MiB), 'jpeg', () => (t += SLICE_MS));
		expect(verdict).toBe(true);
		// Every clock reading passes the limit, so each slice takes one step of the walk.
		expect(seen.length).toBeGreaterThan(4 * (MiB / SLICE_UNITS));
	});

	it('stops when the generation is cancelled, and does no more work', async () => {
		const generation = new AbortController();
		let pauses = 0;
		let sliced = 0;
		const walk = wholeInSlices(stuffing(30 * MiB), 'jpeg', {
			signal: generation.signal,
			now: () => 0,
			pause: async () => {
				if (++pauses === 2) generation.abort();
			},
			onSlice: () => sliced++
		});
		await expect(walk).rejects.toMatchObject({ name: 'AbortError' });
		expect(sliced).toBe(2);
	});
});

describe('the chunk cap', () => {
	it('walks at most 100,000 PNG chunks and refuses a file with more', () => {
		expect(MAX_PNG_CHUNKS).toBe(100_000);
		// IHDR and IEND count too.
		expect(wholeNow(pngWithChunks(MAX_PNG_CHUNKS - 2), 'png')).toBe(true);
		expect(wholeNow(pngWithChunks(MAX_PNG_CHUNKS - 1), 'png')).toBe(false);
	});
});

describe('the walk in the worker', () => {
	const camera = (end: boolean) =>
		new Uint8Array([
			0xff,
			0xd8,
			...jpegSegment(0xe1, [0x45, 0x78, 0x69, 0x66, 0, 0, 0xff, 0xd8, ...SOS, 0x11, 0xff, 0xd9]),
			...jpegSegment(0xc0, [8, 0x0b, 0xb8, 0x0f, 0xa0, 1, 1, 0x11, 0]),
			...SOS,
			...new Array(4000).fill(0x5a),
			...(end ? [0xff, 0xd9] : [])
		]);
	const progressive = (end: boolean) =>
		new Uint8Array([
			...jpegHeader(4000, 3000, { sof: 0xc2 }),
			0x12,
			0xff,
			0x00,
			...jpegSegment(0xc4, [0x10, ...new Array(16).fill(0)]),
			...SOS,
			0x34,
			0xff,
			0xd3,
			...(end ? [0x56, 0xff, 0xd9] : [])
		]);
	const png = (...chunks: number[][]) =>
		new Uint8Array([...pngHeader(800, 600).slice(0, 33), ...chunks.flat()]);
	const text = pngChunk('tEXt', [0x63, 0x00, 0x49, 0x45, 0x4e, 0x44]);
	const iend = pngChunk('IEND', []);
	const webpLies = () => {
		const cut = new Uint8Array(100);
		cut.set(webpLossy(1000, 750));
		const view = new DataView(cut.buffer);
		view.setUint32(4, cut.length - 8, true);
		view.setUint32(16, 4000, true);
		return cut;
	};
	const table: [string, WholeKind, Uint8Array<ArrayBuffer>, boolean][] = [
		['camera JPEG', 'jpeg', camera(true), true],
		['camera JPEG cut, its thumbnail whole', 'jpeg', camera(false), false],
		[
			'camera JPEG with 70 KiB after its end',
			'jpeg',
			new Uint8Array([...camera(true), ...new Array(70 * 1024).fill(0)]),
			true
		],
		['progressive JPEG', 'jpeg', progressive(true), true],
		['progressive JPEG cut in its second scan', 'jpeg', progressive(false), false],
		['FF 00 stuffing', 'jpeg', stuffing(64 * 1024), true],
		['restart markers', 'jpeg', restarts(64 * 1024), true],
		['PNG with "IEND" in tEXt', 'png', png(text, pngChunk('IDAT', [1, 2]), iend), true],
		['PNG cut after tEXt holding "IEND"', 'png', png(text, pngChunk('IDAT', [1, 2])), false],
		[
			'PNG with 70 KiB after IEND',
			'png',
			new Uint8Array([...png(iend), ...new Array(70 * 1024).fill(0)]),
			true
		],
		[
			'PNG chunk length 0xFFFFFFFF',
			'png',
			png([0xff, 0xff, 0xff, 0xff, 0x49, 0x44, 0x41, 0x54], iend),
			false
		],
		['PNG over the chunk cap', 'png', pngWithChunks(MAX_PNG_CHUNKS - 1), false],
		['lossy WebP', 'webp', webpLossy(1000, 750), true],
		['WebP cut, its RIFF size rewritten', 'webp', webpLies(), false]
	];

	it('gives the verdict the walk in the page gives, for every fixture', async () => {
		for (const [name, kind, bytes, whole] of table) {
			expect(wholeNow(bytes, kind), name).toBe(whole);
			expect(await normalizeInWorker({ check: kind, file: new Blob([bytes]) }), name).toEqual({
				whole
			});
			expect((await slices(bytes, kind)).verdict, name).toBe(whole);
		}
	});
});
