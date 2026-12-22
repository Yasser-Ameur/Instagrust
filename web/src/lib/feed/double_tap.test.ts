import { describe, expect, it } from 'vitest';
import { DoubleTap, SLOP, WINDOW_MS } from './double_tap.ts';

describe('DoubleTap', () => {
	it('counts two close taps, once, and starts afresh after', () => {
		const d = new DoubleTap();
		expect(d.tap(10, 10, 1000)).toBe(false);
		expect(d.tap(12, 11, 1000 + WINDOW_MS)).toBe(true);
		// A third tap is the first of the next pair.
		expect(d.tap(12, 11, 1000 + WINDOW_MS + 50)).toBe(false);
	});

	it('does not count taps that are slow or far apart', () => {
		const d = new DoubleTap();
		d.tap(0, 0, 0);
		expect(d.tap(0, 0, WINDOW_MS + 1)).toBe(false);
		d.reset();
		d.tap(0, 0, 0);
		expect(d.tap(SLOP + 1, 0, 100)).toBe(false);
	});
});
