// How old a post or a notification is, in the feed, on the post page and in notifications.
import { describe, expect, it, vi } from 'vitest';
import { TICK_MS, postTime, tickWhileVisible } from './post_time.svelte.ts';

const now = new Date(2026, 11, 11, 15, 30, 0).getTime();
const ago = (ms: number) => new Date(now - ms).toISOString();
const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

describe('postTime', () => {
	it.each([
		[0, 'now'],
		[59_999, 'now'],
		[MIN, '1 min'],
		[59 * MIN + 59_999, '59 min'],
		[HOUR, '1 h'],
		[23 * HOUR + 59 * MIN, '23 h'],
		[DAY, '1 d'],
		[6 * DAY + 23 * HOUR, '6 d']
	])('says %i ms ago as "%s"', (ms, text) => {
		expect(postTime(ago(ms), now)?.text).toBe(text);
	});

	it('says a time ahead of the clock as now', () => {
		expect(postTime(ago(-5 * MIN), now)?.text).toBe('now');
	});

	it('gives the short date from 7 days, with the year only for another year', () => {
		const week = postTime(ago(7 * DAY), now);
		expect(week?.text).toBe(
			new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' }).format(
				new Date(now - 7 * DAY)
			)
		);
		expect(week?.text).not.toMatch(/2026/);
		const lastYear = new Date(2025, 10, 3, 9, 0).toISOString();
		expect(postTime(lastYear, now)?.text).toBe(
			new Intl.DateTimeFormat(undefined, {
				month: 'short',
				day: 'numeric',
				year: 'numeric'
			}).format(new Date(2025, 10, 3, 9, 0))
		);
		expect(postTime(lastYear, now)?.text).toMatch(/2025/);
	});

	it('carries the machine time and the full local date and time', () => {
		const at = ago(5 * MIN);
		const shown = postTime(at, now);
		expect(shown?.datetime).toBe(at);
		expect(shown?.title).toBe(
			new Intl.DateTimeFormat(undefined, { dateStyle: 'full', timeStyle: 'short' }).format(
				new Date(at)
			)
		);
	});

	it('shows nothing for a time that does not parse', () => {
		expect(postTime('not a time', now)).toBeNull();
	});

	it('builds its formatters once for any number of times', () => {
		postTime(ago(8 * DAY), now);
		const made = vi.spyOn(Intl, 'DateTimeFormat');
		try {
			for (let i = 0; i < 20; i++) postTime(ago(8 * DAY + i * HOUR), now);
			expect(made).not.toHaveBeenCalled();
		} finally {
			made.mockRestore();
		}
	});
});

// The clock the shown times read: it ticks at least once a minute while the page is visible.
function fakes() {
	const s = {
		visible: true,
		ticks: 0,
		every: [] as { fn: () => void; ms: number; live: boolean }[]
	};
	const handlers: (() => void)[] = [];
	const stop = tickWhileVisible(
		{
			visible: () => s.visible,
			every: (fn, ms) => {
				const t = { fn, ms, live: true };
				s.every.push(t);
				return () => (t.live = false);
			},
			onVisibility: (fn) => {
				handlers.push(fn);
				return () => handlers.splice(handlers.indexOf(fn), 1);
			}
		},
		() => s.ticks++
	);
	const beat = () => s.every.filter((t) => t.live).forEach((t) => t.fn());
	const show = (on: boolean) => {
		s.visible = on;
		handlers.forEach((fn) => fn());
	};
	return { s, stop, beat, show, handlers };
}

describe('tickWhileVisible', () => {
	it('ticks at least once a minute while the page is visible', () => {
		const f = fakes();
		expect(TICK_MS).toBeLessThanOrEqual(60_000);
		expect(f.s.every.map((t) => t.ms)).toEqual([TICK_MS]);
		f.beat();
		f.beat();
		expect(f.s.ticks).toBe(2);
	});

	it('does not tick while hidden and ticks at once when the page shows again', () => {
		const f = fakes();
		f.show(false);
		f.beat();
		expect(f.s.ticks).toBe(0);
		f.show(true);
		expect(f.s.ticks).toBe(1);
	});

	it('stops ticking and listening once stopped', () => {
		const f = fakes();
		f.stop();
		f.beat();
		expect(f.s.ticks).toBe(0);
		expect(f.handlers).toHaveLength(0);
	});
});
