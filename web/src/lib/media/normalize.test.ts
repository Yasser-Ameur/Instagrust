import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	SOS,
	body,
	ftyp,
	ftypBrands,
	gif,
	jpegHeader,
	jpegSegment,
	pngChunk,
	pngHeader,
	webpExtended,
	webpLossless,
	webpLossy
} from './fixtures.ts';
import {
	JPEG_QUALITY,
	MAX_IMAGE_BYTES,
	NormalizeError,
	normalizePhoto,
	readHeader,
	resizesOnDecode,
	targetSize
} from './normalize.ts';

describe('readHeader', () => {
	it('reads a baseline and a progressive JPEG frame after an Exif segment', () => {
		expect(readHeader(jpegHeader(4032, 3024))).toEqual({
			type: 'jpeg',
			width: 4032,
			height: 3024
		});
		expect(readHeader(jpegHeader(640, 480, { sof: 0xc2, app1Bytes: 4000 }))).toMatchObject({
			width: 640,
			height: 480
		});
	});

	it('reads PNG size', () => {
		expect(readHeader(pngHeader(800, 600))).toEqual({
			type: 'png',
			width: 800,
			height: 600
		});
	});

	it('reads the three WebP kinds', () => {
		expect(readHeader(webpLossy(1000, 750))).toEqual({
			type: 'webp',
			width: 1000,
			height: 750
		});
		expect(readHeader(webpLossless(321, 123, true))).toEqual({
			type: 'webp',
			width: 321,
			height: 123
		});
		expect(readHeader(webpExtended(9000, 7000, false))).toEqual({
			type: 'webp',
			width: 9000,
			height: 7000
		});
	});

	it('names HEIC without a size, and refuses GIF, AVIF and unknown bytes', () => {
		expect(readHeader(ftyp('heic'))).toEqual({
			type: 'heic',
			width: null,
			height: null
		});
		expect(readHeader(ftypBrands('mif1', ['heic', 'mif1'])).type).toBe('heic');
		// mif1 alone could be HEIF or AVIF: the decoder decides.
		expect(readHeader(ftypBrands('mif1', ['mif1', 'miaf'])).type).toBe('heif');
		for (const bytes of [
			gif,
			ftyp('avif'),
			ftypBrands('mif1', ['mif1', 'avif']),
			ftypBrands('mif1', ['avis']),
			new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12])
		]) {
			expect(() => readHeader(bytes)).toThrow(NormalizeError);
			try {
				readHeader(bytes);
			} catch (e) {
				expect((e as NormalizeError).kind).toBe('unsupported');
			}
		}
	});

	it('gives a JPEG whose frame lies past the bytes read no size, so the decoder is asked', () => {
		const cut = jpegHeader(4000, 3000, { app1Bytes: 60_000 }).slice(0, 1000);
		expect(readHeader(cut)).toEqual({ type: 'jpeg', width: null, height: null });
	});
});

describe('targetSize', () => {
	it('fits the long side to 4,096 px keeping the aspect ratio', () => {
		expect(targetSize(8000, 6000)).toEqual({ width: 4096, height: 3072 });
		expect(targetSize(6000, 8000)).toEqual({ width: 3072, height: 4096 });
		expect(targetSize(8660, 5773)).toEqual({ width: 4096, height: 2731 });
	});

	it('never upscales and never rounds a side to zero', () => {
		expect(targetSize(3000, 4000)).toEqual({ width: 3000, height: 4000 });
		expect(targetSize(4096, 4096)).toEqual({ width: 4096, height: 4096 });
		expect(targetSize(20000, 2)).toEqual({ width: 4096, height: 1 });
	});
});

// Browser stand ins: an image element that reports its oriented size without decoding, an
// ImageBitmap factory and an OffscreenCanvas, each recording what the normaliser asked of it.
type Calls = {
	urls: string[];
	revoked: string[];
	bitmaps: { options: ImageBitmapOptions | undefined; closed: boolean }[];
	contexts: string[];
	ops: string[];
	encoded: { type?: string; quality?: number }[];
	imageSize: { width: number; height: number } | null;
	sources: string[];
	encodedBytes: number;
	// Calls with the empty picture of the resize feature test.
	probes: number;
};

