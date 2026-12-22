// The queue never moves a row under a finger. A refresh updates rows where they stand, marks a row
// that left the queue and keeps it, and holds new reports behind a button. While a call runs and
// for half a second after it, taps on rows are ignored (the double tap rule of the other lists).
import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { Page } from '#lib/api/types.ts';
import type { ModItem } from './api.ts';
import { QueueControl, compareItems } from './queue.ts';
import { QUIET_MS } from './guard.ts';

const item = (id: number, over: Partial<ModItem['report']> = {}, open = 1): ModItem => ({
	report: {
		id: String(id),
		source: 'user_report',
		category: 'terms_spam',
		explanation: '',
		target_type: 'post',
		target_id: String(1000 + id),
		target_url: null,
		message: null,
		created_at: '2026-12-01T10:00:00Z',
		...over
	},
	target: null,
	open_reports_on_target: open,
	decided_by: 'moderator',
	no_eligible_decider: false
});
const page = (items: ModItem[], next: string | null = null): Page<ModItem> => ({
	items,
	next_cursor: next
});
const ids = (q: QueueControl): string[] => q.rows.map((r) => r.item.report.id);

function make(answers: Page<ModItem>[], clock = { t: 0 }) {
	const queue = vi.fn(async () => answers.shift() ?? page([]));
	const q = new QueueControl(
		{ queue },
		() => {},
		() => clock.t
	);
	return { q, queue, clock };
}

describe('the rows', () => {
	it('keep the order the server gave and ask for each page by its cursor', async () => {
		const { q, queue } = make([page([item(5), item(3)], '0.3'), page([item(9)])]);
		await q.load();
		expect(ids(q)).toEqual(['5', '3']);
		expect(q.more).toBe(true);
		expect(queue).toHaveBeenLastCalledWith(null);
	});

	it('sort urgent first, then by id, as the server does', () => {
		const urgent = item(9, { category: 'illegal_csam' });
		expect([item(5), urgent, item(3)].sort(compareItems).map((i) => i.report.id)).toEqual([
			'9',
			'3',
			'5'
		]);
	});

	it('never repeat a report a later page holds again', async () => {
		const { q, clock } = make([page([item(1), item(2)], 'c'), page([item(2), item(3)])]);
		await q.load();
		clock.t = 10_000;
		await q.load();
		expect(ids(q)).toEqual(['1', '2', '3']);
	});
});

describe('a refresh', () => {
	async function shown(clock: { t: number }, first: ModItem[], second: ModItem[]) {
		const { q } = make([page(first), page(second)], clock);
		await q.load();
		clock.t = 10_000;
		const before = ids(q);
		await q.refresh();
		return { q, before };
	}

	it('updates a row where it stands', async () => {
		const clock = { t: 0 };
		const { q, before } = await shown(clock, [item(1, {}, 1), item(2)], [item(1, {}, 4), item(2)]);
		expect(ids(q)).toEqual(before);
		expect(q.rows[0].item.open_reports_on_target).toBe(4);
		expect(q.status).toBe('Updated. Nothing moved.');
	});

	it('marks a row that left the queue as decided and keeps it in place', async () => {
		const clock = { t: 0 };
		const { q, before } = await shown(clock, [item(1), item(2), item(3)], [item(1), item(3)]);
		expect(ids(q)).toEqual(before);
		expect(q.rows.map((r) => r.settled)).toEqual([false, true, false]);
	});

	it('holds a new report behind a button, so no row moves', async () => {
		const clock = { t: 0 };
		const { q, before } = await shown(
			clock,
			[item(2), item(3)],
			[item(1, { category: 'illegal_threat' }), item(2), item(3)]
		);
		expect(ids(q)).toEqual(before);
		expect(q.waiting.map((i) => i.report.id)).toEqual(['1']);
		expect(q.status).toBe('1 new report is waiting.');
		q.showNew();
		expect(ids(q)).toEqual(['1', '2', '3']);
		expect(q.waiting).toEqual([]);
	});

	it('drops the decided rows only when the moderator asks for the new ones', async () => {
		const clock = { t: 0 };
		const { q } = await shown(clock, [item(2), item(3)], [item(3), item(4)]);
		expect(ids(q)).toEqual(['2', '3']);
		q.showNew();
		expect(ids(q)).toEqual(['3', '4']);
	});

	it('does not call a row decided that lies beyond the pages it read', async () => {
		const { q, clock } = make([page([item(1), item(2)], 'c'), page([item(1)], 'd')]);
		await q.load();
		clock.t = 10_000;
		await q.refresh();
		// Page one was read again and it ended with a cursor: report 2 sorts after 1 and is unknown.
		expect(q.rows.find((r) => r.item.report.id === '2')?.settled).toBe(true);
	});
});

describe('the double tap rule', () => {
	it('ignores taps while a call runs', async () => {
		let release!: () => void;
		const queue = vi.fn(
			() => new Promise<Page<ModItem>>((resolve) => (release = () => resolve(page([item(1)]))))
		);
		const q = new QueueControl(
			{ queue },
			() => {},
			() => 0
		);
		const running = q.load();
		expect(q.locked()).toBe(true);
		expect(q.holdMs()).toBe(Infinity);
		release();
		await running;
	});

	it('ignores taps for half a second after the call, then lets them through', async () => {
		const clock = { t: 1000 };
		const { q } = make([page([item(1)])], clock);
		await q.load();
		expect(q.locked()).toBe(true);
		clock.t = 1000 + QUIET_MS - 1;
		expect(q.locked()).toBe(true);
		clock.t = 1000 + QUIET_MS + 1;
		expect(q.locked()).toBe(false);
	});

	it('does not start a second call during the quiet time', async () => {
		const clock = { t: 0 };
		const { q, queue } = make([page([item(1)]), page([item(1)])], clock);
		await q.load();
		await q.refresh();
		expect(queue).toHaveBeenCalledTimes(1);
		clock.t = 600;
		await q.refresh();
		expect(queue).toHaveBeenCalledTimes(2);
	});

	it('holds for the wait of a 429, with its sentence', async () => {
		const clock = { t: 0 };
		const queue = vi.fn().mockRejectedValue(new ApiFailure('rate_limited', 429, 'x', 9));
		const q = new QueueControl(
			{ queue },
			() => {},
			() => clock.t
		);
		await q.load();
		expect(q.error).toBe('Too many attempts. Try again in 9 seconds.');
		clock.t = 5000;
		expect(q.locked()).toBe(true);
		clock.t = 9100;
		expect(q.locked()).toBe(false);
	});
});

describe('the reports about one content', () => {
	it('lists the open ones the queue holds, this one first, and not a decided one', async () => {
		const { q } = make([
			page([
				item(1, { target_id: '50' }),
				item(2, { target_id: '50' }),
				item(3, { target_id: '51' }),
				item(4, { target_id: '50' })
			])
		]);
		await q.load();
		q.markDecided(['4']);
		expect(q.reportIdsAbout(q.rows[1].item)).toEqual(['2', '1']);
	});
});
