// Ranked only where the server serves it to this user, and one mode per list (PRD R26, DESIGN
// 4.2.17, 4.7.3): no ranked request while GET /meta says ranked is off or has not answered; a
// ranked page served where ranked is not allowed (a minor, ranked off) is never shown and its
// cursor never sent; a ranked page refused on a later page starts the list again in the plain
// mode instead of joining it; an expired ranked snapshot starts the list again from the fresh
// first page; and the mode the surface fell back to can still be chosen and saved.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { Meta } from '#lib/api/types.ts';
import { endStart } from '#lib/start_data.ts';
import { homeFeed, homeServed, switchHomeMode, takeRefused } from './home.ts';
import { forgetHomeFeed } from './home_slot.ts';
import { ModeChoice } from './mode_choice.svelte.ts';
import { rankedAllowed, rankedOffered } from './modes.ts';
import { ReelsFeed } from './reels.svelte.ts';
import {
	deferred,
	feedPage as page,
	flush,
	json,
	stubServer as server,
	user
} from './test-support.ts';

const refusal = () =>
	json({ error: { code: 'validation_failed', message: 'ranked mode is turned off' } }, 422);

// Lets every answer on its way, and the restarts they cause, run to their end.
async function settle(): Promise<void> {
	for (let i = 0; i < 5; i++) {
		await flush();
		await new Promise((r) => setTimeout(r, 0));
	}
}

const A = 'a'.repeat(32);
const B = 'b'.repeat(32);
const C = 'c'.repeat(32);
const yes = () => Promise.resolve(true);
const no = () => Promise.resolve(false);
const ids = (feed: ReturnType<typeof homeFeed>) => feed.snapshot.entries.map((e) => e.post.id);
const reelIds = (reels: ReelsFeed) => reels.items.map((r) => r.post.id);

afterEach(() => {
	forgetHomeFeed();
	endStart();
	vi.unstubAllGlobals();
});

describe('ranked while the server does not serve it', () => {
	it('is offered only to an adult while GET /meta says ranked_enabled', () => {
		const adult = { user: user('1'), is_minor: false } as never;
		expect(rankedOffered(adult, { ranked_enabled: false } as Meta)).toBe(false);
		expect(rankedOffered(adult, null)).toBe(false);
		expect(rankedOffered(adult, { ranked_enabled: true } as Meta)).toBe(true);
	});

	it('counts as off when GET /meta fails, for that load', async () => {
		server(() => json({ error: { code: 'internal', message: 'down' } }, 500));
		expect(await rankedAllowed({ user: user('1'), is_minor: false } as never)).toBe(false);
	});

	it('sends no ranked request on home or reels when ranked is off', async () => {
		const calls = server((path) =>
			path.startsWith('/feed/home')
				? json(page(['9'], null, C, 'chronological'))
				: json(page(['7'], null, C, 'popular'))
		);
		const feed = homeFeed('1', no);
		await feed.loadMore();
		const reels = new ReelsFeed(no);
		await reels.more();
		expect(calls).toEqual(['/feed/home', '/feed/reels?limit=10']);
		expect(homeServed()).toBe('chronological');
		expect(reels.served).toBe('popular');
	});
});

describe('a ranked page served where ranked is not allowed', () => {
	it('is never shown on home: the feed starts again as Newest first, the cursor unsent', async () => {
		const calls = server((path) =>
			path === '/feed/home'
				? json(page(['1', '2'], `${A}.2`, A, 'ranked'))
				: json(page(['9', '8'], null, C, 'chronological'))
		);
		const feed = homeFeed('1', no);
		await feed.loadMore();
		await settle();
		expect(calls).toEqual(['/feed/home', '/feed/home?mode=chronological']);
		expect(ids(feed)).toEqual(['9', '8']);
		expect(homeServed()).toBe('chronological');
		expect(takeRefused()).toBe(false);
	});

	it('is never shown on reels: the list starts again as Popular, the cursor unsent', async () => {
		const calls = server((path) =>
			path === '/feed/reels?limit=10'
				? json(page(['1', '2'], `${A}.2`, A, 'ranked'))
				: json(page(['9', '8'], null, C, 'popular'))
		);
		const refused: boolean[] = [];
		const reels = new ReelsFeed(no, () => refused.push(true));
		await reels.more();
		await settle();
		expect(calls).toEqual(['/feed/reels?limit=10', '/feed/reels?limit=10&mode=popular']);
		expect(reelIds(reels)).toEqual(['9', '8']);
		expect(reels.served).toBe('popular');
		expect(refused).toEqual([]);
	});

	it('shows a page answered in another mode than the one named as a failure', async () => {
		server(() => json(page(['1'], null, A, 'ranked')));
		const feed = homeFeed('1', yes);
		switchHomeMode('chronological');
		await feed.loadMore();
		expect(feed.snapshot.status).toBe('error');
		expect(ids(feed)).toEqual([]);
		const reels = new ReelsFeed(yes);
		reels.switchTo('popular');
		await settle();
		expect(reels.failure).toBeInstanceOf(ApiFailure);
		expect(reels.items).toEqual([]);
	});
});

