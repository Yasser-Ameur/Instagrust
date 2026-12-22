import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { Page, UserBrief } from '#lib/api/types.ts';
import {
	BLOCKS_TEXT,
	MENU_TEXT,
	MUTES_TEXT,
	confirmBlock,
	isolate,
	muted,
	reblocked,
	unblocked,
	unmuted
} from './sentences.ts';
import { PeopleControl, RelationControl, peopleApi, type PeopleApi } from './people.ts';

const u = (id: string, name: string): UserBrief => ({
	id,
	username: name,
	display_name: name,
	avatar: null,
	is_private: false
});
const page = (names: [string, string][], next: string | null = null): Page<UserBrief> => ({
	items: names.map(([id, n]) => u(id, n)),
	next_cursor: next
});

function fake(pages: Page<UserBrief>[]) {
	const calls: string[] = [];
	const held: { resolve: () => void; reject: (e: unknown) => void }[] = [];
	const hold = () => new Promise<void>((resolve, reject) => held.push({ resolve, reject }));
	const api: PeopleApi = {
		list: async (kind, cursor) => {
			calls.push(`list ${kind} ${cursor ?? ''}`);
			return pages.shift() ?? { items: [], next_cursor: null };
		},
		undo: (kind, id) => {
			calls.push(`undo ${kind} ${id}`);
			return hold();
		},
		put: (kind, id) => {
			calls.push(`redo ${kind} ${id}`);
			return hold();
		}
	};
	return { api, calls, held };
}

describe('the routes of blocks and mutes', () => {
	it('use the paths the server defines', async () => {
		const calls: string[] = [];
		vi.stubGlobal('fetch', (url: string, init: RequestInit) => {
			calls.push(`${init.method} ${url}`);
			return Promise.resolve(
				init.method === 'GET'
					? new Response(JSON.stringify({ items: [], next_cursor: null }), { status: 200 })
					: new Response(null, { status: 204 })
			);
		});
		await peopleApi.list('blocks', null);
		await peopleApi.list('mutes', '9');
		await peopleApi.undo('blocks', '7');
		await peopleApi.undo('mutes', '7');
		await peopleApi.put('blocks', '8');
		await peopleApi.put('mutes', '8');
		vi.unstubAllGlobals();
		expect(calls).toEqual([
			'GET /api/v1/me/blocks',
			'GET /api/v1/me/mutes?cursor=9',
			'DELETE /api/v1/me/blocks/7',
			'DELETE /api/v1/me/mutes/7',
			'PUT /api/v1/me/blocks/8',
			'PUT /api/v1/me/mutes/8'
		]);
	});
});