let calls: Calls;

// `resize: false` is a browser whose createImageBitmap knows no resize options: it never reads
// them and decodes at the full size.
function installBrowser(opts: { bitmap?: boolean; swap?: boolean; resize?: boolean } = {}): void {
	calls = {
		urls: [],
		revoked: [],
		bitmaps: [],
		contexts: [],
		ops: [],
		encoded: [],
		imageSize: { width: 6000, height: 8000 },
		sources: [],
		encodedBytes: 1000,
		probes: 0
	};
	let n = 0;
	vi.spyOn(URL, 'createObjectURL').mockImplementation(() => {
		const url = `blob:test/${++n}`;
		calls.urls.push(url);
		return url;
	});
	vi.spyOn(URL, 'revokeObjectURL').mockImplementation((url: string) => {
		calls.revoked.push(url);
	});
	class FakeImage {
		naturalWidth = 0;
		naturalHeight = 0;
		decoding = '';
		onload: (() => void) | null = null;
		onerror: (() => void) | null = null;
		set src(_url: string) {
			queueMicrotask(() => {
				if (calls.imageSize) {
					this.naturalWidth = calls.imageSize.width;
					this.naturalHeight = calls.imageSize.height;
					this.onload?.();
				} else this.onerror?.();
			});
		}
	}
	vi.stubGlobal('Image', FakeImage);
	if (opts.bitmap !== false) {
		vi.stubGlobal('createImageBitmap', (source: Blob, given?: ImageBitmapOptions) => {
			const options = opts.resize === false ? {} : { ...given };
			if (source.size === 0) {
				calls.probes++;
				return Promise.reject(new DOMException('empty', 'InvalidStateError'));
			}
			const record = { options: given, closed: false };
			calls.bitmaps.push(record);
			return Promise.resolve({
				width: (opts.swap ? options.resizeHeight : options.resizeWidth) ?? 1,
				height: (opts.swap ? options.resizeWidth : options.resizeHeight) ?? 1,
				close: () => {
					record.closed = true;
					calls.ops.push('close');
				}
			});
		});
	} else vi.stubGlobal('createImageBitmap', undefined);
	class FakeCanvas {
		width: number;
		height: number;
		constructor(width: number, height: number) {
			this.width = width;
			this.height = height;
		}
		getContext(kind: string) {
			calls.contexts.push(kind);
			if (kind === 'bitmaprenderer')
				return {
					transferFromImageBitmap: (b: { close(): void }) => {
						calls.ops.push('transfer');
						b.close();
					}
				};
			return {
				set fillStyle(v: string) {
					calls.ops.push(`fillStyle ${v}`);
				},
				fillRect: (x: number, y: number, w: number, h: number) =>
					calls.ops.push(`fillRect ${x} ${y} ${w} ${h}`),
				drawImage: (s: unknown, x: number, y: number, w?: number, h?: number) => {
					calls.sources.push(s && typeof s === 'object' && 'close' in s ? 'bitmap' : 'img');
					calls.ops.push(`drawImage ${x} ${y}${w === undefined ? '' : ` ${w} ${h}`}`);
				}
			};
		}
		async convertToBlob(o: { type?: string; quality?: number }) {
			calls.encoded.push(o);
			return new Blob([new Uint8Array(calls.encodedBytes)], { type: o.type });
		}
	}
	vi.stubGlobal('OffscreenCanvas', FakeCanvas);
}

function file(bytes: Uint8Array<ArrayBuffer>, name: string, type: string): File {
	// Real files carry pixel data after the header and end with their format's end mark.
	return new File([bytes, new Uint8Array(body(bytes))], name, { type });
}

async function kindOf(p: Promise<unknown>): Promise<string> {
	try {
		await p;
		return 'resolved';
	} catch (e) {
		return e instanceof NormalizeError ? e.kind : `other: ${String(e)}`;
	}
}

beforeEach(() => installBrowser());
afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

