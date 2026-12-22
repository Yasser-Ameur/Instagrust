import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { Page, UserBrief } from '#lib/api/types.ts';
import { FollowRequestsControl, type RequestsApi } from './requests.ts';
import { PRIVACY_TEXT, approved, denied, isolate, requestCount } from '#lib/safety/sentences.ts';

const u = (id: string, name: string): UserBrief => ({
	id,
	username: name,
	display_name: name,
	avatar: null,
	is_private: false
});

// A server that holds the requests of one user and answers each call by hand.
function fake(pages: Page<UserBrief>[]) {
	const calls: string[] = [];
	const held: { resolve: () => void; reject: (e: unknown) => void }[] = [];
	const hold = () => new Promise<void>((resolve, reject) => held.push({ resolve, reject }));
	const api: RequestsApi = {
		list: async (cursor) => {
			calls.push(`list ${cursor ?? ''}`);
			return pages.shift() ?? { items: [], next_cursor: null };
		},
		approve: (id) => {
			calls.push(`approve ${id}`);
			return hold();
		},
		deny: (id) => {
			calls.push(`deny ${id}`);
			return hold();
		}
	};
	return { api, calls, held };
}

const IDS: Record<string, string> = { ada: '10', bob: '11', cy: '12' };
const page = (names: string[], next: string | null = null): Page<UserBrief> => ({
	items: names.map((n) => u(IDS[n], n)),
	next_cursor: next
});

describe('the list of follow requests', () => {
	it('loads the first page, then the next with the cursor, never twice at once', async () => {
		const f = fake([page(['ada', 'bob'], '11'), page(['cy'])]);
		const c = new FollowRequestsControl(f.api, vi.fn());
		await Promise.all([c.load(), c.load()]);
		expect(f.calls).toEqual(['list ']);
		expect(c.items.map((i) => i.user.username)).toEqual(['ada', 'bob']);
		expect(c.more).toBe(true);
		await c.load();
		expect(f.calls).toEqual(['list ', 'list 11']);
		expect(c.items.map((i) => i.user.username)).toEqual(['ada', 'bob', 'cy']);
		expect(c.more).toBe(false);
	});

	it('counts the requests it holds, and says there may be more while a page remains', async () => {
		const f = fake([page(['ada', 'bob'], '11')]);
		const c = new FollowRequestsControl(f.api, vi.fn());
		await c.load();
		expect(c.count).toBe(requestCount(2, true));
		expect(requestCount(2, true)).toBe('2 or more waiting');
		expect(requestCount(1, false)).toBe('1 waiting');
		expect(requestCount(0, false)).toBe(PRIVACY_TEXT.noRequests);
	});

	it('does not show a user twice when pages overlap', async () => {
		const f = fake([page(['ada', 'bob'], '11'), page(['bob', 'cy'])]);
		const c = new FollowRequestsControl(f.api, vi.fn());
		await c.load();
		await c.load();
		expect(c.items.map((i) => i.user.username)).toEqual(['ada', 'bob', 'cy']);
	});

	it('keeps the failure sentence of a load and loads again on request', async () => {
		const api: RequestsApi = {
			list: vi
				.fn()
				.mockRejectedValueOnce(new ApiFailure('unavailable', 0, 'x'))
				.mockResolvedValueOnce(page(['ada'])),
			approve: vi.fn(),
			deny: vi.fn()
		};
		const c = new FollowRequestsControl(api, vi.fn());
		await c.load();
		expect(c.loadError).toBe(
			'The server could not be reached. Check your connection and try again.'
		);
		expect(c.loaded).toBe(false);
		await c.load();
		expect(c.loadError).toBe('');
		expect(c.loaded).toBe(true);
	});
});

