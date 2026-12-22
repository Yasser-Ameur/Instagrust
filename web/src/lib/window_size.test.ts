import { describe, expect, it } from 'vitest';
import {
	isShort,
	screenLandscape,
	screenSide,
	watchWindowSize,
	type SizeEnv
} from '#lib/window_size.ts';

// The short screen layout of the forms (two columns, a submit one scroll away) follows a believed
// window height, never the current one, because a keyboard that shrinks the layout makes the current
// height lie: a media query on it put sign in in two columns at 960 x 600 as the keyboard opened.
// A height that grows is believed at once. A height that shrinks is believed only once no field has
// focus, none lost it in the last 2 s, and the size has been still for 100 ms. A rotation is a turn
// of the screen itself; with a field focused it takes the height remembered for the new orientation,
// or the screen's height as an estimate no keyboard can change.

const SETTLE = 100;
// How long after focus leaves the fields a smaller height may still be a keyboard closing.
const AFTER_BLUR = 2000;

// A window of `width` x `height` on a screen of `screenWidth` x `screenHeight`, all in CSS px.
function fakeEnv(width: number, height: number, screenWidth = width, screenHeight = height) {
	const listeners = {
		resize: new Set<(fromField: boolean) => void>(),
		focusout: new Set<(fromField: boolean) => void>(),
		orientationchange: new Set<(fromField: boolean) => void>()
	};
	let timers: { at: number; fn: () => void }[] = [];
	const state = { w: width, h: height, sw: screenWidth, sh: screenHeight, editing: false, now: 0 };
	const applied: [boolean, number][] = [];
	const size: SizeEnv = {
		width: () => state.w,
		height: () => state.h,
		landscape: () => state.sw > state.sh,
		screenHeight: () => state.sh,
		editing: () => state.editing,
		now: () => state.now,
		apply: (short, h) => void applied.push([short, h]),
		on: (type, fn) => {
			listeners[type].add(fn);
			return () => void listeners[type].delete(fn);
		},
		later: (fn, ms) => {
			const t = { at: state.now + ms, fn };
			timers.push(t);
			return () => void (timers = timers.filter((x) => x !== t));
		}
	};
	const fire = () => {
		for (const fn of [...listeners.resize]) fn(false);
	};
	return {
		size,
		applied,
		set editing(value: boolean) {
			state.editing = value;
		},
		// The window or the keyboard changes the window's size; the screen stays as it is.
		resize(w: number, h: number) {
			state.w = w;
			state.h = h;
			fire();
		},
		// The screen follows the window, as under an emulated viewport: a keyboard then turns a square
		// screen to landscape, and the screen's height is the window's.
		resizeScreen(w: number, h: number) {
			[state.sw, state.sh] = [w, h];
			state.w = w;
			state.h = h;
			fire();
		},
		// The screen turns, and the window with it, to `w` x `h`.
		rotate(w: number, h: number) {
			[state.sw, state.sh] = [state.sh, state.sw];
			state.w = w;
			state.h = h;
			fire();
		},
		// The screen turns and `orientationchange` fires before the window has its new size.
		orientationChange() {
			[state.sw, state.sh] = [state.sh, state.sw];
			for (const fn of [...listeners.orientationchange]) fn(false);
		},
		// The window takes a new size with no resize event, as older Safari may after a turn.
		resizeQuietly(w: number, h: number) {
			state.w = w;
			state.h = h;
		},
		// Focus leaves a field, or with `fromField` false something else, such as the page itself.
		focusOut(fromField = true) {
			state.editing = false;
			for (const fn of [...listeners.focusout]) fn(fromField);
		},
		wait(ms: number) {
			const end = state.now + ms;
			for (;;) {
				const next = timers.filter((t) => t.at <= end).sort((a, b) => a.at - b.at)[0];
				if (!next) break;
				timers = timers.filter((t) => t !== next);
				state.now = next.at;
				next.fn();
			}
			state.now = end;
		},
		last: () => applied.at(-1),
		listening: () =>
			listeners.resize.size + listeners.focusout.size + listeners.orientationchange.size,
		pending: () => timers.length
	};
}