describe('normalizePhoto', () => {
	it('decodes a photo once at its oriented target size, paints it on white and closes the bitmap', async () => {
		// The header says 8000 x 6000 landscape; the Exif orientation turns it portrait, which the
		// image element reports as 6000 x 8000.
		const out = await normalizePhoto(file(jpegHeader(8000, 6000), 'p.jpg', 'image/jpeg'));
		expect(calls.bitmaps).toHaveLength(1);
		expect(calls.bitmaps[0]?.options).toMatchObject({
			imageOrientation: 'from-image',
			resizeWidth: 3072,
			resizeHeight: 4096,
			resizeQuality: 'high'
		});
		// Never a 'bitmaprenderer' hand over: Chromium then encodes the original picture.
		expect(calls.contexts).toEqual(['2d']);
		expect(calls.ops).toEqual([
			'fillStyle #ffffff',
			'fillRect 0 0 3072 4096',
			'drawImage 0 0',
			'close'
		]);
		expect(calls.encoded).toEqual([{ type: 'image/jpeg', quality: JPEG_QUALITY }]);
		expect(out.type).toBe('image/jpeg');
		expect(calls.revoked).toEqual(calls.urls);
		expect(calls.urls).toHaveLength(1);
	});

	it('paints a transparent picture onto white too', async () => {
		calls.imageSize = { width: 800, height: 600 };
		await normalizePhoto(file(pngHeader(800, 600, { colourType: 6 }), 'a.png', 'image/png'));
		expect(calls.contexts).toEqual(['2d']);
		expect(calls.ops).toEqual([
			'fillStyle #ffffff',
			'fillRect 0 0 800 600',
			'drawImage 0 0',
			'close'
		]);
		expect(calls.bitmaps[0]?.options).toMatchObject({ resizeWidth: 800, resizeHeight: 600 });
	});

	it('refuses a GIF before anything is decoded or any URL made', async () => {
		expect(await kindOf(normalizePhoto(file(gif, 'a.gif', 'image/gif')))).toBe('unsupported');
		expect(calls.bitmaps).toHaveLength(0);
		expect(calls.urls).toHaveLength(0);
	});

	it('refuses a header over 50 megapixels before anything is decoded', async () => {
		const big = file(webpExtended(10_000, 5_001, false), 'big.webp', 'image/webp');
		expect(await kindOf(normalizePhoto(big))).toBe('too_many_pixels');
		expect(calls.bitmaps).toHaveLength(0);
		expect(calls.urls).toHaveLength(0);
	});

	it('accepts exactly 50 megapixels', async () => {
		calls.imageSize = { width: 10_000, height: 5_000 };
		const ok = file(webpExtended(10_000, 5_000, false), 'ok.webp', 'image/webp');
		expect(await kindOf(normalizePhoto(ok))).toBe('resolved');
		expect(calls.bitmaps[0]?.options).toMatchObject({ resizeWidth: 4096, resizeHeight: 2048 });
	});

	it('checks the pixel limit from the image element when the header holds no size, still before decoding', async () => {
		calls.imageSize = { width: 9000, height: 6000 };
		expect(await kindOf(normalizePhoto(file(ftyp('heic'), 'a.heic', 'image/heic')))).toBe(
			'too_many_pixels'
		);
		expect(calls.bitmaps).toHaveLength(0);
		expect(calls.revoked).toEqual(calls.urls);
	});

	it('says HEIC when the browser cannot open it, and revokes the URL', async () => {
		calls.imageSize = null;
		expect(await kindOf(normalizePhoto(file(ftyp('heic'), 'a.heic', '')))).toBe('heic');
		expect(calls.revoked).toEqual(calls.urls);
		expect(calls.urls).toHaveLength(1);
	});

	it('says unreadable when a JPEG does not load', async () => {
		calls.imageSize = null;
		expect(await kindOf(normalizePhoto(file(jpegHeader(10, 10), 'a.jpg', 'image/jpeg')))).toBe(
			'unreadable'
		);
	});

	it('refuses an encoded result above the 30 MiB image cap', async () => {
		calls.imageSize = { width: 4000, height: 3000 };
		calls.encodedBytes = MAX_IMAGE_BYTES + 1;
		expect(await kindOf(normalizePhoto(file(jpegHeader(4000, 3000), 'a.jpg', 'image/jpeg')))).toBe(
			'too_large'
		);
	});

	it('falls back to drawing the image element where createImageBitmap is missing', async () => {
		installBrowser({ bitmap: false });
		calls.imageSize = { width: 8000, height: 6000 };
		const out = await normalizePhoto(file(jpegHeader(8000, 6000), 'p.jpg', 'image/jpeg'));
		expect(calls.contexts).toEqual(['2d']);
		expect(calls.ops).toEqual([
			'fillStyle #ffffff',
			'fillRect 0 0 4096 3072',
			'drawImage 0 0 4096 3072'
		]);
		expect(out.type).toBe('image/jpeg');
		expect(calls.revoked).toEqual(calls.urls);
	});

	it('draws the image element, without a full size bitmap, where createImageBitmap knows no resize options', async () => {
		installBrowser({ resize: false });
		calls.imageSize = { width: 8000, height: 6000 };
		const out = await normalizePhoto(file(jpegHeader(8000, 6000), 'p.jpg', 'image/jpeg'));
		expect(calls.bitmaps).toHaveLength(0);
		expect(calls.sources).toEqual(['img']);
		expect(calls.ops).toContain('drawImage 0 0 4096 3072');
		expect(out.type).toBe('image/jpeg');
	});

	it('feature tests the resize options once', async () => {
		calls.imageSize = { width: 8000, height: 6000 };
		await normalizePhoto(file(jpegHeader(8000, 6000), 'a.jpg', 'image/jpeg'));
		await normalizePhoto(file(jpegHeader(8000, 6000), 'b.jpg', 'image/jpeg'));
		expect(calls.probes).toBe(1);
		expect(calls.bitmaps.map((b) => b.options)).toEqual([
			{
				imageOrientation: 'from-image',
				resizeWidth: 4096,
				resizeHeight: 3072,
				resizeQuality: 'high'
			},
			{
				imageOrientation: 'from-image',
				resizeWidth: 4096,
				resizeHeight: 3072,
				resizeQuality: 'high'
			}
		]);
		expect(calls.sources).toEqual(['bitmap', 'bitmap']);
	});

	it('refuses an empty file as unreadable', async () => {
		expect(await kindOf(normalizePhoto(new File([], 'x.jpg', { type: 'image/jpeg' })))).toBe(
			'unreadable'
		);
	});
});