describe('approving and denying', () => {
	async function loaded(now: () => number = () => 0) {
		const f = fake([page(['ada', 'bob'])]);
		const c = new FollowRequestsControl(f.api, vi.fn(), now);
		await c.load();
		return { ...f, c };
	}
	const names = (c: FollowRequestsControl) => c.items.map((i) => i.user.username);

	it('approve settles the row where it is and says so; the list does not move', async () => {
		const { c, calls, held } = await loaded();
		const done = c.approve('10');
		expect(calls.at(-1)).toBe('approve 10');
		expect(c.items.find((i) => i.user.id === '10')?.busy).toBe(true);
		held[0].resolve();
		await done;
		expect(names(c)).toEqual(['ada', 'bob']);
		expect(c.items[0].settled).toBe('approved');
		expect(c.items[1].settled).toBeNull();
		expect(c.status).toBe(approved(isolate('ada')));
		expect(approved('ada')).toBe('ada can now see your posts.');
	});

	it('deny settles the row as a removed request', async () => {
		const { c, calls, held } = await loaded();
		const done = c.deny('11');
		expect(calls.at(-1)).toBe('deny 11');
		held[0].resolve();
		await done;
		expect(names(c)).toEqual(['ada', 'bob']);
		expect(c.items[1].settled).toBe('denied');
		expect(c.status).toBe(denied(isolate('bob')));
		expect(denied('bob')).toBe('The request from bob was denied.');
		expect(PRIVACY_TEXT.settled.denied).toBe('Request removed');
		expect(PRIVACY_TEXT.settled.approved).toBe('Approved');
	});

	it('counts only the requests still waiting', async () => {
		const { c, held } = await loaded();
		const done = c.approve('10');
		held[0].resolve();
		await done;
		expect(c.count).toBe(requestCount(1, false));
	});

	it('a settled row takes no second action', async () => {
		let now = 0;
		const { c, calls, held } = await loaded(() => now);
		const done = c.approve('10');
		held[0].resolve();
		await done;
		now = 5000;
		await c.deny('10');
		expect(calls.filter((x) => x.startsWith('deny'))).toEqual([]);
	});

	it('while one call is in flight every other row ignores its taps', async () => {
		const { c, calls, held } = await loaded();
		const first = c.approve('10');
		expect(c.locked()).toBe(true);
		void c.approve('11');
		void c.deny('11');
		expect(calls.filter((x) => x !== 'list ')).toEqual(['approve 10']);
		held[0].resolve();
		await first;
	});

	it('for 500 ms after a call settles every row still ignores taps (the double tap)', async () => {
		let now = 1000;
		const { c, calls, held } = await loaded(() => now);
		const first = c.approve('10');
		held[0].resolve();
		await first;
		for (const later of [1080, 1200, 1499]) {
			now = later;
			expect(c.locked()).toBe(true);
			await c.approve('11');
			await c.deny('11');
		}
		expect(calls.filter((x) => x !== 'list ')).toEqual(['approve 10']);
		now = 1500;
		expect(c.locked()).toBe(false);
		void c.deny('11');
		expect(calls.at(-1)).toBe('deny 11');
	});

	it('a failure also starts the quiet time, so a repeated tap does not retry at once', async () => {
		let now = 0;
		const { c, calls, held } = await loaded(() => now);
		const first = c.approve('10');
		held[0].reject(new ApiFailure('internal', 500, 'x'));
		await first;
		now = 100;
		await c.approve('10');
		expect(calls.filter((x) => x.startsWith('approve'))).toHaveLength(1);
		expect(c.items[0].settled).toBeNull();
	});

	it('a 404 on approve settles the row as no longer there, with its sentence', async () => {
		const { c, held } = await loaded();
		const done = c.approve('10');
		held[0].reject(new ApiFailure('not_found', 404, 'x'));
		await done;
		expect(names(c)).toEqual(['ada', 'bob']);
		expect(c.items[0].settled).toBe('gone');
		expect(c.error).toBe(PRIVACY_TEXT.gone);
		expect(PRIVACY_TEXT.gone).toBe('This request is no longer there.');
	});

	it('a 429 keeps the row open, says the wait and holds every button until it is over', async () => {
		let now = 0;
		const f = fake([page(['ada'])]);
		const c = new FollowRequestsControl(f.api, vi.fn(), () => now);
		await c.load();
		const done = c.approve('10');
		f.held[0].reject(new ApiFailure('rate_limited', 429, 'x', 20));
		await done;
		expect(c.items).toHaveLength(1);
		expect(c.items[0].busy).toBe(false);
		expect(c.items[0].settled).toBeNull();
		expect(c.error).toBe('Too many attempts. Try again in 20 seconds.');
		await c.deny('10');
		expect(f.calls.filter((x) => x.startsWith('deny'))).toEqual([]);
		now = 20_000;
		void c.deny('10');
		expect(f.calls.at(-1)).toBe('deny 10');
	});

	it('any other failure keeps the row and says why', async () => {
		const { c, held } = await loaded();
		const done = c.deny('10');
		held[0].reject(new ApiFailure('internal', 500, 'x'));
		await done;
		expect(c.items.map((i) => i.settled)).toEqual([null, null]);
		expect(c.error).toBe('Something went wrong. Try again in a moment.');
	});

	it('clears the last sentence when a new call starts', async () => {
		let now = 0;
		const { c, held } = await loaded(() => now);
		const a = c.deny('10');
		held[0].reject(new ApiFailure('internal', 500, 'x'));
		await a;
		now = 1000;
		void c.deny('11');
		expect(c.error).toBe('');
		held[1].resolve();
	});
});
