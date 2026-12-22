// The way back to the home feed: the feed is kept in memory across navigations, and the page that
// mounts again must render every kept post in its first render, before paint, so the post that
// was on top is there to be put back on top. Mounting it a step per frame left only two cards,
// and the place was lost (back to post 50 landed on post 2).
import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { feedServer } from './test-support.ts';

const server = feedServer(200);

vi.mock('#lib/api/client.ts', async (actual) => ({
	...(await actual<typeof import('#lib/api/client.ts')>()),
	api: (_method: string, path: string, _body: unknown, init?: { signal?: AbortSignal }) => {
		const cursor = /cursor=([^&]+)/.exec(path)?.[1];
		return server.fetchPage(
			cursor ? decodeURIComponent(cursor) : null,
			init?.signal ?? new AbortController().signal
		);
	}
}));

vi.mock('$app/state', () => ({
	page: { params: { username: 'ada' }, url: new URL('http://localhost/u/ada') }
}));

const { setMe } = await import('#lib/auth/session.svelte.ts');
const { homeFeed } = await import('./home.ts');
const { gridFor } = await import('./profile_grid.ts');
const { keepGrid } = await import('./kept_grid.ts');
const { OwnTiles } = await import('./own_tiles.svelte.ts');
const { user } = await import('./test-support.ts');
const { default: HomePage } = await import('../../routes/(app)/+page.svelte');
const { default: ProfilePage } = await import('../../routes/(app)/u/[username]/+page.svelte');

const ids = (html: string) => [...html.matchAll(/data-entry="([^"]+)"/g)].map((m) => m[1]);

describe('home feed mounted again with a kept snapshot', () => {
	it('renders every kept post at once, the anchor among them', async () => {
		setMe(null);
		const feed = homeFeed('');
		await feed.loadMore();
		await feed.loadMore();
		await feed.loadMore();
		const kept = feed.snapshot.entries.map((e) => e.post.id);
		expect(kept.length).toBe(60);
		expect(ids(render(HomePage, { props: {} }).body)).toEqual(kept);
	});

	it('renders first only the window kept around the anchor, below a spacer of the height above it', () => {
		const feed = homeFeed('');
		const kept = feed.snapshot.entries.map((e) => e.post.id);
		// Left with post 50 on top: the window started 4 posts above it, 9000 px below the first post.
		feed.saveWindow({ id: kept[46], offset: 9000 });
		const html = render(HomePage, { props: {} }).body;
		const shown = ids(html);
		expect(shown[0]).toBe(kept[46]);
		expect(shown).toContain(kept[50]);
		expect(shown.length).toBeLessThanOrEqual(12);
		expect(html).toMatch(/<ol class="feed[^"]*"[^>]*padding-block-start: 9000px/);
	});
});

describe('profile mounted again with its grid kept', () => {
	it('renders the profile and every kept tile at once, the anchor among them', async () => {
		const store = gridFor('1');
		for (let i = 0; i < 7; i++) await store.loadMore();
		const kept = store.snapshot.entries.map((e) => e.post.id);
		expect(kept.length).toBe(140);
		const profile = {
			user: user('1', 'ada'),
			bio: '',
			post_count: 200,
			follower_count: 3,
			following_count: 4,
			relationship: null,
			can_view_posts: true
		};
		setMe({ user: user('1', 'ada') } as never);
		keepGrid({ name: 'ada', viewer: '1', profile, store, spacer: 0, tiles: new OwnTiles() });
		const html = render(ProfilePage, { props: {} }).body;
		expect(html).toContain('id="profile-name"');
		expect(ids(html)).toEqual(kept);
	});

	it('renders first only the rows kept around the anchor tile', () => {
		const store = gridFor('1');
		return (async () => {
			for (let i = 0; i < 7; i++) await store.loadMore();
			const kept = store.snapshot.entries.map((e) => e.post.id);
			const profile = {
				user: user('1', 'ada'),
				bio: '',
				post_count: 200,
				follower_count: 3,
				following_count: 4,
				relationship: null,
				can_view_posts: true
			};
			// Left with tile 100 on top: the window starts on the row 12 tiles above it.
			store.saveWindow({ id: kept[87], offset: 4000 });
			setMe({ user: user('1', 'ada') } as never);
			keepGrid({ name: 'ada', viewer: '1', profile, store, spacer: 0, tiles: new OwnTiles() });
			const html = render(ProfilePage, { props: {} }).body;
			const shown = ids(html);
			expect(shown[0]).toBe(kept[87]);
			expect(shown).toContain(kept[100]);
			expect(shown.length).toBeLessThanOrEqual(48);
			expect(html).toMatch(/<ul class="grid[^"]*"[^>]*padding-block-start: 4000px/);
		})();
	});
});