describe('normalizePhoto off the main thread', () => {
	type Sent = { file: File; width: number; height: number; check?: string };
	let workers: { url: string; type?: string; sent: Sent[]; terminated: boolean }[];

	// `reply` answers the encode request; the completeness check gets `check`'s answer.
	function installWorker(
		reply: (sent: Sent) => unknown,
		check: () => unknown = () => ({ whole: true })
	): void {
		workers = [];
		class FakeWorker {
			record: (typeof workers)[number];
			onmessage: ((e: { data: unknown }) => void) | null = null;
			onerror: ((e: unknown) => void) | null = null;
			constructor(url: URL, opts?: { type?: string }) {
				this.record = { url: String(url), type: opts?.type, sent: [], terminated: false };
				workers.push(this.record);
			}
			postMessage(data: Sent) {
				this.record.sent.push(data);
				const answer = data.check ? check() : reply(data);
				queueMicrotask(() =>
					answer instanceof Error ? this.onerror?.(answer) : this.onmessage?.({ data: answer })
				);
			}
			terminate() {
				this.record.terminated = true;
			}
		}
		vi.stubGlobal('Worker', FakeWorker);
	}

	it('decodes and encodes in a module worker at the oriented target size, and ends the worker', async () => {
		const made = new Blob([new Uint8Array(500)], { type: 'image/jpeg' });
		installWorker(() => ({ blob: made }));
		const out = await normalizePhoto(file(jpegHeader(8000, 6000), 'p.jpg', 'image/jpeg'));
		expect(out).toBe(made);
		expect(workers).toHaveLength(2);
		expect(workers[1].url).toMatch(/normalize\.worker\.ts$/);
		expect(workers[1].type).toBe('module');
		expect(workers[1].sent[0]).toMatchObject({ width: 3072, height: 4096 });
		expect(workers.map((w) => w.terminated)).toEqual([true, true]);
		expect(calls.bitmaps).toHaveLength(0);
		expect(calls.revoked).toEqual(calls.urls);
	});

	it('still refuses a worker result above the 30 MiB cap', async () => {
		installWorker(() => ({
			blob: new Blob([new Uint8Array(MAX_IMAGE_BYTES + 1)], { type: 'image/jpeg' })
		}));
		expect(await kindOf(normalizePhoto(file(jpegHeader(800, 600), 'p.jpg', 'image/jpeg')))).toBe(
			'too_large'
		);
	});

	it('falls back to the page when the worker cannot do it or fails to start', async () => {
		for (const reply of [() => ({ blob: null }), () => new Error('worker failed')]) {
			installBrowser();
			installWorker(reply);
			const out = await normalizePhoto(file(jpegHeader(8000, 6000), 'p.jpg', 'image/jpeg'));
			expect(out.type).toBe('image/jpeg');
			expect(calls.bitmaps).toHaveLength(1);
			expect(workers).toHaveLength(2);
			expect(workers.map((w) => w.terminated)).toEqual([true, true]);
		}
	});

	it('runs the completeness check in the worker first, and takes its verdict', async () => {
		installWorker(
			() => ({ blob: new Blob([new Uint8Array(5)], { type: 'image/jpeg' }) }),
			() => ({ whole: false })
		);
		const out = normalizePhoto(file(jpegHeader(800, 600), 'p.jpg', 'image/jpeg'));
		expect(await kindOf(out)).toBe('unreadable');
		expect(workers[0]?.sent[0]).toMatchObject({ check: 'jpeg' });
		expect(workers[0]?.terminated).toBe(true);
		expect(calls.urls).toHaveLength(0);
	});

	it('stops when the generation is cancelled', async () => {
		vi.stubGlobal('Worker', undefined);
		const generation = new AbortController();
		generation.abort();
		const out = normalizePhoto(file(jpegHeader(800, 600), 'p.jpg', 'image/jpeg'), {
			signal: generation.signal
		});
		await expect(out).rejects.toMatchObject({ name: 'AbortError' });
		expect(calls.urls).toHaveLength(0);
	});
});

