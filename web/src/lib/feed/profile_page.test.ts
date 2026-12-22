// The profile page's own state, rendered on the server with the page's real code (DESIGN 6.5).
import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { ProfilePage } from '#lib/api/types.ts';

let answer: ProfilePage = { items: [], next_cursor: null };
// Every request the code sends, as "METHOD path".
const sent: string[] = [];
// The abort signal each request was sent with, by "METHOD path".
const signals = new Map<string, AbortSignal | undefined>();

vi.mock('#lib/api/client.ts', async (actual) => ({
	...(await actual<typeof import('#lib/api/client.ts')>()),
	api: async (method: string, path: string, _body?: unknown, opts?: { signal?: AbortSignal }) => {
		sent.push(`${method} ${path}`);
		signals.set(`${method} ${path}`, opts?.signal);
		return answer;
	}
}));

vi.mock('$app/state', () => ({
	page: { params: { username: 'ada' }, url: new URL('http://localhost/u/ada') }
}));

const { setMe } = await import('#lib/auth/session.svelte.ts');
const { gridFor } = await import('./profile_grid.ts');
const { keepGrid } = await import('./kept_grid.ts');
const { OwnTiles } = await import('./own_tiles.svelte.ts');
const { post, user } = await import('./test-support.ts');
const { default: ProfilePageView } = await import('../../routes/(app)/u/[username]/+page.svelte');

const own = {
	user: user('1', 'ada'),
	bio: '',
	post_count: 2,
	follower_count: 0,
	following_count: 0,
	relationship: null,
	can_view_posts: true
};

describe('a kept grid on the way back', () => {
	it('no longer speaks to the page that kept it once that page is gone', async () => {
		answer = { items: [post('3')], next_cursor: null };
		const store = gridFor('1');
		await store.loadMore();
		const stale = vi.fn();
		store.onUnpublished = stale;
		setMe({ user: user('1', 'ada') } as never);
		let reads = 0;
		store.readTiles = async () => void reads++;
		keepGrid({ name: 'ada', viewer: '1', profile: own, store, spacer: 0, tiles: new OwnTiles() });
		expect(render(ProfilePageView, { props: {} }).body).toContain('id="profile-name"');
		// No unpublished tile was kept: nothing is read again.
		expect(reads).toBe(0);
		// The page that came back took the grid over, and let it go when it was destroyed.
		expect(store.onUnpublished).toBeNull();
		await store.refresh();
		expect(stale).not.toHaveBeenCalled();
	});
});

describe('the page that comes back to a kept grid', () => {
	it("hears the grid's first pages with its own tiles while it is mounted", async () => {
		answer = { items: [post('3')], next_cursor: null };
		const store = gridFor('1');
		await store.loadMore();
		// Every listener the page sets on the grid, in order.
		const set: unknown[] = [];
		let current: typeof store.onUnpublished = null;
		Object.defineProperty(store, 'onUnpublished', {
			get: () => current,
			set: (fn) => {
				set.push(fn);
				current = fn;
			}
		});
		const failed = { ...post('8'), state: 'failed' as const, published_at: null };
		const tiles = new OwnTiles([failed]);
		let reads = 0;
		store.readTiles = async () => void reads++;
		setMe({ user: user('1', 'ada') } as never);
		keepGrid({ name: 'ada', viewer: '1', profile: own, store, spacer: 0, tiles });
		// The server render runs when its body is read.
		expect(render(ProfilePageView, { props: {} }).body).toContain('data-entry="8"');
		// With an unpublished tile kept, the page read the first page again once.
		expect(reads).toBe(1);
		// Mounted, the page listened; destroyed, it stopped.
		expect(set.length).toBe(2);
		expect(set[1]).toBeNull();
		// While it listened, a first page that names a new processing post reached its tiles.
		current = set[0] as typeof current;
		const waiting = { ...post('9'), state: 'processing' as const, published_at: null };
		answer = { items: [post('3')], next_cursor: null, unpublished: [waiting, failed] };
		await store.refresh();
		expect(tiles.posts.map((p) => p.id)).toEqual(['9', '8']);
	});
});

describe('a tile that leaves the list without its post on the first page', () => {
	it('has its post asked for at once, before the watch checks again', async () => {
		answer = { items: [post('3')], next_cursor: null };
		const store = gridFor('1');
		await store.loadMore();
		let current: typeof store.onUnpublished = null;
		const set: unknown[] = [];
		Object.defineProperty(store, 'onUnpublished', {
			get: () => current,
			set: (fn) => {
				set.push(fn);
				current = fn;
			}
		});
		store.readTiles = async () => {};
		const failed = { ...post('8'), state: 'failed' as const, published_at: null };
		const processing = { ...post('9'), state: 'processing' as const, published_at: null };
		setMe({ user: user('1', 'ada') } as never);
		keepGrid({
			name: 'ada',
			viewer: '1',
			profile: own,
			store,
			spacer: 0,
			tiles: new OwnTiles([processing, failed])
		});
		expect(render(ProfilePageView, { props: {} }).body).toContain('data-entry="9"');
		current = set[0] as typeof current;
		// 9 published beyond the first page: the list leaves it out and the page does not hold it.
		answer = { items: [post('3')], next_cursor: null, unpublished: [failed] };
		sent.length = 0;
		await store.refresh();
		expect(sent).toContain('GET /posts/9');
		// The ask can be aborted, so a hung one is asked for again (ASK_ABORT_MS).
		expect(signals.get('GET /posts/9')).toBeInstanceOf(AbortSignal);
	});
});

