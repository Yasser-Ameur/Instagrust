// Turns a photo the user picked into the JPEG the server expects (DESIGN 4.9.1): decoded by the
// browser, turned upright by its Exif orientation, at most 4,096 px on the long side (never
// enlarged), and encoded again at quality 0.9 from pixels alone, so no Exif, GPS position, maker
// note, comment, XMP packet or colour profile of the original leaves the device. The server
// decodes and encodes again anyway (R20); this is the first line.
//
// What happens to special pictures:
// - Transparency: every picture is painted onto an opaque white canvas, so transparent pixels come
//   out white, as the server composites alpha onto white (DESIGN 4.9.3); JPEG has no alpha.
// - Animation: an animated WebP or PNG becomes its first frame, because the browser's still image
//   decoder gives that frame.
// - HEIC and HEIF: decoded where the browser can (Safari); elsewhere the picker says the browser
//   cannot open it. The ftyp box's major and compatible brands decide: a HEVC brand is HEIC, an
//   AVIF brand is refused as not supported here, and the bare mif1 or msf1 brands could be either,
//   so the browser's decoder decides and a failure reads as an unreadable photo.
// - Cut files: a file that stops early is refused as unreadable before decoding. A JPEG's markers
//   are walked to an end of image marker after its last scan, a PNG's chunks are walked to a real
//   IEND chunk, and a WebP's chunks are walked inside a RIFF size that fits in the file; bytes after
//   the end are tolerated.
// - Wide gamut colour: the browser converts the picture to the canvas's sRGB while decoding, so
//   colours outside sRGB are clipped; the original profile is dropped (Chromium's encoder writes
//   its own sRGB profile).
//
// Memory and responsiveness: the image element only measures the picture (an element outside the
// document is never decoded). A module worker then decodes the file once with createImageBitmap,
// already at the target size, draws it onto an OffscreenCanvas, closes the bitmap and encodes, so
// no step runs on the main thread; two copies at the target size exist only for that one draw
// call, and the page never holds a full size copy. The browser's decoder may hold the full size
// picture inside createImageBitmap while it scales. Without workers or OffscreenCanvas the same
// steps run in the page, and without createImageBitmap at a size the image element is drawn
// scaled. A worker silent for 30 s is stopped and the page does the work once instead. The bitmap
// is never handed over through a 'bitmaprenderer' context: Chromium 151 then
// encodes the original picture, at its full size and without its orientation.

import { encodeAt, paintAndEncode } from './encode.ts';
import { wholeInSlices } from './whole.ts';

export const MAX_LONG_SIDE = 4096;
// media.max_image_pixels (DESIGN 4.9.3, 4.13): a bigger source is refused before decoding.
export const MAX_SOURCE_PIXELS = 50_000_000;
// The upload size cap for images (DESIGN 4.4.3).
export const MAX_IMAGE_BYTES = 30 * 1024 * 1024;
// How much of the file the header parser reads. A JPEG whose frame header lies further in is
// measured by the image element instead, still before any decoding.
const HEADER_BYTES = 256 * 1024;

export { JPEG_QUALITY } from './encode.ts';

// 'heif' is an ISO base media file that could be HEIF or AVIF: the decoder decides.
export type SourceType = 'jpeg' | 'png' | 'webp' | 'heic' | 'heif';
export type Header = { type: SourceType; width: number | null; height: number | null };
export type NormalizeKind = 'unsupported' | 'heic' | 'too_many_pixels' | 'too_large' | 'unreadable';

export class NormalizeError extends Error {
	kind: NormalizeKind;
	constructor(kind: NormalizeKind) {
		super(kind);
		this.name = 'NormalizeError';
		this.kind = kind;
	}
}

const HEIC_BRANDS = new Set(['heic', 'heix', 'hevc', 'hevx', 'heim', 'heis']);
const AVIF_BRANDS = new Set(['avif', 'avis']);
const GENERIC_BRANDS = new Set(['mif1', 'msf1', 'heif', 'miaf']);

// The major and compatible brands of an ftyp box at the start of the bytes.
function brands(b: Uint8Array): string[] {
	const size = Math.min(u32be(b, 0), b.length, 256);
	const out = [ascii(b, 8, 4)];
	for (let i = 16; i + 4 <= size; i += 4) out.push(ascii(b, i, 4));
	return out;
}

function ascii(b: Uint8Array, at: number, n: number): string {
	return at + n > b.length ? '' : String.fromCharCode(...b.subarray(at, at + n));
}

function u16be(b: Uint8Array, at: number): number {
	return (b[at] << 8) | b[at + 1];
}

function u32be(b: Uint8Array, at: number): number {
	return ((b[at] << 24) | (b[at + 1] << 16) | (b[at + 2] << 8) | b[at + 3]) >>> 0;
}

function u16le(b: Uint8Array, at: number): number {
	return b[at] | (b[at + 1] << 8);
}

function u24le(b: Uint8Array, at: number): number {
	return b[at] | (b[at + 1] << 8) | (b[at + 2] << 16);
}