describe('files that are cut short', () => {
	const KiB = 1024;
	// Entropy coded data as an encoder writes it: an FF byte is always followed by 00 (stuffing),
	// and restart markers FF D0 to FF D7 sit between intervals.
	function scan(bytes: number): number[] {
		const out: number[] = [];
		for (let i = 0; out.length < bytes; i++)
			out.push(
				...(i % 97 === 0 ? [0xff, 0x00] : i % 1000 === 999 ? [0xff, 0xd0 + (i % 8)] : [0x5a])
			);
		return out;
	}
	const thumbnail = [
		0xff,
		0xd8,
		...jpegSegment(0xc0, [8, 0, 8, 0, 8, 1, 1, 0x11, 0]),
		...SOS,
		...scan(300),
		0xff,
		0xd9
	];
	// A camera JPEG: an Exif segment holding a whole thumbnail JPEG, the frame, a scan of `data`
	// bytes, then the end of image marker unless the file is cut.
	function camera(data: number, opts: { end?: boolean; trailer?: number } = {}): File {
		const parts = [
			0xff,
			0xd8,
			...jpegSegment(0xe1, [0x45, 0x78, 0x69, 0x66, 0, 0, ...thumbnail]),
			...jpegSegment(0xc0, [8, 0x0b, 0xb8, 0x0f, 0xa0, 1, 1, 0x11, 0]),
			...SOS,
			...scan(data),
			...(opts.end === false ? [] : [0xff, 0xd9])
		];
		return new File([new Uint8Array(parts), new Uint8Array(opts.trailer ?? 0)], 'c.jpg');
	}
	const sizeOk = () => (calls.imageSize = { width: 4000, height: 3000 });

	it('refuses a cut JPEG whose Exif thumbnail ends with FF D9 near the end of the file', async () => {
		const whole = camera(40 * KiB);
		const cut = new File([whole.slice(0, Math.floor(whole.size * 0.8))], 'c.jpg');
		expect(await kindOf(normalizePhoto(cut))).toBe('unreadable');
		expect(calls.bitmaps).toHaveLength(0);
		expect(calls.urls).toHaveLength(0);
		sizeOk();
		expect(await kindOf(normalizePhoto(whole))).toBe('resolved');
	});

	it('accepts a JPEG followed by 70 KiB or 5 MiB of trailing data, as motion photos carry', async () => {
		sizeOk();
		expect(await kindOf(normalizePhoto(camera(20 * KiB, { trailer: 70 * KiB })))).toBe('resolved');
		expect(await kindOf(normalizePhoto(camera(20 * KiB, { trailer: 5 * 1024 * KiB })))).toBe(
			'resolved'
		);
	});

	it('refuses a progressive JPEG cut inside its second scan', async () => {
		const progressive = (cut: boolean) =>
			new File(
				[
					new Uint8Array([
						...jpegHeader(4000, 3000, { sof: 0xc2 }),
						...scan(8 * KiB),
						...jpegSegment(0xc4, [0x10, ...new Array(16).fill(0)]),
						...SOS,
						...scan(8 * KiB),
						...(cut ? [] : [...SOS, ...scan(KiB), 0xff, 0xd9])
					])
				],
				'p.jpg'
			);
		expect(await kindOf(normalizePhoto(progressive(true)))).toBe('unreadable');
		sizeOk();
		expect(await kindOf(normalizePhoto(progressive(false)))).toBe('resolved');
	});

	it('reads restart markers and stuffed FF 00 bytes as scan data, not as an end', async () => {
		sizeOk();
		// Stuffing right before D9 bytes, restart markers and fill bytes before the end marker.
		const data = [0x12, 0xff, 0x00, 0xd9, 0xff, 0xd3, 0x34, 0xff, 0x00, 0xff, 0xd7];
		const f = (end: number[]) =>
			new File([new Uint8Array([...jpegHeader(4000, 3000), ...data, ...end])], 'r.jpg');
		expect(await kindOf(normalizePhoto(f([0xff, 0xff, 0xd9])))).toBe('resolved');
		expect(await kindOf(normalizePhoto(f([])))).toBe('unreadable');
	});

	const png = (...chunks: number[][]) =>
		new Uint8Array([...pngHeader(800, 600).slice(0, 33), ...chunks.flat()]);
	const iend = pngChunk('IEND', []);
	const text = pngChunk('tEXt', [0x63, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82]);

	it('refuses a PNG cut in half even when a tEXt chunk or the image data holds "IEND"', async () => {
		const whole = png(
			text,
			pngChunk('IDAT', [...scan(30 * KiB), 0x49, 0x45, 0x4e, 0x44, 0, 0]),
			iend
		);
		const half = new File([whole.slice(0, whole.length / 2)], 'h.png');
		expect(await kindOf(normalizePhoto(half))).toBe('unreadable');
		const idatOnly = png(pngChunk('IDAT', [...scan(30 * KiB), ...iend, ...scan(20 * KiB)]));
		const cutIdat = new File([idatOnly.slice(0, idatOnly.length - 10 * KiB)], 'i.png');
		expect(await kindOf(normalizePhoto(cutIdat))).toBe('unreadable');
		calls.imageSize = { width: 800, height: 600 };
		expect(await kindOf(normalizePhoto(new File([whole], 'w.png')))).toBe('resolved');
	});

	it('accepts a PNG with 70 KiB of trailing bytes after IEND', async () => {
		calls.imageSize = { width: 800, height: 600 };
		const f = new File([png(pngChunk('IDAT', scan(KiB)), iend), new Uint8Array(70 * KiB)], 't.png');
		expect(await kindOf(normalizePhoto(f))).toBe('resolved');
	});

	it('refuses at once a PNG chunk whose length runs past the file', async () => {
		const huge = [0xff, 0xff, 0xff, 0xff, 0x49, 0x44, 0x41, 0x54, ...scan(KiB)];
		const started = performance.now();
		expect(await kindOf(normalizePhoto(new File([png(huge, iend)], 'l.png')))).toBe('unreadable');
		expect(performance.now() - started).toBeLessThan(200);
	});

	it('refuses a cut WebP whose RIFF size was rewritten to the cut length', async () => {
		// A lossy WebP whose image chunk says 4,000 bytes, cut to 1,000, with the RIFF size made to fit.
		const whole = webpLossy(1000, 750);
		const cut = new Uint8Array(1000);
		cut.set(whole);
		const view = new DataView(cut.buffer);
		view.setUint32(4, cut.length - 8, true);
		view.setUint32(16, 4000, true);
		expect(await kindOf(normalizePhoto(new File([cut], 'x.webp')))).toBe('unreadable');
	});

	it('refuses a WebP shorter than its RIFF size and accepts one as long or longer', async () => {
		const header = webpLossy(1000, 750);
		// The RIFF size claims 100 bytes more than the file holds.
		const claims = header.slice();
		new DataView(claims.buffer).setUint32(4, header.length - 8 + 100, true);
		expect(await kindOf(normalizePhoto(new File([claims], 'x.webp')))).toBe('unreadable');
		calls.imageSize = { width: 1000, height: 750 };
		expect(await kindOf(normalizePhoto(new File([header], 'x.webp')))).toBe('resolved');
		expect(await kindOf(normalizePhoto(new File([header, new Uint8Array(3)], 'x.webp')))).toBe(
			'resolved'
		);
	});
});