describe('the short screen layout', () => {
	it('is a window at most 500 px tall and at least 568 px wide, a short desktop window too', () => {
		expect(isShort(568, 320)).toBe(true);
		expect(isShort(844, 390)).toBe(true);
		expect(isShort(1280, 450)).toBe(true);
		expect(isShort(960, 500)).toBe(true);
		expect(isShort(567, 320)).toBe(false);
		expect(isShort(960, 501)).toBe(false);
		expect(isShort(390, 844)).toBe(false);
		expect(isShort(1024, 768)).toBe(false);
	});

	it('is measured at start, with the window height for the page', () => {
		const env = fakeEnv(844, 390);
		watchWindowSize(env.size, SETTLE);
		expect(env.applied).toEqual([[true, 390]]);
	});

	it('takes the screen height at start when a field already has focus', () => {
		const env = fakeEnv(960, 270, 960, 600);
		env.editing = true;
		watchWindowSize(env.size, SETTLE);
		expect(env.applied).toEqual([[false, 600]]);
	});

	it('stays as it is while a keyboard opens and closes over a focused field, at any size', () => {
		for (const [w, h] of [
			[960, 600],
			[841, 673],
			[673, 841],
			[700, 700],
			[700, 501],
			[768, 1024],
			[360, 740]
		]) {
			const env = fakeEnv(w, h);
			watchWindowSize(env.size, SETTLE);
			env.editing = true;
			for (const share of [0.4, 0.55]) {
				env.resize(w, h - Math.round(h * share));
				env.wait(AFTER_BLUR);
				env.resize(w, h);
				env.wait(AFTER_BLUR);
			}
			expect(env.applied, `${w}x${h}`).toEqual([[isShort(w, h), h]]);
		}
	});

	it('takes a small change of width with the keyboard for no rotation', () => {
		for (const [w, h, dw] of [
			[960, 600, -2],
			[960, 600, -15],
			[841, 673, -4],
			[800, 800, -2]
		]) {
			const env = fakeEnv(w, h);
			watchWindowSize(env.size, SETTLE);
			env.editing = true;
			env.resize(w + dw, h - Math.round(h * 0.55));
			env.wait(AFTER_BLUR);
			expect(env.applied, `${w}x${h}${dw}`).toEqual([[false, h]]);
		}
	});

	it('believes a height that grows at once, with a field focused or not', () => {
		for (const editing of [false, true]) {
			const env = fakeEnv(700, 480);
			watchWindowSize(env.size, SETTLE);
			env.editing = editing;
			env.resize(700, 600);
			expect(env.applied, `editing ${editing}`).toEqual([
				[true, 480],
				[false, 600]
			]);
		}
	});

	it('leaves the short layout when a keyboard open at load closes over a focused field', () => {
		const env = fakeEnv(960, 270, 960, 600);
		watchWindowSize(env.size, SETTLE);
		env.editing = true;
		env.resize(960, 600);
		expect(env.last()).toEqual([false, 600]);
	});

	it('believes a smaller height without focus once the resizes have settled', () => {
		const env = fakeEnv(1280, 800);
		watchWindowSize(env.size, SETTLE);
		env.resize(1280, 600);
		env.resize(1280, 450);
		env.wait(SETTLE - 1);
		expect(env.applied).toHaveLength(1);
		env.wait(1);
		expect(env.applied).toEqual([
			[false, 800],
			[true, 450]
		]);
	});

	it('believes a smaller height reached with a field focused 2 s after focus leaves', () => {
		const env = fakeEnv(1280, 520);
		watchWindowSize(env.size, SETTLE);
		env.editing = true;
		env.resize(1280, 480);
		env.wait(AFTER_BLUR * 2);
		expect(env.applied).toHaveLength(1);
		env.focusOut();
		env.wait(AFTER_BLUR - 1);
		expect(env.applied).toHaveLength(1);
		env.wait(1);
		expect(env.last()).toEqual([true, 480]);
	});

	it('does not believe a keyboard that closes up to 2 s after focus leaves', () => {
		for (const delay of [300, 800, 1500, AFTER_BLUR - SETTLE]) {
			const env = fakeEnv(960, 600);
			watchWindowSize(env.size, SETTLE);
			env.editing = true;
			env.resize(960, 270);
			env.focusOut();
			env.wait(delay);
			env.resize(960, 600);
			env.wait(AFTER_BLUR * 2);
			expect(env.applied, `${delay} ms`).toEqual([[false, 600]]);
		}
	});

	it('waits 2 s from the last loss of focus before believing a smaller height', () => {
		const env = fakeEnv(1280, 800);
		watchWindowSize(env.size, SETTLE);
		env.focusOut();
		env.wait(500);
		env.resize(1280, 450);
		env.wait(AFTER_BLUR - 500 - 1);
		expect(env.applied).toHaveLength(1);
		env.wait(1);
		expect(env.last()).toEqual([true, 450]);
	});

	it('does not wait on focus leaving something other than a field, such as the page at load', () => {
		const env = fakeEnv(1280, 520);
		watchWindowSize(env.size, SETTLE);
		env.focusOut(false);
		env.resize(1280, 480);
		env.wait(SETTLE);
		expect(env.last()).toEqual([true, 480]);
	});

	it('does not believe a smaller height after focus moves from one field to another', () => {
		const env = fakeEnv(960, 600);
		watchWindowSize(env.size, SETTLE);
		env.editing = true;
		env.resize(960, 270);
		env.focusOut();
		env.editing = true;
		env.wait(AFTER_BLUR * 2);
		expect(env.applied).toHaveLength(1);
	});

	it('takes the screen height on a rotation with the keyboard open', () => {
		for (const [w, h, short] of [
			[600, 960, false],
			[673, 841, false],
			[390, 844, true]
		] as const) {
			const env = fakeEnv(w, h);
			watchWindowSize(env.size, SETTLE);
			env.editing = true;
			env.resize(w, h - Math.round(h * 0.4));
			env.rotate(h, w - Math.round(w * 0.55));
			expect(env.last(), `${w}x${h} turned`).toEqual([short, w]);
			env.resize(h, w);
			env.wait(AFTER_BLUR);
			expect(env.last(), `${w}x${h} keyboard closed`).toEqual([short, w]);
			env.focusOut();
			env.wait(AFTER_BLUR * 2);
			expect(env.last(), `${w}x${h} after blur`).toEqual([short, w]);
		}
	});

	it('takes the width before a turn when the screen moves with the window, as in emulation', () => {
		for (const [w, h, short] of [
			[600, 960, false],
			[673, 841, false],
			[390, 844, true]
		] as const) {
			const env = fakeEnv(w, h);
			watchWindowSize(env.size, SETTLE);
			env.editing = true;
			env.resizeScreen(w, h - Math.round(h * 0.4));
			env.resizeScreen(h, w - Math.round(w * 0.55));
			expect(env.last(), `${w}x${h} turned`).toEqual([short, w]);
			env.resizeScreen(h, w);
			env.wait(AFTER_BLUR);
			expect(env.last(), `${w}x${h} keyboard closed`).toEqual([short, w]);
		}
		for (const [w, h] of [
			[800, 800],
			[700, 700],
			[960, 600]
		]) {
			const env = fakeEnv(w, h);
			watchWindowSize(env.size, SETTLE);
			env.editing = true;
			env.resizeScreen(w - 2, h - Math.round(h * 0.55));
			env.wait(AFTER_BLUR);
			env.resizeScreen(w, h);
			env.wait(AFTER_BLUR);
			expect(env.applied, `${w}x${h}`).toEqual([[false, h]]);
		}
	});

	it('takes the height remembered for the orientation when it is the larger estimate', () => {
		const env = fakeEnv(960, 500, 960, 500);
		watchWindowSize(env.size, SETTLE);
		env.resizeScreen(400, 900);
		env.wait(SETTLE);
		expect(env.last()).toEqual([false, 900]);
		env.editing = true;
		env.resizeScreen(400, 540);
		env.resizeScreen(960, 200);
		expect(env.last()).toEqual([true, 500]);
	});

	it('takes no remembered height smaller than the screen based estimate (D2)', () => {
		const env = fakeEnv(600, 960);
		watchWindowSize(env.size, SETTLE);
		env.rotate(960, 600);
		env.wait(SETTLE);
		env.resize(960, 450);
		env.wait(SETTLE);
		expect(env.last()).toEqual([true, 450]);
		env.rotate(600, 960);
		env.wait(SETTLE);
		env.editing = true;
		env.resize(600, 576);
		env.rotate(960, 270);
		expect(env.last()).toEqual([false, 600]);
	});

	it('takes the screen height when it is above the width before the turn', () => {
		const env = fakeEnv(500, 960, 600, 960);
		watchWindowSize(env.size, SETTLE);
		env.editing = true;
		env.resize(500, 576);
		env.rotate(960, 270);
		expect(env.last()).toEqual([false, 600]);
	});

	it('takes the current height when it is above the estimate on a turn', () => {
		const env = fakeEnv(390, 844);
		watchWindowSize(env.size, SETTLE);
		env.editing = true;
		env.rotate(844, 600);
		expect(env.applied).toEqual([
			[false, 844],
			[false, 600]
		]);
	});

	it('takes a turn of the screen for a turn even when the width stays', () => {
		const env = fakeEnv(600, 960);
		watchWindowSize(env.size, SETTLE);
		env.editing = true;
		env.resizeScreen(600, 576);
		expect(env.last()).toEqual([false, 600]);
	});

	it('does not believe a keyboard still open at a turn within 2 s of blur (D1)', () => {
		for (const closeAfter of [800, 1500]) {
			const env = fakeEnv(600, 960);
			watchWindowSize(env.size, SETTLE);
			env.editing = true;
			env.resize(600, 576);
			env.focusOut();
			env.wait(SETTLE);
			env.rotate(960, 270);
			env.wait(closeAfter);
			env.resize(960, 600);
			env.wait(AFTER_BLUR * 2);
			expect(env.applied, `${closeAfter} ms`).toEqual([
				[false, 960],
				[false, 600]
			]);
		}
	});

	it('waits for the turn to settle before measuring it with no field focused', () => {
		const env = fakeEnv(390, 844);
		watchWindowSize(env.size, SETTLE);
		env.rotate(844, 390);
		env.wait(SETTLE - 1);
		expect(env.applied).toHaveLength(1);
		env.wait(1);
		expect(env.last()).toEqual([true, 390]);
	});

	it('takes an orientationchange with no resize for a turn, as older Safari sends', () => {
		const env = fakeEnv(390, 788, 390, 844);
		watchWindowSize(env.size, SETTLE);
		env.editing = true;
		env.resize(390, 452);
		env.orientationChange();
		env.resizeQuietly(844, 150);
		env.wait(SETTLE);
		expect(env.last()).toEqual([true, 390]);
	});

	it('does not take the old window height when orientationchange comes before the resize', () => {
		const env = fakeEnv(390, 844);
		watchWindowSize(env.size, SETTLE);
		env.editing = true;
		env.resize(390, 506);
		env.orientationChange();
		env.resize(844, 175);
		env.wait(AFTER_BLUR);
		expect(env.applied).toEqual([
			[false, 844],
			[true, 390]
		]);
	});

	it('does not believe a keyboard opened during the wait after a turn without focus (R1)', () => {
		for (const gap of [20, 60]) {
			for (const following of [false, true]) {
				const env = fakeEnv(600, 960);
				watchWindowSize(env.size, SETTLE);
				if (following) env.resizeScreen(960, 600);
				else env.rotate(960, 600);
				env.wait(gap);
				env.editing = true;
				if (following) env.resizeScreen(960, 270);
				else env.resize(960, 270);
				env.wait(AFTER_BLUR);
				expect(env.applied, `${gap} ms, screen follows ${following}`).toEqual([
					[false, 960],
					[false, 600]
				]);
			}
		}
	});

	it('does not believe a keyboard still open at the end of the wait after a turn when focus left within 2 s', () => {
		const env = fakeEnv(600, 960);
		watchWindowSize(env.size, SETTLE);
		env.rotate(960, 600);
		env.wait(20);
		env.editing = true;
		env.resize(960, 270);
		env.wait(20);
		env.focusOut();
		env.wait(800);
		env.resize(960, 600);
		env.wait(AFTER_BLUR * 2);
		expect(env.applied).toEqual([
			[false, 960],
			[false, 600]
		]);
	});

	it('believes a smaller height 2 s after focus left during the wait after a turn', () => {
		const env = fakeEnv(600, 960);
		watchWindowSize(env.size, SETTLE);
		env.rotate(960, 450);
		env.wait(20);
		env.editing = true;
		env.wait(20);
		env.focusOut();
		env.wait(AFTER_BLUR - 1);
		expect(env.last()).toEqual([false, 600]);
		env.wait(1);
		expect(env.last()).toEqual([true, 450]);
	});

	it('leaves out the window height when orientationchange is read before the window resizes (R2)', () => {
		for (const delay of [150, 300]) {
			const env = fakeEnv(390, 788, 390, 844);
			watchWindowSize(env.size, SETTLE);
			env.editing = true;
			env.orientationChange();
			env.wait(delay);
			env.resize(844, 330);
			expect(env.last(), `${delay} ms`).toEqual([true, 390]);
		}
	});

	it('does not remember the estimate of a turn measured with a field focused', () => {
		const env = fakeEnv(600, 960);
		watchWindowSize(env.size, SETTLE);
		env.resizeScreen(960, 600);
		env.wait(20);
		env.editing = true;
		env.resizeScreen(960, 270);
		env.wait(SETTLE);
		expect(env.last()).toEqual([false, 600]);
		env.resizeScreen(500, 900);
		env.resizeScreen(900, 300);
		expect(env.last()).toEqual([true, 500]);
	});

	it('reads two orientationchange events in a row once', () => {
		const env = fakeEnv(390, 844);
		const stop = watchWindowSize(env.size, SETTLE);
		env.orientationChange();
		env.orientationChange();
		expect(env.pending()).toBe(1);
		stop();
		expect(env.pending()).toBe(0);
	});

	it('reads the orientation from the screen, else from window.orientation, else its shape', () => {
		expect(screenLandscape).toBeTypeOf('function');
		const portrait = { width: 390, height: 844 };
		expect(screenLandscape({ ...portrait, orientation: { type: 'landscape-primary' } }, 0)).toBe(
			true
		);
		expect(screenLandscape({ ...portrait, orientation: { type: 'portrait-primary' } }, 90)).toBe(
			false
		);
		expect(screenLandscape(portrait, 90)).toBe(true);
		expect(screenLandscape(portrait, -90)).toBe(true);
		expect(screenLandscape(portrait, 0)).toBe(false);
		expect(screenLandscape(portrait, 180)).toBe(false);
		expect(screenLandscape(portrait, undefined)).toBe(false);
		expect(screenLandscape({ width: 844, height: 390 }, undefined)).toBe(true);
	});

	it("takes the screen's short side in landscape and its long side in portrait", () => {
		expect(screenSide).toBeTypeOf('function');
		expect(screenSide({ width: 390, height: 844 }, true)).toBe(390);
		expect(screenSide({ width: 844, height: 390 }, true)).toBe(390);
		expect(screenSide({ width: 390, height: 844 }, false)).toBe(844);
		expect(screenSide({ width: 844, height: 390 }, false)).toBe(844);
	});

	it('measures a rotation without focus once the resizes have settled', () => {
		const env = fakeEnv(390, 844);
		watchWindowSize(env.size, SETTLE);
		env.rotate(844, 390);
		env.wait(SETTLE);
		expect(env.last()).toEqual([true, 390]);
	});

	it('stops listening when asked', () => {
		const env = fakeEnv(844, 390);
		const stop = watchWindowSize(env.size, SETTLE);
		env.resize(844, 300);
		env.orientationChange();
		expect(env.pending()).toBe(2);
		stop();
		expect(env.listening()).toBe(0);
		expect(env.pending()).toBe(0);
		env.wait(SETTLE);
		expect(env.applied).toHaveLength(1);
	});
});