describe('the list of blocked accounts', () => {
	it('pages with the cursor and never shows a user twice', async () => {
		const f = fake([
			page(
				[
					['1', 'ada'],
					['2', 'bob']
				],
				'2'
			),
			page([
				['2', 'bob'],
				['3', 'cy']
			])
		]);
		const c = new PeopleControl('blocks', f.api, vi.fn());
		await Promise.all([c.load(), c.load()]);
		await c.load();
		expect(f.calls).toEqual(['list blocks ', 'list blocks 2']);
		expect(c.items.map((i) => i.user.username)).toEqual(['ada', 'bob', 'cy']);
		expect(c.more).toBe(false);
	});

	it('says what went wrong when the list does not load, and loads again on request', async () => {
		const api: PeopleApi = {
			list: vi
				.fn()
				.mockRejectedValueOnce(new ApiFailure('internal', 500, 'x'))
				.mockResolvedValueOnce(page([['1', 'ada']])),
			undo: vi.fn(),
			put: vi.fn()
		};
		const c = new PeopleControl('mutes', api, vi.fn());
		await c.load();
		expect(c.loadError).toBe('Something went wrong. Try again in a moment.');
		await c.load();
		expect(c.loadError).toBe('');
		expect(c.items).toHaveLength(1);
	});

	const two = () =>
		fake([
			page([
				['1', 'ada'],
				['2', 'bob']
			])
		]);

	it('unblock settles the row where it is and says the follows stay gone', async () => {
		const f = two();
		const c = new PeopleControl('blocks', f.api, vi.fn());
		await c.load();
		const done = c.undo('1');
		expect(f.calls.at(-1)).toBe('undo blocks 1');
		expect(c.items[0].busy).toBe(true);
		f.held[0].resolve();
		await done;
		expect(c.items.map((i) => i.user.username)).toEqual(['ada', 'bob']);
		expect(c.items[0].settled).toBe(true);
		expect(c.items[1].settled).toBe(false);
		expect(c.status).toBe(unblocked(isolate('ada')));
		expect(unblocked('ada')).toBe('ada is unblocked. The follows between you did not come back.');
		expect(BLOCKS_TEXT.settled).toBe('Unblocked');
		expect(BLOCKS_TEXT.again).toBe('Block again');
	});

	it('unmute says so in its own words', async () => {
		const f = fake([page([['1', 'ada']])]);
		const c = new PeopleControl('mutes', f.api, vi.fn());
		await c.load();
		const done = c.undo('1');
		f.held[0].resolve();
		await done;
		expect(c.status).toBe(unmuted(isolate('ada')));
		expect(unmuted('ada')).toBe('ada is unmuted.');
		expect(MUTES_TEXT.settled).toBe('Unmuted');
		expect(MUTES_TEXT.again).toBe('Mute again');
	});

	it('Block again and Mute again put the relation back, with the PUT of that list', async () => {
		let now = 0;
		const f = two();
		const c = new PeopleControl('blocks', f.api, vi.fn(), () => now);
		await c.load();
		const a = c.undo('1');
		f.held[0].resolve();
		await a;
		now = 600;
		const b = c.redo('1');
		expect(f.calls.at(-1)).toBe('redo blocks 1');
		f.held[1].resolve();
		await b;
		expect(c.items[0].settled).toBe(false);
		expect(c.status).toBe(reblocked(isolate('ada')));
		expect(reblocked('ada')).toBe('ada is blocked.');
	});

	it('only a settled row can be put back, and only an open one taken off', async () => {
		let now = 0;
		const f = two();
		const c = new PeopleControl('blocks', f.api, vi.fn(), () => now);
		await c.load();
		await c.redo('1');
		expect(f.calls.filter((x) => x.startsWith('redo'))).toEqual([]);
		const a = c.undo('1');
		f.held[0].resolve();
		await a;
		now = 600;
		await c.undo('1');
		expect(f.calls.filter((x) => x.startsWith('undo'))).toHaveLength(1);
	});

	it('a 404 settles the row as it is, with a sentence', async () => {
		const f = fake([page([['1', 'ada']])]);
		const c = new PeopleControl('blocks', f.api, vi.fn());
		await c.load();
		const done = c.undo('1');
		f.held[0].reject(new ApiFailure('not_found', 404, 'x'));
		await done;
		expect(c.items).toHaveLength(1);
		expect(c.items[0].settled).toBe(true);
		expect(c.error).toBe(MENU_TEXT.gone);
	});

	it('a 429 keeps the row open, says the wait and holds the buttons until it is over', async () => {
		let now = 0;
		const f = fake([page([['1', 'ada']])]);
		const c = new PeopleControl('blocks', f.api, vi.fn(), () => now);
		await c.load();
		const done = c.undo('1');
		f.held[0].reject(new ApiFailure('rate_limited', 429, 'x', 30));
		await done;
		expect(c.items).toHaveLength(1);
		expect(c.items[0].settled).toBe(false);
		expect(c.error).toBe('Too many attempts. Try again in 30 seconds.');
		await c.undo('1');
		expect(f.calls.filter((x) => x.startsWith('undo'))).toHaveLength(1);
		now = 30_000;
		void c.undo('1');
		expect(f.calls.filter((x) => x.startsWith('undo'))).toHaveLength(2);
	});

	it('another failure keeps the row open and says why', async () => {
		const f = fake([page([['1', 'ada']])]);
		const c = new PeopleControl('blocks', f.api, vi.fn());
		await c.load();
		const done = c.undo('1');
		f.held[0].reject(new ApiFailure('unavailable', 0, 'x'));
		await done;
		expect(c.items[0].settled).toBe(false);
		expect(c.error).toBe('The server could not be reached. Check your connection and try again.');
	});

	it('while one call is in flight every other row ignores its taps', async () => {
		const f = two();
		const c = new PeopleControl('blocks', f.api, vi.fn());
		await c.load();
		const first = c.undo('1');
		expect(c.locked()).toBe(true);
		void c.undo('2');
		expect(f.calls.filter((x) => x.startsWith('undo'))).toEqual(['undo blocks 1']);
		f.held[0].resolve();
		await first;
	});

	it('for 500 ms after a call settles every row ignores taps, the settled row included', async () => {
		let now = 1000;
		const f = two();
		const c = new PeopleControl('blocks', f.api, vi.fn(), () => now);
		await c.load();
		const first = c.undo('1');
		f.held[0].resolve();
		await first;
		for (const later of [1080, 1200, 1499]) {
			now = later;
			expect(c.locked()).toBe(true);
			await c.undo('2');
			await c.redo('1');
		}
		expect(f.calls.filter((x) => x.startsWith('undo') || x.startsWith('redo'))).toEqual([
			'undo blocks 1'
		]);
		now = 1500;
		expect(c.locked()).toBe(false);
		void c.undo('2');
		expect(f.calls.at(-1)).toBe('undo blocks 2');
	});
});

