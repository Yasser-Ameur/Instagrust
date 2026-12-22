// Pull to refresh: only a long, mostly vertical drag that starts at the top of the page asks.
import { describe, expect, it, vi } from 'vitest';
import { PULL_DISTANCE, watchPull } from './pull_refresh.ts';

function rig(atTop = () => true) {
	const target = new EventTarget();
	const onPull = vi.fn();
	const stop = watchPull(onPull, target, atTop);
	const touch = (type: string, x: number, y: number, n = 1) => {
		const e = new Event(type);
		Object.assign(e, {
			touches: n === 0 ? [] : Array.from({ length: n }, () => ({ clientX: x, clientY: y }))
		});
		target.dispatchEvent(e);
	};
	return { onPull, stop, touch };
}

describe('pull to refresh', () => {
	it('asks once the finger lifts after a long drag down from the top', () => {
		const { onPull, touch } = rig();
		touch('touchstart', 100, 100);
		touch('touchmove', 102, 100 + PULL_DISTANCE);
		expect(onPull).not.toHaveBeenCalled();
		touch('touchend', 0, 0, 0);
		expect(onPull).toHaveBeenCalledTimes(1);
	});

	it('ignores a short drag, a sideways drag and a drag that starts below the top', () => {
		const short = rig();
		short.touch('touchstart', 100, 100);
		short.touch('touchmove', 100, 100 + PULL_DISTANCE - 1);
		short.touch('touchend', 0, 0, 0);
		const sideways = rig();
		sideways.touch('touchstart', 100, 100);
		sideways.touch('touchmove', 300, 100 + PULL_DISTANCE);
		sideways.touch('touchend', 0, 0, 0);
		const low = rig(() => false);
		low.touch('touchstart', 100, 100);
		low.touch('touchmove', 100, 400);
		low.touch('touchend', 0, 0, 0);
		for (const r of [short, sideways, low]) expect(r.onPull).not.toHaveBeenCalled();
	});

	it('ignores a pinch and stops listening when stopped', () => {
		const pinch = rig();
		pinch.touch('touchstart', 100, 100, 2);
		pinch.touch('touchmove', 100, 400, 2);
		pinch.touch('touchend', 0, 0, 0);
		expect(pinch.onPull).not.toHaveBeenCalled();
		const stopped = rig();
		stopped.stop();
		stopped.touch('touchstart', 100, 100);
		stopped.touch('touchmove', 100, 400);
		stopped.touch('touchend', 0, 0, 0);
		expect(stopped.onPull).not.toHaveBeenCalled();
	});
});
