// A report opened by its address that the queue does not hold in its first pages: the search stops
// after 3 pages (each page read is audited on the server) and says that it stopped.
import { describe, expect, it, vi } from 'vitest';
import type { Page } from '#lib/api/types.ts';
import type { ModItem } from './api.ts';
import { FIND_PAGES, QueueControl } from './queue.ts';

const item = (id: number): ModItem =>
	({
		report: { id: String(id), category: 'terms_spam', target_type: 'post', target_id: '9' },
		target: null,
		open_reports_on_target: 1,
		decided_by: 'moderator',
		no_eligible_decider: false
	}) as unknown as ModItem;
const pages = (n: number): Page<ModItem>[] =>
	Array.from({ length: n }, (_, i) => ({
		items: [item(i * 2 + 1), item(i * 2 + 2)],
		next_cursor: i === n - 1 ? null : `1.${i * 2 + 2}`
	}));
const make = (answers: Page<ModItem>[]) => {
	const queue = vi.fn(async () => answers.shift()!);
	return { q: new QueueControl({ queue }), queue };
};

describe('finding a report that is not in the list shown', () => {
	it('reads at most 3 pages', async () => {
		expect(FIND_PAGES).toBe(3);
		const { q, queue } = make(pages(8));
		expect(await q.find('999')).toBeNull();
		expect(queue).toHaveBeenCalledTimes(3);
	});

	it('says that it stopped before the end of the queue', async () => {
		const { q } = make(pages(8));
		await q.find('999');
		expect(q.searchStopped).toBe(true);
	});

	it('says nothing of the kind when it read the whole queue', async () => {
		const { q, queue } = make(pages(2));
		await q.find('999');
		expect(queue).toHaveBeenCalledTimes(2);
		expect(q.searchStopped).toBe(false);
	});

	it('finds a report on the third page', async () => {
		const { q } = make(pages(8));
		expect((await q.find('6'))?.item.report.id).toBe('6');
		expect(q.searchStopped).toBe(false);
	});
});
