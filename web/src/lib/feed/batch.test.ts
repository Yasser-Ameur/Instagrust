import { describe, expect, it } from 'vitest';
import { MOUNT_STEP, MountBatcher, renderLimit, windowStart } from './batch.ts';

const ids = (from: number, to: number) =>
	Array.from({ length: to - from }, (_, i) => String(from + i));

// A frame scheduler the test turns by hand.
function frames() {
	const queue: (() => void)[] = [];
	return {
		schedule: (fn: () => void) => queue.push(fn),
		cancel: () => queue.splice(0),
		run(): boolean {
			const fn = queue.shift();
			fn?.();
			return fn !== undefined;
		},
		pending: () => queue.length
	};
}

describe('mount batching: how much renders at once', () => {
	it('starts a first page with one step', () => {
		expect(renderLimit([], ids(0, 40))).toBe(MOUNT_STEP);
	});

	it('keeps every entry already shown when a page is appended, and holds the new ones back', () => {
		expect(renderLimit(ids(0, 40), ids(0, 80))).toBe(40);
	});

	it('shows entries prepended above the shown ones at once, so the anchor can be kept', () => {
		expect(renderLimit(ids(24, 64), ids(0, 64))).toBe(64);
	});

	it('follows the last shown entry when entries above it were dropped', () => {
		// 24 dropped above, 24 appended: the 40 shown end at index 16 + 24 = 40 of the new list.
		expect(renderLimit(ids(0, 64), ids(24, 88))).toBe(40);
	});

	it('starts over with one step when the list was replaced', () => {
		expect(renderLimit(ids(0, 40), ids(100, 140))).toBe(MOUNT_STEP);
	});

	it('never asks for more than the list holds', () => {
		expect(renderLimit([], ids(0, MOUNT_STEP - 1))).toBe(MOUNT_STEP - 1);
		expect(renderLimit([], [])).toBe(0);
	});
});

describe('mount batching: one step per frame', () => {
	it('mounts an arriving page a step per frame until all of it is shown', () => {
		const f = frames();
		const seen: number[] = [];
		const b = new MountBatcher((n) => seen.push(n), f.schedule, f.cancel);
		b.update(ids(0, 20));
		expect(b.limit).toBe(MOUNT_STEP);
		expect(b.done).toBe(false);
		while (f.run());
		expect(b.limit).toBe(20);
		expect(b.done).toBe(true);
		// Two cards a frame: four made tasks of up to 280 ms on a 4x throttled CPU of a busy machine.
		expect(seen).toEqual([2, 4, 6, 8, 10, 12, 14, 16, 18, 20]);
		expect(f.pending()).toBe(0);
	});

	it('calls back once more when the last step lands, so loading can go on', () => {
		const f = frames();
		let finished = 0;
		const b = new MountBatcher(
			() => {},
			f.schedule,
			f.cancel,
			() => finished++
		);
		b.update(ids(0, 8));
		while (f.run());
		expect(finished).toBe(1);
		b.update(ids(0, 8));
		expect(finished).toBe(2);
	});

	it('keeps what is shown when the next page arrives mid batch', () => {
		const f = frames();
		const b = new MountBatcher(() => {}, f.schedule, f.cancel);
		b.update(ids(0, 40));
		f.run();
		expect(b.limit).toBe(2 * MOUNT_STEP);
		b.update(ids(0, 80));
		expect(b.limit).toBe(2 * MOUNT_STEP);
		while (f.run());
		expect(b.limit).toBe(80);
	});

	it('shows a list kept from an earlier visit whole and at once, so the way back finds its place', () => {
		const f = frames();
		const seen: number[] = [];
		const b = new MountBatcher((n) => seen.push(n), f.schedule, f.cancel);
		expect('seed' in b).toBe(true);
		expect(b.seed(ids(0, 100))).toBe(100);
		expect(b.limit).toBe(100);
		expect(b.done).toBe(true);
		expect(f.pending()).toBe(0);
		// The page sets its own count from the answer: no step is announced for it.
		expect(seen).toEqual([]);
		// A page arriving later still mounts a step per frame below what is shown.
		b.update(ids(0, 120));
		expect(b.limit).toBe(100);
		while (f.run());
		expect(b.limit).toBe(120);
	});

	it('starts the way back a few entries above the anchor, on a row of the grid', () => {
		expect(windowStart(50, 4)).toBe(46);
		expect(windowStart(2, 4)).toBe(0);
		// Three columns: the window starts a row, so no tile changes column when the rest fills in.
		expect(windowStart(150, 12, 3)).toBe(138);
		expect(windowStart(152, 12, 3)).toBe(138);
		expect(windowStart(5, 12, 3)).toBe(0);
	});

	it('stops its frames when disposed', () => {
		const f = frames();
		const b = new MountBatcher(() => {}, f.schedule, f.cancel);
		b.update(ids(0, 40));
		b.dispose();
		expect(f.pending()).toBe(0);
	});
});
