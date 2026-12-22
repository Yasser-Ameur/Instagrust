// Byte fixtures for the media tests: the smallest headers the parser reads, built field by field.

function u16be(n: number): number[] {
	return [(n >> 8) & 0xff, n & 0xff];
}

function u32be(n: number): number[] {
	return [(n >>> 24) & 0xff, (n >>> 16) & 0xff, (n >>> 8) & 0xff, n & 0xff];
}

function u32le(n: number): number[] {
	return [n & 0xff, (n >>> 8) & 0xff, (n >>> 16) & 0xff, (n >>> 24) & 0xff];
}

function ascii(s: string): number[] {
	return [...s].map((c) => c.charCodeAt(0));
}

// The start of scan header for three components; entropy coded data follows it.
export const SOS = [0xff, 0xda, 0, 12, 3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 0x3f, 0];

// A JPEG marker segment: FF, the marker, the length including itself, the data.
export function jpegSegment(marker: number, data: number[]): number[] {
	return [0xff, marker, ...u16be(data.length + 2), ...data];
}

// A JPEG start: SOI, an APP1 Exif segment of the given size, a start of frame segment of the
// given marker (0xc0 baseline, 0xc2 progressive) with the picture's size, then a start of scan.
export function jpegHeader(
	width: number,
	height: number,
	opts: { sof?: number; app1Bytes?: number } = {}
): Uint8Array<ArrayBuffer> {
	const app1 = [...ascii('Exif'), 0, 0, ...new Array(opts.app1Bytes ?? 32).fill(0x41)];
	const sof = [8, ...u16be(height), ...u16be(width), 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1];
	return new Uint8Array([
		0xff,
		0xd8,
		0xff,
		0xe1,
		...u16be(app1.length + 2),
		...app1,
		0xff,
		opts.sof ?? 0xc0,
		...u16be(sof.length + 2),
		...sof,
		...SOS
	]);
}

export function pngChunk(type: string, data: number[]): number[] {
	return [...u32be(data.length), ...ascii(type), ...data, 0, 0, 0, 0];
}

// A PNG start: signature, IHDR with the colour type, an optional tRNS, then IDAT.
export function pngHeader(
	width: number,
	height: number,
	opts: { colourType?: number; trns?: boolean } = {}
): Uint8Array<ArrayBuffer> {
	const ihdr = [...u32be(width), ...u32be(height), 8, opts.colourType ?? 2, 0, 0, 0];
	return new Uint8Array([
		0x89,
		0x50,
		0x4e,
		0x47,
		0x0d,
		0x0a,
		0x1a,
		0x0a,
		...pngChunk('IHDR', ihdr),
		...(opts.trns ? pngChunk('tRNS', [0, 0, 0, 0, 0, 0]) : []),
		...pngChunk('IDAT', [0, 0])
	]);
}

// A RIFF WebP of one chunk, then any further chunks given whole.
function riff(chunk: string, data: number[], more: number[] = []): Uint8Array<ArrayBuffer> {
	const body = [...ascii('WEBP'), ...ascii(chunk), ...u32le(data.length), ...data, ...more];
	return new Uint8Array([...ascii('RIFF'), ...u32le(body.length), ...body]);
}

// Lossy WebP: a key frame tag, the start code, then 14 bit width and height.
export function webpLossy(width: number, height: number): Uint8Array<ArrayBuffer> {
	return riff('VP8 ', [
		0x10,
		0x02,
		0x00,
		0x9d,
		0x01,
		0x2a,
		width & 0xff,
		width >> 8,
		height & 0xff,
		height >> 8
	]);
}

// Lossless WebP: the signature byte, then width - 1 and height - 1 in 14 bits each and the alpha bit.
export function webpLossless(
	width: number,
	height: number,
	alpha: boolean
): Uint8Array<ArrayBuffer> {
	const bits = (width - 1) | ((height - 1) << 14) | ((alpha ? 1 : 0) << 28);
	return riff('VP8L', [0x2f, ...u32le(bits)]);
}

// Extended WebP: flags, then canvas width - 1 and height - 1 in 24 bits each, then the image chunk
// every such file carries (here a lossless one).
export function webpExtended(
	width: number,
	height: number,
	alpha: boolean
): Uint8Array<ArrayBuffer> {
	const w = width - 1;
	const h = height - 1;
	return riff(
		'VP8X',
		[
			alpha ? 0x10 : 0,
			0,
			0,
			0,
			w & 0xff,
			(w >> 8) & 0xff,
			(w >> 16) & 0xff,
			h & 0xff,
			(h >> 8) & 0xff,
			(h >> 16) & 0xff
		],
		[...ascii('VP8L'), ...u32le(6), 0x2f, 0, 0, 0, 0, 0]
	);
}

// An ISO base media file start with the given major brand and compatible brands.
export function ftypBrands(major: string, compatible: string[]): Uint8Array<ArrayBuffer> {
	const size = 16 + 4 * compatible.length;
	return new Uint8Array([
		...u32be(size),
		...ascii('ftyp'),
		...ascii(major),
		0,
		0,
		0,
		0,
		...compatible.flatMap(ascii)
	]);
}

// The common shape: the major brand, then mif1 and the major brand again as compatible brands.
export function ftyp(brand: string): Uint8Array<ArrayBuffer> {
	return ftypBrands(brand, ['mif1', brand]);
}

// What follows a header in a complete file of its type: for a JPEG, scan data and the end of
// image marker; for a PNG, an IDAT chunk of that many bytes and IEND. A WebP is complete when its
// RIFF size covers it, which riff() writes, so it gets plain bytes, as does anything else.
export function body(header: Uint8Array, bytes = 64): number[] {
	const data = new Array<number>(bytes).fill(0x11);
	if (header[0] === 0xff && header[1] === 0xd8) return [...data, 0xff, 0xd9];
	if (header[0] === 0x89 && header[1] === 0x50)
		return [...pngChunk('IDAT', data), ...pngChunk('IEND', [])];
	return data;
}

export const gif = new Uint8Array([...ascii('GIF89a'), 1, 0, 1, 0, 0, 0, 0]);
