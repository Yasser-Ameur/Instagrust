// Whether a picture file is whole, walked by its own structure so a cut file is refused before
// decoding (DESIGN 4.9.1). Pure, with no DOM: the worker runs a walk in one go (wholeNow), and the
// page, when no worker can, runs the same walk in slices that yield to the event loop
// (wholeInSlices), so a hostile file cannot hold the main thread for more than a slice.
//
// Each walk is a generator that counts its work in units, one per byte of scan data examined and
// CHUNK_UNITS per segment or chunk header, and yields after about STEP units. The JPEG scan reads
// byte by byte: on 30 MiB of FF 00 stuffing that took 22 ms in Node 24, where indexOf(0xff) took
// 190 ms, because indexOf pays a native call for every FF; indexOf wins only on data without FF
// bytes (9 ms against 36 ms), which the byte loop still reads well inside a slice.

export type WholeKind = 'jpeg' | 'png' | 'webp';

// A slice of the walk in the page examines at most this many units and lasts at most this long.
export const SLICE_UNITS = 1024 * 1024;
export const SLICE_MS = 8;
// Walks over more chunks than this are refused. Real files stay far below: of 3,646 PNG files on
// the development machine the most chunks were 8,787 (a 36 MB noise picture), and Pillow writes
// 1,936 for a 127 MB one.
export const MAX_PNG_CHUNKS = 100_000;
const MAX_WEBP_CHUNKS = 100_000;

const STEP = 64 * 1024;
const CHUNK_UNITS = 16;
// A step yields at most this many units: it stops at the first header past STEP.
const MAX_STEP = STEP + CHUNK_UNITS;

type Walk = Generator<number, boolean, void>;

function u16be(b: Uint8Array, at: number): number {
	return (b[at] << 8) | b[at + 1];
}

function u32be(b: Uint8Array, at: number): number {
	return ((b[at] << 24) | (b[at + 1] << 16) | (b[at + 2] << 8) | b[at + 3]) >>> 0;
}

function u32le(b: Uint8Array, at: number): number {
	return (b[at] | (b[at + 1] << 8) | (b[at + 2] << 16) | (b[at + 3] << 24)) >>> 0;
}

function is(b: Uint8Array, at: number, type: string): boolean {
	return (
		b[at] === type.charCodeAt(0) &&
		b[at + 1] === type.charCodeAt(1) &&
		b[at + 2] === type.charCodeAt(2) &&
		b[at + 3] === type.charCodeAt(3)
	);
}

// A JPEG holds its primary image whole when its segments, walked by their lengths (so an Exif
// thumbnail inside APP1 is skipped), and each scan's entropy coded data, read to the next marker
// (FF 00 stuffing and FF D0 to FF D7 restart markers belong to the data), reach an end of image
// marker after at least one scan. Bytes after that marker are tolerated, as motion photos and some
// cameras append data there.
function* jpeg(b: Uint8Array): Walk {
	let i = 2;
	let scans = 0;
	let units = 0;
	while (i + 2 <= b.length) {
		if (units >= STEP) {
			yield units;
			units = 0;
		}
		units += CHUNK_UNITS;
		if (b[i] !== 0xff) return false;
		const marker = b[i + 1];
		if (marker === 0xff) {
			i++; // a fill byte
			continue;
		}
		if (marker === 0xd9) return scans > 0;
		if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) {
			i += 2;
			continue;
		}
		if (marker === 0xd8 || i + 4 > b.length) return false;
		const length = u16be(b, i + 2);
		if (length < 2) return false;
		i += 2 + length;
		if (marker !== 0xda) continue;
		scans++;
		let from = i;
		for (;;) {
			if (units + i - from >= STEP) {
				yield units + i - from;
				units = 0;
				from = i;
			}
			if (i + 1 >= b.length) return false;
			if (b[i] !== 0xff) i++;
			else if (b[i + 1] === 0x00 || (b[i + 1] >= 0xd0 && b[i + 1] <= 0xd7)) i += 2;
			else if (b[i + 1] === 0xff) i++;
			else break;
		}
		units += i - from;
	}
	return false;
}

// A PNG reaches its IEND chunk when its chunks, walked by their lengths from the signature, come
// to a chunk boundary whose type is IEND and whose length is 0, so "IEND" inside text or image data
// counts for nothing; a length running past the file means it was cut. Bytes after IEND are
// tolerated.
function* png(b: Uint8Array): Walk {
	let i = 8;
	let units = 0;
	for (let n = 0; i + 12 <= b.length; n++) {
		if (n >= MAX_PNG_CHUNKS) return false;
		if (units >= STEP) {
			yield units;
			units = 0;
		}
		units += CHUNK_UNITS;
		const length = u32be(b, i);
		if (is(b, i + 4, 'IEND')) return length === 0;
		i += 12 + length;
	}
	return false;
}

// A WebP holds its chunks whole when its RIFF size fits in the file and the chunks inside it,
// walked by their lengths, each end within that size, with an image chunk among them. A cut file
// whose RIFF size was rewritten to the cut length still has an image chunk running past it. Bytes
// after the RIFF size are tolerated.
function* webp(b: Uint8Array): Walk {
	const end = 8 + u32le(b, 4);
	if (end > b.length) return false;
	let image = false;
	let i = 12;
	let units = 0;
	for (let n = 0; i < end; n++) {
		if (n >= MAX_WEBP_CHUNKS || i + 8 > end) return false;
		if (units >= STEP) {
			yield units;
			units = 0;
		}
		units += CHUNK_UNITS;
		const length = u32le(b, i + 4);
		if (i + 8 + length > end) return false;
		image ||= is(b, i, 'VP8 ') || is(b, i, 'VP8L') || is(b, i, 'ANMF');
		i += 8 + length + (length & 1);
	}
	return image;
}

function walk(b: Uint8Array, kind: WholeKind): Walk {
	if (kind === 'jpeg') return jpeg(b);
	return kind === 'png' ? png(b) : webp(b);
}

// The walk in one go, for the worker.
export function wholeNow(b: Uint8Array, kind: WholeKind): boolean {
	const w = walk(b, kind);
	for (;;) {
		const r = w.next();
		if (r.done) return r.value;
	}
}

export type SliceOptions = {
	// The generation's signal: an abort stops the walk at the next slice.
	signal?: AbortSignal;
	// Gives the event loop a turn between slices; a new task by default.
	pause?: () => Promise<void>;
	now?: () => number;
	// Told the units each slice examined, for tests.
	onSlice?: (units: number) => void;
};

const nextTask = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

// The walk in the page: a slice takes steps while it stays within SLICE_UNITS and SLICE_MS, then
// the event loop gets a turn. Throws the signal's reason once the generation is cancelled.
export async function wholeInSlices(
	b: Uint8Array,
	kind: WholeKind,
	opts: SliceOptions = {}
): Promise<boolean> {
	const { signal, pause = nextTask, now = () => performance.now(), onSlice } = opts;
	signal?.throwIfAborted();
	const w = walk(b, kind);
	for (;;) {
		const start = now();
		let units = 0;
		do {
			const r = w.next();
			if (r.done) {
				onSlice?.(units);
				return r.value;
			}
			units += r.value;
		} while (units + MAX_STEP <= SLICE_UNITS && now() - start < SLICE_MS);
		onSlice?.(units);
		await pause();
		signal?.throwIfAborted();
	}
}
