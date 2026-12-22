import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ViewReport } from './views.ts';

// A card of a feed page reports one view, when the viewer leaves it, with the dwell and watch
// time of that stay (DESIGN 4.8.2). A stay is the time at least half the card, or half the
// screen, shows while the page is visible.

const RID = 'ab'.repeat(16);
let reports: ViewReport[];
let flushed: boolean[];
let seen: typeof import('./seen.ts');
let doc: EventTarget & { visibilityState: string };
let observers: FakeObserver[];

vi.mock('./views.ts', () => ({
	reportView: (v: ViewReport) => reports.push(v),
	flushViews: (keepalive = false) => flushed.push(keepalive)
}));

class FakeObserver {
	targets = new Set<Element>();
	constructor(readonly callback: (entries: IntersectionObserverEntry[]) => void) {
		observers.push(this);
	}
	observe(el: Element) {
		this.targets.add(el);
	}
	unobserve(el: Element) {
		this.targets.delete(el);
	}
	disconnect() {
		this.targets.clear();
	}
}

// The card: an event target standing in for the article, which is also the video whose
// timeupdate events reach the article's capture listener.
function card(): HTMLElement & { currentTime: number; duration: number } {
	return Object.assign(new EventTarget(), { currentTime: 0, duration: 10 }) as never;
}

// Tells the observer how much of `el` shows: `ratio` of the card, `share` of a 800 px screen.
function show(el: Element, ratio: number, share = ratio / 2) {
	const o = observers[0];
	o.callback([
		{
			target: el,
			isIntersecting: ratio > 0,
			intersectionRatio: ratio,
			intersectionRect: { height: share * 800 },
			rootBounds: { height: 800 }
		} as unknown as IntersectionObserverEntry
	]);
}

function play(el: ReturnType<typeof card>, to: number) {
	el.currentTime = to;
	el.dispatchEvent(new Event('timeupdate'));
}

beforeEach(async () => {
	vi.useFakeTimers();
	reports = [];
	flushed = [];
	observers = [];
	doc = Object.assign(new EventTarget(), { visibilityState: 'visible' });
	vi.stubGlobal('document', doc);
	vi.stubGlobal('IntersectionObserver', FakeObserver);
	vi.resetModules();
	seen = await import('./seen.ts');
});

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const photo = { postId: '7', requestId: RID, position: 3, video: false, durationMs: null };

describe('watchSeen', () => {
	it('reports a photo once, when the viewer leaves it, with the dwell of that stay', async () => {
		const el = card();
		seen.watchSeen(el, photo);
		show(el, 0.3);
		await vi.advanceTimersByTimeAsync(1_000);
		show(el, 0.6);
		await vi.advanceTimersByTimeAsync(2_500);
		expect(reports).toEqual([]);
		show(el, 0.2);
		expect(reports).toEqual([
			{
				request_id: RID,
				post_id: '7',
				position: 3,
				dwell_ms: 2_500,
				watch_ms: null,
				video_duration_ms: null,
				completed: false
			}
		]);
		show(el, 1);
		await vi.advanceTimersByTimeAsync(1_000);
		show(el, 0);
		expect(reports).toHaveLength(1);
	});

	it('counts a card taller than the screen as seen once it fills half the screen', async () => {
		const el = card();
		seen.watchSeen(el, photo);
		show(el, 0.3, 0.6);
		await vi.advanceTimersByTimeAsync(1_000);
		show(el, 0.1, 0.2);
		expect(reports.map((r) => r.dwell_ms)).toEqual([1_000]);
	});

	it('reports the stay when the card goes away while on screen', async () => {
		const el = card();
		const stop = seen.watchSeen(el, photo);
		show(el, 1);
		await vi.advanceTimersByTimeAsync(700);
		stop();
		expect(reports.map((r) => r.dwell_ms)).toEqual([700]);
		expect(observers[0].targets.size).toBe(0);
	});

	it('ends every stay and sends the reports at once when the page is hidden', async () => {
		const a = card();
		const b = card();
		seen.watchSeen(a, photo);
		seen.watchSeen(b, { ...photo, postId: '8' });
		show(a, 1);
		show(b, 0.8);
		await vi.advanceTimersByTimeAsync(400);
		doc.visibilityState = 'hidden';
		doc.dispatchEvent(new Event('visibilitychange'));
		expect(reports.map((r) => [r.post_id, r.dwell_ms])).toEqual([
			['7', 400],
			['8', 400]
		]);
		expect(flushed).toEqual([true]);
	});

	it('reports nothing for a card never half on screen', async () => {
		const el = card();
		const stop = seen.watchSeen(el, photo);
		show(el, 0.4);
		await vi.advanceTimersByTimeAsync(5_000);
		stop();
		expect(reports).toEqual([]);
	});

	it('adds up the time a video played during the stay, a loop included', async () => {
		const el = card();
		seen.watchSeen(el, { ...photo, video: true, durationMs: 10_000 });
		show(el, 1);
		play(el, 0);
		play(el, 1);
		play(el, 2);
		play(el, 3);
		// A seek forward is not watching.
		play(el, 9);
		play(el, 9.75);
		// The loop starts again.
		play(el, 0.25);
		play(el, 1.25);
		show(el, 0);
		expect(reports[0]).toMatchObject({
			watch_ms: 4_750,
			video_duration_ms: 10_000,
			completed: true
		});
	});

	it('marks a video complete only when it reached its end', async () => {
		const el = card();
		seen.watchSeen(el, { ...photo, video: true, durationMs: null });
		show(el, 1);
		play(el, 0);
		play(el, 1);
		show(el, 0);
		expect(reports[0]).toMatchObject({
			watch_ms: 1_000,
			video_duration_ms: 10_000,
			completed: false
		});
	});

	it('tells the card whether any of it shows, for the live counts', () => {
		const el = card();
		const visible: boolean[] = [];
		seen.watchSeen(el, photo, (v) => visible.push(v));
		show(el, 0.1);
		expect(visible).toEqual([true]);
		show(el, 0.7);
		show(el, 0);
		expect(visible).toEqual([true, false]);
	});
});
