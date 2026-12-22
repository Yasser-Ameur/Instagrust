import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Counts } from './counters.ts';

// The page's one counter stream (DESIGN 4.5.2 allows a session 3): every card on screen asks for
// its post, and one stream carries the posts asked for, opened again only when a post it lacks is
// asked for, and closed while the page is hidden.

type Opened = { ids: string[]; send: (c: Counts) => void; stopped: boolean };
let opened: Opened[];
let watch: typeof import('./watch.ts');
let doc: EventTarget & { visibilityState: string };

vi.mock('./counters.ts', () => ({
	watchCounts: (ids: string[], onCounts: (c: Counts) => void) => {
		const o: Opened = { ids, send: onCounts, stopped: false };
		opened.push(o);
		return () => void (o.stopped = true);
	}
}));

const tick = (ms = 0) => vi.advanceTimersByTimeAsync(ms);
const live = () => opened.filter((o) => !o.stopped);

beforeEach(async () => {
	vi.useFakeTimers();
	opened = [];
	doc = Object.assign(new EventTarget(), { visibilityState: 'visible' });
	vi.stubGlobal('document', doc);
	vi.resetModules();
	watch = await import('./watch.ts');
});

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

describe('followCounts', () => {
	it('opens one stream for the posts asked for together, once they settle', async () => {
		watch.followCounts('1', () => {});
		watch.followCounts('2', () => {});
		await tick(1_000);
		watch.followCounts('3', () => {});
		await tick(1_499);
		expect(opened).toHaveLength(0);
		await tick(1);
		expect(opened.map((o) => o.ids)).toEqual([['1', '2', '3']]);
	});

	it('hands each counts event to the cards of its post only', async () => {
		const one: Counts[] = [];
		const two: Counts[] = [];
		watch.followCounts('1', (c) => one.push(c));
		watch.followCounts('2', (c) => two.push(c));
		watch.followCounts('2', (c) => two.push(c));
		await tick(1_500);
		opened[0].send({ post_id: '2', likes: 4, comments: 0 });
		expect(one).toEqual([]);
		expect(two).toHaveLength(2);
	});

	it('keeps the stream when a post leaves and closes it when the last one leaves', async () => {
		const stop1 = watch.followCounts('1', () => {});
		const stop2 = watch.followCounts('2', () => {});
		await tick(1_500);
		stop1();
		await tick(5_000);
		expect(opened).toHaveLength(1);
		expect(live()).toHaveLength(1);
		stop2();
		await tick(1_500);
		expect(live()).toHaveLength(0);
	});

	it('opens a new stream with the current posts when a post the stream lacks is asked for', async () => {
		const stop1 = watch.followCounts('1', () => {});
		watch.followCounts('2', () => {});
		await tick(1_500);
		stop1();
		watch.followCounts('3', () => {});
		await tick(1_500);
		expect(opened.map((o) => o.ids)).toEqual([
			['1', '2'],
			['2', '3']
		]);
		expect(opened[0].stopped).toBe(true);
		expect(live()).toHaveLength(1);
	});

	it('asks for the 50 posts asked for last', async () => {
		for (let i = 1; i <= 60; i++) watch.followCounts(String(i), () => {});
		await tick(1_500);
		expect(opened[0].ids).toEqual(Array.from({ length: 50 }, (_, i) => String(i + 11)));
	});

	it('closes the stream while the page is hidden and opens it again when shown', async () => {
		watch.followCounts('1', () => {});
		await tick(1_500);
		doc.visibilityState = 'hidden';
		doc.dispatchEvent(new Event('visibilitychange'));
		expect(live()).toHaveLength(0);
		await tick(60_000);
		expect(opened).toHaveLength(1);
		doc.visibilityState = 'visible';
		doc.dispatchEvent(new Event('visibilitychange'));
		expect(live().map((o) => o.ids)).toEqual([['1']]);
	});
});