describe('the menu of a profile', () => {
	const make = (muting: boolean, put = vi.fn().mockResolvedValue(undefined)) => {
		const del = vi.fn().mockResolvedValue(undefined);
		const api = { put, undo: del };
		return { api, put, del, c: new RelationControl('7', 'ada', muting, api) };
	};

	it('mutes, then unmutes, and says each', async () => {
		const m = make(false);
		await m.c.toggleMute();
		expect(m.put).toHaveBeenCalledWith('mutes', '7');
		expect(m.c.muting).toBe(true);
		expect(m.c.status).toBe(muted(isolate('ada')));
		await m.c.toggleMute();
		expect(m.del).toHaveBeenCalledWith('mutes', '7');
		expect(m.c.muting).toBe(false);
		expect(m.c.status).toBe(unmuted(isolate('ada')));
		expect(muted('ada')).toBe('ada is muted. Their posts leave your feeds.');
	});

	it('keeps what it showed when a mute fails, and says why', async () => {
		const m = make(false, vi.fn().mockRejectedValue(new ApiFailure('not_found', 404, 'x')));
		await m.c.toggleMute();
		expect(m.c.muting).toBe(false);
		expect(m.c.error).toBe(MENU_TEXT.gone);
	});

	it('blocks only after the sentence was shown, and reports done', async () => {
		const m = make(false);
		const ask = vi.fn().mockReturnValue(true);
		expect(await m.c.block(ask)).toBe(true);
		expect(ask).toHaveBeenCalledWith(confirmBlock(isolate('ada')));
		expect(m.put).toHaveBeenCalledWith('blocks', '7');
	});

	it('does nothing when the block is not confirmed', async () => {
		const m = make(false);
		expect(await m.c.block(() => false)).toBe(false);
		expect(m.put).not.toHaveBeenCalled();
	});

	it('says why a block failed, the wait of a 429 included', async () => {
		const m = make(false, vi.fn().mockRejectedValue(new ApiFailure('rate_limited', 429, 'x', 12)));
		expect(await m.c.block(() => true)).toBe(false);
		expect(m.c.error).toBe('Too many attempts. Try again in 12 seconds.');
	});

	it('says what blocking does, plainly and without a dash', () => {
		expect(confirmBlock('ada')).toBe(
			"Block ada? You will not see each other's profiles or posts. Any follow between you ends. ada is not told. You can unblock in Settings, but that does not bring the follows back."
		);
		expect(confirmBlock('ada')).not.toMatch(/[–—]|\s-\s/);
	});

	it('runs one call at a time', async () => {
		const m = make(false);
		await Promise.all([m.c.toggleMute(), m.c.toggleMute()]);
		expect(m.put).toHaveBeenCalledTimes(1);
	});
});
