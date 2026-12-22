// The side of the QR code on a page: a whole number of pixels for every module, so a camera reads
// clean edges at pixel ratio 1 and 2 (version 13 did not decode at 280 px).
import { describe, expect, it } from 'vitest';
import { qrSidePx } from './qr.ts';

describe('the side of a shown QR code', () => {
	it('is a whole multiple of the modules, never wider than the room or the cap', () => {
		// Version 13 is 69 modules and 8 more for the quiet zone.
		expect(qrSidePx(248, 77, 352)).toBe(231);
		expect(qrSidePx(288, 77, 352)).toBe(231);
		expect(qrSidePx(308, 77, 352)).toBe(308);
		expect(qrSidePx(1000, 77, 352)).toBe(308);
		expect(qrSidePx(1000, 77, 352) % 77).toBe(0);
	});

	it('gives every module at least one pixel and nothing before the room is known', () => {
		expect(qrSidePx(50, 77, 352)).toBe(77);
		expect(qrSidePx(0, 77, 352)).toBe(0);
	});
});