describe('ranked turned off on a later page', () => {
	it('starts home again as Newest first, with no ranked page left beside it', async () => {
		const calls = server((path) =>
			path === '/feed/home'
				? json(page(['1', '2'], `${A}.2`, A, 'ranked'))
				: path.includes('mode=ranked')
					? refusal()
					: json(page(['9', '8'], '8', C, 'chronological'))
		);
		const feed = homeFeed('1', yes);
		await feed.loadMore();
		expect(ids(feed)).toEqual(['1', '2']);
		await feed.loadMore();
		await settle();
		expect(calls).toEqual([
			'/feed/home',
			`/feed/home?mode=ranked&cursor=${A}.2`,
			'/feed/home?mode=chronological'
		]);
		expect(ids(feed)).toEqual(['9', '8']);
		expect(feed.snapshot.entries.every((e) => e.requestId === C)).toBe(true);
		expect(homeServed()).toBe('chronological');
		expect(takeRefused()).toBe(true);
		await feed.loadMore();
		expect(calls.at(-1)).toBe('/feed/home?mode=chronological&cursor=8');
	});

	it('starts home again the same way when a refresh is refused', async () => {
		let off = false;
		server((path) =>
			path === '/feed/home'
				? json(page(['1', '2'], null, A, 'ranked'))
				: path.includes('mode=ranked') && off
					? refusal()
					: json(page(['9'], null, C, 'chronological'))
		);
		const feed = homeFeed('1', yes);
		await feed.loadMore();
		off = true;
		await feed.refresh();
		await settle();
		expect(ids(feed)).toEqual(['9']);
		expect(takeRefused()).toBe(true);
	});

	it('starts reels again as Popular, from the top, and says so', async () => {
		const calls = server((path) =>
			path === '/feed/reels?limit=10'
				? json(page(['1', '2'], `${A}.2`, A, 'ranked'))
				: path.includes('mode=ranked')
					? refusal()
					: json(page(['9', '8'], null, C, 'popular'))
		);
		const refused: boolean[] = [];
		const reels = new ReelsFeed(yes, () => refused.push(true));
		await reels.more();
		const before = reels.generation;
		await reels.more();
		await settle();
		expect(calls).toEqual([
			'/feed/reels?limit=10',
			`/feed/reels?limit=10&mode=ranked&cursor=${A}.2`,
			'/feed/reels?limit=10&mode=popular'
		]);
		expect(reelIds(reels)).toEqual(['9', '8']);
		expect(reels.served).toBe('popular');
		expect(reels.generation).toBeGreaterThan(before);
		expect(refused).toEqual([true]);
	});
});

describe('an expired ranked snapshot', () => {
	it('starts home again from the fresh first page, and never says the feed ended', async () => {
		const calls = server((path) =>
			path === '/feed/home'
				? json(page(['1', '2'], `${A}.2`, A, 'ranked'))
				: path === `/feed/home?mode=ranked&cursor=${A}.2`
					? json(page(['1', '2'], `${B}.2`, B, 'ranked'))
					: json(page(['3', '4'], `${B}.4`, B, 'ranked'))
		);
		const feed = homeFeed('1', yes);
		await feed.loadMore();
		await feed.loadMore();
		await settle();
		expect(ids(feed)).toEqual(['1', '2']);
		expect(feed.snapshot.entries.every((e) => e.requestId === B)).toBe(true);
		expect(feed.snapshot.ended).toBe(false);
		await feed.loadMore();
		expect(calls.at(-1)).toBe(`/feed/home?mode=ranked&cursor=${B}.2`);
		expect(ids(feed)).toEqual(['1', '2', '3', '4']);
	});

	it('starts reels again from the fresh first page', async () => {
		server((path) =>
			path === '/feed/reels?limit=10'
				? json(page(['1', '2'], `${A}.2`, A, 'ranked'))
				: json(page(['1', '2'], `${B}.2`, B, 'ranked'))
		);
		const reels = new ReelsFeed(yes);
		await reels.more();
		const before = reels.generation;
		await reels.more();
		expect(reelIds(reels)).toEqual(['1', '2']);
		expect(reels.items.map((r) => r.requestId)).toEqual([B, B]);
		expect(reels.ended).toBe(false);
		expect(reels.generation).toBeGreaterThan(before);
	});
});

