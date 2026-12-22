// The way back to the home feed with posts published while the reader was away. The kept window
// renders from post `from`, and the posts above it come back a step per frame. Two defects seen on
// 50549b0: with 0 new posts, the posts of the kept list above the window still mounting were
// counted as new, so "New posts" showed and led to an old post; with 3 new posts, the fill put
// their height above the reader with no spacer left to stand for it, and the post on screen moved
// down 1443 px.
import { describe, expect, it } from 'vitest';
import { alignShift, fillStep, rebase } from './way_back.ts';

const list = (n: number, from = 0) => Array.from({ length: n }, (_, i) => `p${from + i}`);

describe('a change of the list during the way back', () => {
	const kept = list(60);

	it('says no post is new when the refresh found none', () => {
		for (const from of [6, 46]) {
			expect(rebase({ ids: kept, from, hasEarlier: false }, kept)).toEqual({ from, fresh: 0 });
		}
	});

	it('counts only posts absent from the list before, and moves the window by them', () => {
		for (const n of [1, 3]) {
			const next = [...list(n, 1000), ...kept];
			expect(rebase({ ids: kept, from: 46, hasEarlier: false }, next)).toEqual({
				from: 46 + n,
				fresh: n
			});
			expect(rebase({ ids: kept, from: 0, hasEarlier: false }, next)).toEqual({
				from: 0,
				fresh: n
			});
		}
	});

	it('says nothing is new for posts kept apart, a replaced window or a page loaded back above', () => {
		expect(rebase({ ids: kept, from: 46, hasEarlier: false }, list(20, 1000)).fresh).toBe(0);
		const back = [...list(20, 2000), ...kept];
		expect(rebase({ ids: kept, from: 0, hasEarlier: true }, back)).toEqual({ from: 0, fresh: 0 });
		expect(rebase({ ids: kept, from: 10, hasEarlier: true }, back)).toEqual({
			from: 30,
			fresh: 0
		});
	});
});

describe('a step of the fill above the kept window', () => {
	it('takes a known height out of the spacer and scrolls nothing', () => {
		expect(fillStep(9000, 962)).toEqual({ spacer: 8038, scroll: 0 });
		expect(fillStep(962, 962)).toEqual({ spacer: 0, scroll: 0 });
	});

	it('scrolls past the height the spacer did not stand for, so the post on screen stays', () => {
		// Three posts published while away, 481 px each, came in above the first kept post.
		expect(fillStep(0, 962)).toEqual({ spacer: 0, scroll: 962 });
		expect(fillStep(4, 1443)).toEqual({ spacer: 0, scroll: 1439 });
	});

	it('scrolls whole pixels and leaves the fraction in the spacer, so nothing is rounded away', () => {
		// The browser lands a scroll on whole pixels: 1442.67 px scrolled as 1443, or 1442, left the
		// post on screen a pixel off after two steps.
		expect(fillStep(0.25, 962.5)).toEqual({ spacer: 0.75, scroll: 963 });
		const { spacer, scroll } = fillStep(0, 1442.67);
		expect(scroll).toBe(1443);
		expect(spacer).toBeCloseTo(0.33, 5);
	});
});

// A change of the list that moved the post on screen by a fraction of a pixel (posts prepended
// above it, a spacer emptied) was scrolled back by that fraction, and the browser landed the scroll
// on a whole pixel: the post ended 0.33 px off.
describe('scrolling back after a change of the list', () => {
	it('pads the spacer up to a whole pixel and scrolls whole pixels', () => {
		const down = alignShift(1442.67);
		expect(down.scroll).toBe(1443);
		expect(down.pad).toBeCloseTo(0.33, 5);
		const up = alignShift(-481.25);
		expect(up.scroll).toBe(-481);
		expect(up.pad).toBeCloseTo(0.25, 5);
	});

	it('changes nothing for a whole pixel shift', () => {
		expect(alignShift(962)).toEqual({ pad: 0, scroll: 962 });
		expect(alignShift(0)).toEqual({ pad: 0, scroll: 0 });
	});
});
