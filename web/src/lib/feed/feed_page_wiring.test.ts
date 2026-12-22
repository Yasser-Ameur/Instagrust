// What the home and reels pages hand their switch and their cards, rendered on the server with
// the pages' real code and those components replaced by ones that record their props: ranked is
// offered to an adult while GET /meta says ranked_enabled and never to a minor, a failed save
// reaches the switch as its notice, and each home card gets the request id of its own page.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';

const switches: Record<string, unknown>[] = [];
const cards: Record<string, unknown>[] = [];
const A = 'a'.repeat(32);
const B = 'b'.repeat(32);

vi.mock('#lib/api/client.ts', async (actual) => {
	const real = await actual<typeof import('#lib/api/client.ts')>();
	return {
		...real,
		api: async (method: string, path: string) => {
			if (path === '/meta') return { ranked_enabled: true };
			if (method === 'PATCH') throw new real.ApiFailure('unavailable', 503, 'down');
			if (path === '/feed/home') return page(['1', '2'], '2', A);
			if (path.startsWith('/feed/home?mode=chronological&cursor=2')) return page(['3'], null, B);
			throw new real.ApiFailure('not_found', 404, 'no route');
		}
	};
});

vi.mock('#lib/components/ModeSwitch.svelte', () => ({
	default: (_renderer: unknown, p: Record<string, unknown>) => void switches.push(p)
}));

vi.mock('#lib/components/PostCard.svelte', () => ({
	default: (_renderer: unknown, p: Record<string, unknown>) => void cards.push(p)
}));

const { post, user } = await import('./test-support.ts');
const { setMe } = await import('#lib/auth/session.svelte.ts');
const { loadMeta } = await import('#lib/meta.ts');
const { homeFeed } = await import('./home.ts');
const { modeChoice } = await import('./mode_choice.svelte.ts');
const { default: HomePage } = await import('../../routes/(app)/+page.svelte');
const { default: ReelsPage } = await import('../../routes/(app)/reels/+page.svelte');

function page(ids: string[], next: string | null, rid: string) {
	return {
		items: ids.map((id) => post(id)),
		next_cursor: next,
		request_id: rid,
		mode: 'chronological'
	};
}

function me(id: string, minor: boolean): Me {
	return {
		user: user(id),
		role: 'user',
		is_minor: minor,
		settings: {
			feed_mode_default: 'ranked',
			reels_mode_default: 'ranked',
			is_private: false,
			show_activity: true
		},
		bio: '',
		pending_deletion_at: null,
		has_password: true,
		security_events_since_last_seen: 0
	};
}

const PAGES = { home: HomePage, reels: ReelsPage } as const;

function switchOf(surface: keyof typeof PAGES): Record<string, unknown> {
	switches.length = 0;
	void render(PAGES[surface], { props: {} }).body;
	expect(switches).toHaveLength(1);
	return switches[0];
}

beforeEach(async () => {
	await loadMeta();
});

describe('the switch each feed page renders', () => {
	it('offers ranked to an adult while the server serves it', () => {
		setMe(me('1', false));
		expect(switchOf('home')).toMatchObject({ surface: 'home', ranked: true });
		expect(switchOf('reels')).toMatchObject({ surface: 'reels', ranked: true });
	});

	it('never offers ranked to a minor, whatever is stored', () => {
		setMe(me('2', true));
		expect(switchOf('home')).toMatchObject({ ranked: false, mode: 'chronological' });
		expect(switchOf('reels')).toMatchObject({ ranked: false, mode: 'popular' });
	});

	it('shows a failed save as not saved, with Try again', async () => {
		const adult = me('3', false);
		setMe(adult);
		for (const surface of ['home', 'reels'] as const) {
			const choice = modeChoice(surface, adult);
			choice.pick(surface === 'home' ? 'chronological' : 'popular', 'ranked');
			await choice.save.settled();
			expect(switchOf(surface).notice).toMatchObject({
				text: 'Your choice was not saved.',
				retry: true
			});
		}
	});
});

describe('the home cards', () => {
	it('each get the request id of the page they came in', async () => {
		setMe(me('4', false));
		const feed = homeFeed('4');
		await feed.loadMore();
		await feed.loadMore();
		cards.length = 0;
		void render(HomePage, { props: {} }).body;
		expect(cards.map((c) => [(c.post as { id: string }).id, c.requestId, c.position])).toEqual([
			['1', A, 0],
			['2', A, 1],
			['3', B, 0]
		]);
	});
});
