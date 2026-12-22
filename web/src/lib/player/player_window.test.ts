// Which videos hold a player, and when one may start by itself: only the reel on screen and its
// two neighbours hold one, a video plays by itself only while wanted and never with reduced motion,
// and a video that failed waits for the reader's Try again. The no-picture and stall times are
// tested on the player itself (player_control.test.ts).
import { describe, expect, it } from 'vitest';
import { holdsPlayer, startsByItself } from './lifecycle.ts';

describe('holdsPlayer', () => {
	it('holds the reel on screen and the one before and after it', () => {
		expect([0, 1, 2, 3, 4, 5].filter((i) => holdsPlayer(i, 3))).toEqual([2, 3, 4]);
		expect([0, 1, 2].filter((i) => holdsPlayer(i, 0))).toEqual([0, 1]);
	});
});

describe('startsByItself', () => {
	it('starts a wanted video, before and after it was attached', () => {
		expect(startsByItself('poster', true, false)).toBe(true);
		expect(startsByItself('playing', true, false)).toBe(true);
	});

	it('never starts one that is not wanted, or with reduced motion asked for', () => {
		expect(startsByItself('poster', false, false)).toBe(false);
		expect(startsByItself('poster', true, true)).toBe(false);
		expect(startsByItself('playing', true, true)).toBe(false);
	});

	it('leaves a failed or unplayable video, or one already being attached, alone', () => {
		expect(startsByItself('failed', true, false)).toBe(false);
		expect(startsByItself('unsupported', true, false)).toBe(false);
		expect(startsByItself('attaching', true, false)).toBe(false);
	});
});