describe('resizesOnDecode', () => {
	it('is true when createImageBitmap reads the resize options of the call', () => {
		const create = vi.fn((_s: Blob, o?: ImageBitmapOptions) => {
			void o?.resizeWidth;
			return Promise.reject(new Error('empty'));
		});
		expect(resizesOnDecode(create as unknown as typeof createImageBitmap)).toBe(true);
		expect(create).toHaveBeenCalledTimes(1);
	});

	it('is false when it ignores them, throws, or is missing', () => {
		const ignores = () => Promise.reject(new Error('empty'));
		const throws = () => {
			throw new TypeError('no');
		};
		expect(resizesOnDecode(ignores as unknown as typeof createImageBitmap)).toBe(false);
		expect(resizesOnDecode(throws as unknown as typeof createImageBitmap)).toBe(false);
		expect(resizesOnDecode(undefined)).toBe(false);
	});
});

describe('decoding that goes wrong', () => {
	it('does not draw a bitmap whose sides came back swapped, and draws the oriented image element instead', async () => {
		installBrowser({ swap: true });
		calls.imageSize = { width: 6000, height: 8000 };
		const out = await normalizePhoto(file(jpegHeader(8000, 6000), 'p.jpg', 'image/jpeg'));
		expect(out.type).toBe('image/jpeg');
		expect(calls.bitmaps[0]?.closed).toBe(true);
		expect(calls.sources).toEqual(['img']);
		expect(calls.ops).toContain('drawImage 0 0 3072 4096');
	});

	it('lets the decoder decide an ambiguous HEIF or AVIF file, and says unreadable when it cannot', async () => {
		calls.imageSize = null;
		expect(
			await kindOf(normalizePhoto(file(ftypBrands('mif1', ['mif1', 'miaf']), 'a.heif', '')))
		).toBe('unreadable');
		expect(calls.urls).toHaveLength(1);
	});
});

