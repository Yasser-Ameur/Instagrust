// node scripts/icons.mjs: draws the app's PNG icons from the vector mark of static/icon.svg and
// static/icon-maskable.svg, and writes them into static/. Phones want raster icons: Android asks
// the manifest for 192 and 512 px PNGs and a maskable one, and iOS takes only a PNG
// apple-touch-icon. The mark is a camera, a rounded square with a ring and a dot in it, so it is drawn here from the same numbers, with 4 x 4 samples a pixel for smooth edges, and encoded with the
// zlib Node ships. No image library is needed.
import { deflateSync, crc32 } from 'node:zlib';
import { writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

// The numbers of icon.svg, in its 512 unit box.
const WHITE = [0xff, 0xff, 0xff];
// The tile's gradient, from the bottom left corner to the top right one.
const STOPS = [
	[0xff, 0xa6, 0x2b],
	[0xf7, 0x62, 0x0a],
	[0xd4, 0x2e, 0x08]
];
const TILE_RADIUS = 118;
// The camera's body, an outline: half its side, its corner and its stroke.
const BODY = { half: 155, radius: 86, stroke: 31 };
const LENS = { r: 72, stroke: 31 };
const FLASH = { x: 347, y: 165, r: 20 };
// icon-maskable.svg fills the whole square and shrinks the mark to 72 percent about the centre,
// so it stays inside the safe circle a launcher's mask keeps.
const MASKABLE_SCALE = 0.72;

// The icons the app ships: the file, its size, and whether it is the full bleed maskable art.
// The apple-touch-icon is full bleed too, because iOS rounds the corners itself.
export const ICONS = [
	{ file: 'icon-192.png', size: 192, maskable: false },
	{ file: 'icon-512.png', size: 512, maskable: false },
	{ file: 'icon-maskable-512.png', size: 512, maskable: true },
	{ file: 'apple-touch-icon.png', size: 180, maskable: true }
];

const SAMPLES = 4;

// Signed distance from (px, py) to a rounded square: negative inside.
/** @param {number} px @param {number} py @param {number} cx @param {number} cy @param {number} half @param {number} radius */
function roundedSquare(px, py, cx, cy, half, radius) {
	const qx = Math.abs(px - cx) - half + radius;
	const qy = Math.abs(py - cy) - half + radius;
	const outside = Math.hypot(Math.max(qx, 0), Math.max(qy, 0));
	return outside + Math.min(Math.max(qx, qy), 0) - radius;
}

// The colour at a point of the 512 unit box, or null where the icon is transparent.
/** @param {number} x @param {number} y @param {boolean} maskable @returns {number[] | null} */
function colourAt(x, y, maskable) {
	const inTile = maskable || roundedSquare(x, y, 256, 256, 256, TILE_RADIUS) <= 0;
	if (!inTile) return null;
	// The maskable mark is the plain one seen through the inverse of its scale about the centre.
	const scale = maskable ? MASKABLE_SCALE : 1;
	const mx = 256 + (x - 256) / scale;
	const my = 256 + (y - 256) / scale;
	return inGlyph(mx, my) ? WHITE : gradientAt(x, y);
}

/** @param {number} x @param {number} y */
function inGlyph(x, y) {
	const { half, radius, stroke } = BODY;
	if (Math.abs(roundedSquare(x, y, 256, 256, half, radius)) <= stroke / 2) return true;
	if (Math.hypot(x - FLASH.x, y - FLASH.y) <= FLASH.r) return true;
	return Math.abs(Math.hypot(x - 256, y - 256) - LENS.r) <= LENS.stroke / 2;
}

/** @param {number} x @param {number} y */
function gradientAt(x, y) {
	const at = ((x + 512 - y) / 1024) * 2;
	const [from, to] = at < 1 ? [STOPS[0], STOPS[1]] : [STOPS[1], STOPS[2]];
	const part = at < 1 ? at : at - 1;
	return from.map((value, i) => value + (to[i] - value) * part);
}

// The icon as RGBA rows, each colour averaged over its samples with straight alpha.
/** @param {number} size @param {boolean} maskable */
export function renderIcon(size, maskable) {
	const rgba = new Uint8Array(size * size * 4);
	const unit = 512 / size;
	for (let row = 0; row < size; row++) {
		for (let col = 0; col < size; col++) {
			let r = 0;
			let g = 0;
			let b = 0;
			let covered = 0;
			for (let sy = 0; sy < SAMPLES; sy++) {
				for (let sx = 0; sx < SAMPLES; sx++) {
					const c = colourAt(
						(col + (sx + 0.5) / SAMPLES) * unit,
						(row + (sy + 0.5) / SAMPLES) * unit,
						maskable
					);
					if (!c) continue;
					r += c[0];
					g += c[1];
					b += c[2];
					covered++;
				}
			}
			const at = (row * size + col) * 4;
			if (covered > 0) {
				rgba[at] = Math.round(r / covered);
				rgba[at + 1] = Math.round(g / covered);
				rgba[at + 2] = Math.round(b / covered);
				rgba[at + 3] = Math.round((covered / (SAMPLES * SAMPLES)) * 255);
			}
		}
	}
	return rgba;
}

/** @param {string} type @param {Buffer} data */
function chunk(type, data) {
	const head = Buffer.alloc(8);
	head.writeUInt32BE(data.length, 0);
	head.write(type, 4, 'latin1');
	const crc = Buffer.alloc(4);
	crc.writeUInt32BE(crc32(Buffer.concat([head.subarray(4), data])), 0);
	return Buffer.concat([head, data, crc]);
}

// An 8 bit RGBA PNG, every row unfiltered.
/** @param {number} size @param {Uint8Array} rgba */
export function encodePng(size, rgba) {
	const ihdr = Buffer.alloc(13);
	ihdr.writeUInt32BE(size, 0);
	ihdr.writeUInt32BE(size, 4);
	ihdr.set([8, 6, 0, 0, 0], 8);
	const rows = Buffer.alloc(size * (size * 4 + 1));
	for (let row = 0; row < size; row++) {
		rows.set(rgba.subarray(row * size * 4, (row + 1) * size * 4), row * (size * 4 + 1) + 1);
	}
	return Buffer.concat([
		Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
		chunk('IHDR', ihdr),
		chunk('IDAT', deflateSync(rows, { level: 9 })),
		chunk('IEND', Buffer.alloc(0))
	]);
}

/** @param {{ size: number, maskable: boolean }} icon */
export function iconPng({ size, maskable }) {
	return encodePng(size, renderIcon(size, maskable));
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
	for (const icon of ICONS) {
		writeFileSync(new URL(`../static/${icon.file}`, import.meta.url), iconPng(icon));
		console.log(`static/${icon.file}`);
	}
}
