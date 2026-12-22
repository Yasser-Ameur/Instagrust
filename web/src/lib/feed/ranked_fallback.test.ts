// The server answers a request that named ranked with the plain feed (200, mode chronological on
// home, popular on reels) when ranking cannot be done now. That is a fallback, never an error to
// the person: the plain feed is shown, one quiet line says so the first time in a session, and
// nothing is asked again. A server that does not offer ranked at all keeps answering 422, which
// ranked_availability.test.ts covers.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { endStart } from '#lib/start_data.ts';
import { homeFeed, homeServed, switchHomeMode, takeFellBack, takeRefused } from './home.ts';
import { forgetHomeFeed } from './home_slot.ts';
import { ModeChoice } from './mode_choice.svelte.ts';
import { ReelsFeed } from './reels.svelte.ts';
import { feedPage as page, flush, json, stubServer as server } from './test-support.ts';

const A = 'a'.repeat(32);
const C = 'c'.repeat(32);
const yes = () => Promise.resolve(true);
const ids = (feed: ReturnType<typeof homeFeed>) => feed.snapshot.entries.map((e) => e.post.id);

async function settle(): Promise<void> {
	for (let i = 0; i < 5; i++) {
		await flush();
		await new Promise((r) => setTimeout(r, 0));
	}
}

afterEach(() => {
	forgetHomeFeed();
	endStart();
	vi.unstubAllGlobals();
});

describe('home asked for ranked and answered with the plain feed', () => {
	it('shows the feed, asks once, and later pages name the mode served', async () => {
		const calls = server((path) =>
			path === '/feed/home?mode=ranked'
				? json(page(['9', '8'], '8', C, 'chronological'))
				: json(page(['7'], null, C, 'chronological'))
		);
		const feed = homeFeed('1', yes);
		switchHomeMode('ranked');
		await feed.loadMore();
		await settle();
		expect(feed.snapshot.status).not.toBe('error');
		expect(ids(feed)).toEqual(['9', '8']);
		expect(homeServed()).toBe('chronological');
		expect(calls).toEqual(['/feed/home?mode=ranked']);
		expect(takeRefused()).toBe(false);
		expect(takeFellBack()).toBe(true);
		expect(takeFellBack()).toBe(false);
		await feed.loadMore();
		expect(calls.at(-1)).toBe('/feed/home?mode=chronological&cursor=8');
		expect(ids(feed)).toEqual(['9', '8', '7']);
	});

	it('still treats a later ranked page answered as plain as a broken answer', async () => {
		server((path) =>
			path === '/feed/home'
				? json(page(['1', '2'], `${A}.2`, A, 'ranked'))
				: json(page(['9'], null, C, 'chronological'))
		);
		const feed = homeFeed('1', yes);
		await feed.loadMore();
		await feed.loadMore();
		expect(feed.snapshot.status).toBe('error');
	});
});

describe('reels asked for ranked and answered with popular', () => {
	it('shows the list, asks once, and says it through onFallback', async () => {
		const calls = server(() => json(page(['9', '8'], null, C, 'popular')));
		const refused: boolean[] = [];
		const fell: boolean[] = [];
		const reels = new ReelsFeed(
			yes,
			() => refused.push(true),
			undefined,
			() => fell.push(true)
		);
		reels.switchTo('ranked');
		await settle();
		expect(reels.failure).toBeNull();
		expect(reels.items.map((r) => r.post.id)).toEqual(['9', '8']);
		expect(reels.served).toBe('popular');
		expect(calls).toEqual(['/feed/reels?limit=10&mode=ranked']);
		expect(refused).toEqual([]);
		expect(fell).toEqual([true]);
	});

	it('still treats a later ranked page answered as popular as a broken answer', async () => {
		server((path) =>
			path === '/feed/reels?limit=10'
				? json(page(['1', '2'], `${A}.2`, A, 'ranked'))
				: json(page(['9'], null, C, 'popular'))
		);
		const reels = new ReelsFeed(yes);
		await reels.more();
		await reels.more();
		expect(reels.failure).toBeInstanceOf(ApiFailure);
	});
});

describe('the line about the fallback', () => {
	it('is said the first time and not again in the same session', () => {
		const choice = new ModeChoice('home', '1', 'ranked');
		expect(choice.notice).toBeNull();
		choice.fallback();
		expect(choice.notice?.text).toBe('Ranked is not available right now.');
		expect(choice.notice?.detail).toBe('Your feed shows Newest first.');
		choice.dismiss();
		choice.fallback();
		expect(choice.notice).toBeNull();
	});

	it('names Popular on reels', () => {
		const choice = new ModeChoice('reels', '1', 'ranked');
		choice.fallback();
		expect(choice.notice?.detail).toBe('Reels shows Popular.');
	});
});
