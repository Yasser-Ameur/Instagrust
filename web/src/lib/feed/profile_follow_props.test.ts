// What the profile page hands its follow button, rendered on the server with the page's real code
// and the button replaced by one that records its props (DESIGN 6.5, DECISIONS Revision 24).
import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';

const props: Record<string, unknown>[] = [];

vi.mock('#lib/api/client.ts', async (actual) => ({
	...(await actual<typeof import('#lib/api/client.ts')>()),
	api: async () => ({ items: [], next_cursor: null })
}));

vi.mock('$app/state', () => ({
	page: { params: { username: 'ada' }, url: new URL('http://localhost/u/ada') }
}));

vi.mock('#lib/components/FollowButton.svelte', () => ({
	default: (_renderer: unknown, p: Record<string, unknown>) => void props.push(p)
}));

const { setMe } = await import('#lib/auth/session.svelte.ts');
const { gridFor } = await import('./profile_grid.ts');
const { keepGrid } = await import('./kept_grid.ts');
const { OwnTiles } = await import('./own_tiles.svelte.ts');
const { user } = await import('./test-support.ts');
const { default: ProfilePageView } = await import('../../routes/(app)/u/[username]/+page.svelte');

// The profile of user 2 as its follower sees it.
const followed = (isPrivate: boolean) => ({
	user: { ...user('2', 'ada'), is_private: isPrivate },
	bio: '',
	post_count: 0,
	follower_count: 4,
	following_count: 0,
	relationship: { following: 'following' as const, followed_by: false, muting: false },
	can_view_posts: true
});

const buttonFor = (profile: ReturnType<typeof followed>) => {
	props.length = 0;
	setMe({ user: user('1', 'me') } as never);
	keepGrid({
		name: 'ada',
		viewer: '1',
		profile,
		store: gridFor('2'),
		spacer: 0,
		tiles: new OwnTiles()
	});
	void render(ProfilePageView, { props: {} }).body;
	expect(props).toHaveLength(1);
	return props[0];
};

describe('the follow button of a profile', () => {
	it('shows nothing ahead of the server on a private account', () => {
		expect(buttonFor(followed(true))).toMatchObject({ userId: '2', optimistic: false });
	});

	it("shows a tap's outcome at once on a public account", () => {
		expect(buttonFor(followed(false))).toMatchObject({ userId: '2', optimistic: true });
	});
});