describe('the worker taking too long', () => {
	it('gives up on a silent worker after 30 seconds, for the check and for the encode, and does the work in the page', async () => {
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		const made: { terminated: boolean }[] = [];
		class SilentWorker {
			record = { terminated: false };
			onmessage = null;
			onerror = null;
			onmessageerror = null;
			constructor() {
				made.push(this.record);
			}
			postMessage() {}
			terminate() {
				this.record.terminated = true;
			}
		}
		vi.stubGlobal('Worker', SilentWorker);
		let out: Blob | null = null;
		const done = normalizePhoto(file(jpegHeader(800, 600), 'p.jpg', 'image/jpeg')).then(
			(b) => (out = b)
		);
		calls.imageSize = { width: 800, height: 600 };
		await vi.advanceTimersByTimeAsync(29_000);
		expect(made).toHaveLength(1);
		await vi.advanceTimersByTimeAsync(1_500);
		// The check fell back to the page; now the encode waits on its own worker.
		expect(made).toHaveLength(2);
		expect(out).toBeNull();
		await vi.advanceTimersByTimeAsync(30_000);
		await done;
		vi.useRealTimers();
		expect(made.map((w) => w.terminated)).toEqual([true, true]);
		expect(calls.bitmaps).toHaveLength(1);
		expect(out).not.toBeNull();
	});
});