function u32le(b: Uint8Array, at: number): number {
	return (b[at] | (b[at + 1] << 8) | (b[at + 2] << 16) | (b[at + 3] << 24)) >>> 0;
}

// Walks the JPEG segments to the first start of frame marker (SOF0 to SOF15 without DHT, JPG and
// DAC), which holds the stored size.
function jpegSize(b: Uint8Array): { width: number; height: number } | null {
	let i = 2;
	while (i + 4 <= b.length) {
		if (b[i] !== 0xff) return null;
		while (b[i + 1] === 0xff && i + 2 < b.length) i++;
		const marker = b[i + 1];
		if ((marker >= 0xd0 && marker <= 0xd7) || marker === 0x01) {
			i += 2;
			continue;
		}
		if (marker === 0xd9 || marker === 0xda || i + 4 > b.length) return null;
		const length = u16be(b, i + 2);
		const isFrame = marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker);
		if (isFrame) {
			if (i + 9 > b.length) return null;
			return { height: u16be(b, i + 5), width: u16be(b, i + 7) };
		}
		i += 2 + length;
	}
	return null;
}

function webpSize(b: Uint8Array): { width: number; height: number } | null {
	const chunk = ascii(b, 12, 4);
	const d = 20;
	const lossy = b[d + 3] === 0x9d && b[d + 4] === 0x01 && b[d + 5] === 0x2a;
	if (chunk === 'VP8 ' && b.length >= d + 10 && lossy)
		return { width: u16le(b, d + 6) & 0x3fff, height: u16le(b, d + 8) & 0x3fff };
	if (chunk === 'VP8L' && b.length >= d + 5 && b[d] === 0x2f) {
		const bits = u32le(b, d + 1);
		return { width: (bits & 0x3fff) + 1, height: ((bits >>> 14) & 0x3fff) + 1 };
	}
	if (chunk === 'VP8X' && b.length >= d + 10)
		return { width: u24le(b, d + 4) + 1, height: u24le(b, d + 7) + 1 };
	return null;
}

// The type and stored size of a picture from its first bytes. Throws
// NormalizeError('unsupported') for anything but JPEG, PNG, WebP and HEIC or HEIF. The size is null
// where the bytes do not reach it (or for HEIC, whose size lives in nested boxes).
export function readHeader(bytes: Uint8Array): Header {
	if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
		const size = jpegSize(bytes);
		return { type: 'jpeg', width: size?.width ?? null, height: size?.height ?? null };
	}
	const png = ascii(bytes, 0, 8) === '\x89PNG\r\n\x1a\n' && ascii(bytes, 12, 4) === 'IHDR';
	if (png && bytes.length >= 24)
		return { type: 'png', width: u32be(bytes, 16), height: u32be(bytes, 20) };
	if (ascii(bytes, 0, 4) === 'RIFF' && ascii(bytes, 8, 4) === 'WEBP') {
		const size = webpSize(bytes);
		if (size) return { type: 'webp', ...size };
	}
	if (ascii(bytes, 4, 4) === 'ftyp') {
		const all = brands(bytes);
		if (all.some((x) => AVIF_BRANDS.has(x))) throw new NormalizeError('unsupported');
		if (all.some((x) => HEIC_BRANDS.has(x))) return { type: 'heic', width: null, height: null };
		if (all.some((x) => GENERIC_BRANDS.has(x))) return { type: 'heif', width: null, height: null };
	}
	throw new NormalizeError('unsupported');
}

// The long side fitted to `max`, the short side scaled to match and never below 1; a picture that
// already fits keeps its size.
export function targetSize(
	width: number,
	height: number,
	max: number = MAX_LONG_SIDE
): { width: number; height: number } {
	const long = Math.max(width, height);
	if (long <= max) return { width, height };
	const short = Math.max(1, Math.round((Math.min(width, height) * max) / long));
	return width >= height ? { width: max, height: short } : { width: short, height: max };
}

// The image element reports the size after the Exif orientation without decoding pixels, as
// long as it is not in the document. Resolves null when the browser cannot read the file.
function measure(url: string): Promise<HTMLImageElement | null> {
	return new Promise((resolve) => {
		const img = new Image();
		img.decoding = 'async';
		img.onload = () => resolve(img);
		img.onerror = () => resolve(null);
		img.src = url;
	});
}

// How long the worker may take before the page does the work itself, once.
const WORKER_LIMIT_MS = 30_000;

// Posts one request to a fresh module worker and reads its answer. Null where workers are missing,
// or when the worker fails, answers something unreadable, or takes more than 30 seconds; an abort
// of the generation ends the worker and throws its reason.
async function inWorker<T>(
	request: unknown,
	read: (data: unknown) => T | null,
	signal?: AbortSignal
): Promise<T | null> {
	signal?.throwIfAborted();
	if (typeof Worker !== 'function') return null;
	let worker: Worker;
	try {
		worker = new Worker(new URL('./normalize.worker.ts', import.meta.url), { type: 'module' });
	} catch {
		return null;
	}
	let timer: ReturnType<typeof setTimeout> | undefined;
	let onAbort = () => {};
	try {
		return await new Promise<T | null>((resolve, reject) => {
			timer = setTimeout(() => resolve(null), WORKER_LIMIT_MS);
			onAbort = () => reject(signal?.reason);
			signal?.addEventListener('abort', onAbort, { once: true });
			worker.onmessage = (e: MessageEvent<unknown>) => resolve(read(e.data));
			worker.onerror = () => resolve(null);
			worker.onmessageerror = () => resolve(null);
			worker.postMessage(request);
		});
	} finally {
		clearTimeout(timer);
		signal?.removeEventListener('abort', onAbort);
		worker.terminate();
	}
}

