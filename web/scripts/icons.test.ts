import { existsSync, readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { ICONS, iconPng, renderIcon } from './icons.mjs';

// The PNG icons in static/ are the script's output, byte for byte, so they always match the mark.

const file = (name: string) => new URL(`../static/${name}`, import.meta.url);

describe('the PNG icons', () => {
	it.each(ICONS)('ships $file as the script draws it', (icon) => {
		expect(existsSync(file(icon.file)), icon.file).toBe(true);
		const committed = readFileSync(file(icon.file));
		expect(committed.equals(iconPng(icon)), icon.file).toBe(true);
	});

	it.each(ICONS)('writes $file as an RGBA PNG of its size', (icon) => {
		const png = iconPng(icon);
		expect(png.subarray(1, 4).toString('latin1')).toBe('PNG');
		expect(png.readUInt32BE(16)).toBe(icon.size);
		expect(png.readUInt32BE(20)).toBe(icon.size);
		expect(png[24]).toBe(8);
		expect(png[25]).toBe(6);
	});

	it('leaves the corners of the rounded icon clear and fills the maskable one to the edge', () => {
		const plain = renderIcon(192, false);
		const full = renderIcon(192, true);
		expect(plain[3]).toBe(0);
		expect(full[3]).toBe(255);
		// The middle of the lens is the middle of the tile's gradient, and the ring around it is white.
		const pixel = (col: number, row: number) => [
			...plain.subarray((row * 192 + col) * 4, (row * 192 + col) * 4 + 4)
		];
		expect(pixel(96, 96)).toEqual([0xf7, 0x62, 0x0a, 255]);
		expect(pixel(123, 96)).toEqual([255, 255, 255, 255]);
	});

	it('keeps the maskable mark inside the safe circle of 40 percent of the size', () => {
		const size = 512;
		const rgba = renderIcon(size, true);
		for (let row = 0; row < size; row++) {
			for (let col = 0; col < size; col++) {
				const at = (row * size + col) * 4;
				if (rgba[at] !== 0xff || rgba[at + 1] !== 0xff) continue;
				expect(Math.hypot(col + 0.5 - 256, row + 0.5 - 256)).toBeLessThanOrEqual(0.4 * size);
			}
		}
	});
});
