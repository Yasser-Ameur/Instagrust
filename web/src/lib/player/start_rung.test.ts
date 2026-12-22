// DESIGN 4.9.4: the player starts at the 480 rung in reels and at the 360 rung in the home feed,
// and caps at 480 on screens narrower than 600 CSS pixels.
import { describe, expect, it } from 'vitest';
import { levelPlan, rungOf } from './rungs.ts';

// The ladder of a 9:16 source with audio: video maxrate plus audio, in bit/s.
const VERTICAL = [
	{ width: 720, height: 1280, bitrate: 1_856_000 },
	{ width: 480, height: 854, bitrate: 944_000 },
	{ width: 360, height: 640, bitrate: 543_000 }
];

describe('rungOf', () => {
	it('names a level by the smallest box of the ladder that holds it', () => {
		expect(rungOf(720, 1280, 0)).toBe(720);
		expect(rungOf(1280, 720, 0)).toBe(720);
		expect(rungOf(480, 854, 0)).toBe(480);
		expect(rungOf(360, 640, 0)).toBe(360);
		// A square source: 720 x 720 is too wide for the 480 box.
		expect(rungOf(720, 720, 0)).toBe(720);
		expect(rungOf(480, 480, 0)).toBe(480);
		// A source taller than 9:16 is bound by the long side: 576 x 1280 is the 720 rung.
		expect(rungOf(576, 1280, 0)).toBe(720);
		expect(rungOf(384, 854, 0)).toBe(480);
		// The src rung of a small source ranks with 360, the lowest.
		expect(rungOf(240, 426, 0)).toBe(360);
	});

	it('falls back to the bitrate when a level carries no resolution', () => {
		expect(rungOf(0, 0, 1_856_000)).toBe(720);
		expect(rungOf(0, 0, 944_000)).toBe(480);
		expect(rungOf(0, 0, 543_000)).toBe(360);
		expect(rungOf(undefined, undefined, 498_000)).toBe(360);
	});
});

describe('levelPlan', () => {
	const index = (levels: typeof VERTICAL, w: number) => levels.findIndex((l) => l.width === w);

	it('starts reels at 480 and the feed at 360', () => {
		expect(levelPlan(VERTICAL, 'reels', 1280).start).toBe(index(VERTICAL, 480));
		expect(levelPlan(VERTICAL, 'feed', 1280).start).toBe(index(VERTICAL, 360));
	});

	it('caps at 480 below 600 CSS pixels and not from 600', () => {
		expect(levelPlan(VERTICAL, 'reels', 390).cap).toBe(index(VERTICAL, 480));
		expect(levelPlan(VERTICAL, 'feed', 599).cap).toBe(index(VERTICAL, 480));
		expect(levelPlan(VERTICAL, 'reels', 600).cap).toBe(-1);
		expect(levelPlan(VERTICAL, 'feed', 1280).cap).toBe(-1);
	});

	it('does not depend on the order of the levels', () => {
		const reversed = [...VERTICAL].reverse();
		expect(levelPlan(reversed, 'reels', 390)).toEqual({
			start: index(reversed, 480),
			cap: index(reversed, 480)
		});
	});

	it('takes the highest rung below the wanted one when that rung is missing', () => {
		const short = [VERTICAL[0], VERTICAL[2]];
		expect(levelPlan(short, 'reels', 1280).start).toBe(1);
		// Below 600 px with no 480 level, the cap is the highest level under it.
		expect(levelPlan(short, 'reels', 390).cap).toBe(1);
	});

	it('starts at the lowest level when every level is above the wanted rung', () => {
		const high = [VERTICAL[0], VERTICAL[1]];
		expect(levelPlan(high, 'feed', 1280).start).toBe(1);
		expect(levelPlan(high, 'feed', 390)).toEqual({ start: 1, cap: 1 });
		expect(levelPlan([VERTICAL[0]], 'feed', 390)).toEqual({ start: 0, cap: 0 });
	});

	it('plays the one src rung of a small source', () => {
		expect(levelPlan([{ width: 240, height: 426, bitrate: 498_000 }], 'reels', 390)).toEqual({
			start: 0,
			cap: 0
		});
	});

	it('has no plan for an empty ladder', () => {
		expect(levelPlan([], 'reels', 390)).toEqual({ start: -1, cap: -1 });
	});
});