// Whether the file holds a whole picture of its type (whole.ts), asked before anything is decoded:
// a browser fills a cut picture's missing part with a flat colour and would encode it as a whole
// image. The walk runs in the worker; where no worker answers, the page runs it in slices that
// yield to the event loop. HEIC and HEIF are left to the decoder.
async function isWhole(file: File, type: SourceType, signal?: AbortSignal): Promise<boolean> {
	if (type === 'heic' || type === 'heif') return true;
	const verdict = await inWorker(
		{ check: type, file },
		(d) => {
			const whole = (d as { whole?: unknown } | null)?.whole;
			return typeof whole === 'boolean' ? whole : null;
		},
		signal
	);
	if (verdict !== null) return verdict;
	return wholeInSlices(new Uint8Array(await file.arrayBuffer()), type, { signal });
}

// Decodes and encodes in the worker, so no step blocks the page. Null where OffscreenCanvas is
// missing or the worker cannot do it.
function encodeInWorker(
	file: File,
	width: number,
	height: number,
	signal?: AbortSignal
): Promise<Blob | null> {
	if (typeof OffscreenCanvas !== 'function') return Promise.resolve(null);
	return inWorker(
		{ file, width, height },
		(d) => {
			const blob = (d as { blob?: unknown } | null)?.blob;
			return blob instanceof Blob ? blob : null;
		},
		signal
	);
}

// Whether createImageBitmap knows the resize options. A browser that knows them reads the options'
// members while it converts the call's arguments, before it looks at the empty picture it then
// refuses; one that does not never reads them.
export function resizesOnDecode(create: typeof createImageBitmap | undefined): boolean {
	if (typeof create !== 'function') return false;
	let read = false;
	const options = {
		get resizeWidth() {
			read = true;
			return 1;
		},
		resizeHeight: 1
	};
	try {
		create(new Blob([]), options).catch(() => {});
	} catch {
		return false;
	}
	return read;
}

// The feature test runs once for the page's createImageBitmap.
let tested: { create: unknown; resizes: boolean } | null = null;
function canResize(): boolean {
	const create = typeof createImageBitmap === 'function' ? createImageBitmap : undefined;
	if (tested === null || tested.create !== create)
		tested = { create, resizes: resizesOnDecode(create) };
	return tested.resizes;
}

// The same work in the page: one asynchronous decode at the target size and the small bitmap drawn
// (encodeAt). Where createImageBitmap knows no resize options, or its bitmap comes back in another
// shape, the image element is drawn scaled by the canvas instead.
async function inPage(
	file: File,
	img: HTMLImageElement,
	width: number,
	height: number
): Promise<Blob | null> {
	const atSize = canResize() ? await encodeAt(file, width, height) : null;
	return atSize ?? (await paintAndEncode(img, width, height, true));
}

// `signal` is the generation's: an abort stops the work at the next step and throws its reason.
export async function normalizePhoto(
	file: File,
	opts: { signal?: AbortSignal } = {}
): Promise<Blob> {
	const { signal } = opts;
	signal?.throwIfAborted();
	if (file.size === 0) throw new NormalizeError('unreadable');
	const head = new Uint8Array(await file.slice(0, HEADER_BYTES).arrayBuffer());
	const header = readHeader(head);
	const { width: hw, height: hh } = header;
	if (hw !== null && hh !== null && hw * hh > MAX_SOURCE_PIXELS)
		throw new NormalizeError('too_many_pixels');
	if (!(await isWhole(file, header.type, signal))) throw new NormalizeError('unreadable');
	signal?.throwIfAborted();

	const url = URL.createObjectURL(file);
	try {
		const img = await measure(url);
		if (!img) throw new NormalizeError(header.type === 'heic' ? 'heic' : 'unreadable');
		const { naturalWidth: w, naturalHeight: h } = img;
		if (w === 0 || h === 0) throw new NormalizeError('unreadable');
		if (w * h > MAX_SOURCE_PIXELS) throw new NormalizeError('too_many_pixels');
		const { width, height } = targetSize(w, h);
		signal?.throwIfAborted();
		const blob =
			(await encodeInWorker(file, width, height, signal)) ??
			(await inPage(file, img, width, height));
		if (!blob || blob.type !== 'image/jpeg') throw new NormalizeError('unreadable');
		if (blob.size > MAX_IMAGE_BYTES) throw new NormalizeError('too_large');
		return blob;
	} finally {
		URL.revokeObjectURL(url);
	}
}