describe('a private profile the viewer does not follow', () => {
	const closed = {
		...own,
		user: { ...user('2', 'ada'), is_private: true },
		relationship: { following: 'none' as const, followed_by: false, muting: false },
		can_view_posts: false
	};

	const html = (profile: typeof closed) => {
		setMe({ user: user('1', 'me') } as never);
		keepGrid({
			name: 'ada',
			viewer: '1',
			profile,
			store: gridFor('2'),
			spacer: 0,
			tiles: new OwnTiles()
		});
		return render(ProfilePageView, { props: {} }).body;
	};

	it('offers Follow, which asks, and says why the posts are closed', () => {
		const page = html(closed);
		expect(page).toMatch(/aria-label="Follow ada"/);
		expect(page).toContain("Only approved followers can see this user's posts.");
	});

	it('no longer says that follow requests are not available', () => {
		expect(html(closed)).not.toContain('Follow requests are not available yet.');
	});

	it('shows Requested for a request that waits', () => {
		const waiting = html({
			...closed,
			relationship: { ...closed.relationship, following: 'requested' as never }
		});
		expect(waiting).toMatch(/aria-label="Requested ada"/);
	});

	it('keeps the button for a follower, who may unfollow', () => {
		const page = html({
			...closed,
			relationship: { ...closed.relationship, following: 'following' as never },
			can_view_posts: true
		});
		expect(page).toMatch(/aria-pressed="true"|>\s*Following\s*</);
		expect(page).not.toContain('Follow requests are not available yet.');
	});
});

describe('the own profile with processing and failed posts', () => {
	it('shows them as the first cells of the one grid of posts', async () => {
		answer = { items: [post('3')], next_cursor: null };
		const store = gridFor('1');
		await store.loadMore();
		const failed = { ...post('8'), state: 'failed' as const, published_at: null };
		setMe({ user: user('1', 'ada') } as never);
		keepGrid({
			name: 'ada',
			viewer: '1',
			profile: own,
			store,
			spacer: 0,
			tiles: new OwnTiles([failed])
		});
		const html = render(ProfilePageView, { props: {} }).body;
		expect(html.match(/<ul class="grid/g)).toHaveLength(1);
		expect([...html.matchAll(/data-entry="(\d+)"/g)].map((m) => m[1])).toEqual(['8', '3']);
	});
});

type ProfileLike = Omit<typeof own, 'relationship'> & {
	relationship: { following: never | 'none'; followed_by: boolean; muting: boolean } | null;
};

describe('the profile header in each of its states', () => {
	const show = (profile: ProfileLike, viewer: string, store = gridFor(profile.user.id)) => {
		setMe({ user: user(viewer, viewer === '1' ? 'ada' : 'me') } as never);
		keepGrid({
			name: profile.user.username,
			viewer,
			profile,
			store,
			spacer: 0,
			tiles: new OwnTiles()
		});
		return render(ProfilePageView, { props: {} }).body;
	};

	it('the own profile offers Edit profile and the settings, and no Follow', () => {
		const page = show({ ...own, post_count: 3, follower_count: 1200, following_count: 4 }, '1');
		expect(page).toContain('Edit profile');
		expect(page).not.toMatch(/aria-label="Follow ada"/);
		// Counts are bold numbers with their words under them.
		expect(page).toMatch(/<strong[^>]*>3<\/strong>/);
		expect(page).toMatch(/posts/);
		expect(page).toMatch(/followers/);
		expect(page).toMatch(/following/);
	});

	it("another person's followed profile shows Following and a menu with a name", () => {
		const page = show(
			{
				...own,
				user: user('2', 'ada'),
				relationship: { following: 'following' as never, followed_by: false, muting: false }
			},
			'1'
		);
		expect(page).toMatch(/Following/);
		expect(page).toContain('More actions for ada');
	});

	it('a private profile that is not followed says so, with no grid', () => {
		const page = show(
			{
				...own,
				user: { ...user('2', 'ada'), is_private: true },
				relationship: { following: 'none' as const, followed_by: false, muting: false },
				can_view_posts: false
			},
			'1'
		);
		expect(page).toContain('This account is private');
		expect(page).not.toContain('data-entry');
	});

	it('an empty profile says there is nothing yet, and offers the first photo to its owner', async () => {
		answer = { items: [], next_cursor: null };
		const store = gridFor('1');
		await store.loadMore();
		const page = show({ ...own, post_count: 0 }, '1', store);
		expect(page).toContain('No posts yet');
		expect(page).toContain('href="/new"');
	});
});