describe('the reels list across a switch', () => {
	it('keeps each reel with the request id of its page', async () => {
		server((path) =>
			path.includes('mode=popular')
				? json(page(['9'], null, C, 'popular'))
				: path.includes('cursor=')
					? json(page(['3'], null, A, 'ranked'))
					: json(page(['1', '2'], `${A}.2`, A, 'ranked'))
		);
		const reels = new ReelsFeed(yes);
		await reels.more();
		await reels.more();
		expect(reels.items.map((r) => [r.post.id, r.requestId])).toEqual([
			['1', A],
			['2', A],
			['3', A]
		]);
		reels.switchTo('popular');
		await settle();
		expect(reels.items.map((r) => [r.post.id, r.requestId])).toEqual([['9', C]]);
	});

	it('starts again in the chosen mode with no old cursor or served mode', async () => {
		const calls = server((path) =>
			path.includes('mode=popular')
				? json(page(['9'], `${C}.1`, C, 'popular'))
				: json(page(['1', '2'], `${A}.2`, A, 'ranked'))
		);
		const reels = new ReelsFeed(yes);
		await reels.more();
		reels.switchTo('popular');
		expect(reels.items).toEqual([]);
		await settle();
		expect(calls).toEqual(['/feed/reels?limit=10', '/feed/reels?limit=10&mode=popular']);
		expect(reelIds(reels)).toEqual(['9']);
		expect(reels.served).toBe('popular');
		await reels.more();
		expect(calls.at(-1)).toBe(`/feed/reels?limit=10&mode=popular&cursor=${C}.1`);
	});

	it('drops a page of the old mode that arrives after the switch', async () => {
		const late = deferred<Response>();
		server((path) =>
			path === '/feed/reels?limit=10' ? late.promise : json(page(['9'], null, C, 'popular'))
		);
		const reels = new ReelsFeed(yes);
		const first = reels.more();
		reels.switchTo('popular');
		late.resolve(json(page(['1', '2'], `${A}.2`, A, 'ranked')));
		await first;
		await settle();
		expect(reelIds(reels)).toEqual(['9']);
		expect(reels.served).toBe('popular');
	});
});

describe('choosing the mode a surface fell back to', () => {
	it('saves it when the server holds another, without starting the list again', async () => {
		const bodies: unknown[] = [];
		const choice = new ModeChoice('home', '1', 'ranked', async (body) => {
			bodies.push(body);
			return {} as never;
		});
		choice.refused = true;
		expect(choice.pick('chronological', 'chronological')).toBe(false);
		await choice.save.settled();
		expect(bodies).toEqual([{ settings: { feed_mode_default: 'chronological' } }]);
		expect(choice.refused).toBe(false);
		expect(choice.pick('chronological', 'chronological')).toBe(false);
		await choice.save.settled();
		expect(bodies).toHaveLength(1);
		expect(choice.pick('ranked', 'chronological')).toBe(true);
	});

	it('says a failed save and a refused ranked page truthfully', async () => {
		const choice = new ModeChoice('reels', '1', 'ranked', async () => {
			throw new ApiFailure('unavailable', 503, 'down');
		});
		choice.pick('popular', 'ranked');
		await choice.save.settled();
		expect(choice.notice).toMatchObject({ text: 'Your choice was not saved.', retry: true });
		choice.dismiss();
		expect(choice.notice).toBeNull();
		choice.refused = true;
		expect(choice.notice).toEqual({
			text: 'Ranked is not available right now.',
			detail: 'Reels shows Popular.'
		});
		const home = new ModeChoice('home', '1', 'ranked');
		home.refused = true;
		expect(home.notice?.detail).toBe('Your feed shows Newest first.');
	});
});
