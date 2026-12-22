// The feed mode switch (PRD R26, DESIGN 4.4.3, 4.7.3): the switch shows on home (Ranked, Newest
// first) and on reels (Ranked, Popular) with a link to the feed explanation in the terms; a
// switch empties the feed and starts it again in the new mode with no page or cursor of the old
// one; each card keeps the request id of its own page; the choice is saved with PATCH /me, and a
// failed save is never shown as saved.
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { ApiFailure } from '#lib/api/client.ts';
import type { Me } from '#lib/api/types.ts';
import ModeSwitch from '#lib/components/ModeSwitch.svelte';
import { endStart, settleStart } from '#lib/start_data.ts';
import { homeFeed, homeServed, switchHomeMode, takeRefused } from './home.ts';
import { forgetHomeFeed } from './home_slot.ts';
import { ModeSave, TERMS_FEED_HREF } from './modes.ts';
import {
	deferred,
	feedPage as page,
	flush,
	json,
	stubServer as server,
	user
} from './test-support.ts';
import { feedMessage } from './messages.ts';

function me(minor = false): Me {
	return {
		user: user('1', 'ada'),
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

// Ranked is served to this adult (an adult, and GET /meta says ranked_enabled).
const yes = () => Promise.resolve(true);

afterEach(() => {
	forgetHomeFeed();
	endStart();
	vi.unstubAllGlobals();
});

describe('the switch as it renders', () => {
	it('offers Ranked and Newest first on home, the shown mode checked, with the terms link', () => {
		const html = render(ModeSwitch, {
			props: { surface: 'home', mode: 'chronological', ranked: true, onchoose: () => {} }
		}).body;
		expect(html).toMatch(/<fieldset[\s\S]*<legend[^>]*>Feed order<\/legend>/);
		const radios = [...html.matchAll(/<input[^>]*type="radio"[^>]*>/g)].map((m) => m[0]);
		expect(radios).toHaveLength(2);
		expect(radios[0]).toMatch(/value="ranked"/);
		expect(radios[0]).not.toMatch(/checked/);
		expect(radios[1]).toMatch(/value="chronological"/);
		expect(radios[1]).toMatch(/checked/);
		expect(html).toContain('Ranked');
		expect(html).toContain('Newest first');
		expect(html).toContain(`href="${TERMS_FEED_HREF}"`);
		// The link is an icon; its words are its accessible name.
		expect(html).toMatch(/<a[^>]*class="how[^"]*"[^>]*>[\s\S]*>How feeds work<\/span>\s*<\/a>/);
	});

	it('offers Ranked and Popular on reels', () => {
		const html = render(ModeSwitch, {
			props: { surface: 'reels', mode: 'ranked', ranked: true, onchoose: () => {} }
		}).body;
		expect(html).toMatch(/<legend[^>]*>Reels order<\/legend>/);
		const radios = [...html.matchAll(/<input[^>]*type="radio"[^>]*>/g)].map((m) => m[0]);
		expect(radios.map((r) => /value="(\w+)"/.exec(r)?.[1])).toEqual(['ranked', 'popular']);
		expect(radios[0]).toMatch(/checked/);
		expect(html).toContain('Popular');
	});

	it('shows a notice with Try again when one is given', () => {
		const html = render(ModeSwitch, {
			props: {
				surface: 'home',
				mode: 'ranked',
				ranked: true,
				onchoose: () => {},
				notice: { text: 'Your choice was not saved.', detail: 'Try later.', retry: true }
			}
		}).body;
		expect(html).toMatch(/role="alert"[\s\S]*Your choice was not saved\./);
		expect(html).toMatch(/<button[^>]*>Try again<\/button>/);
	});
});

describe('the home feed across a switch', () => {
	it('asks the server default first, then pages in the mode the server served', async () => {
		settleStart('1');
		const calls = server((path) =>
			json(
				path.includes('cursor=')
					? page(['3'], null, 'b'.repeat(32), 'ranked')
					: page(['1', '2'], 'c1', 'a'.repeat(32), 'ranked')
			)
		);
		const feed = homeFeed('1', yes);
		await feed.loadMore();
		expect(homeServed()).toBe('ranked');
		await feed.loadMore();
		expect(calls).toEqual(['/feed/home', '/feed/home?mode=ranked&cursor=c1']);
		// Each card keeps the request id of the page it came in.
		expect(feed.snapshot.entries.map((e) => [e.post.id, e.requestId, e.position])).toEqual([
			['1', 'a'.repeat(32), 0],
			['2', 'a'.repeat(32), 1],
			['3', 'b'.repeat(32), 0]
		]);
	});

	it('empties the feed on a switch and starts again in the new mode, with no old cursor', async () => {
		const calls = server((path) =>
			json(
				path.startsWith('/feed/home?mode=chronological')
					? page(['9', '8'], '8', 'c'.repeat(32), 'chronological')
					: page(['1', '2'], 'r.20', 'a'.repeat(32), 'ranked')
			)
		);
		const feed = homeFeed('1', yes);
		await feed.loadMore();
		expect(feed.snapshot.entries).toHaveLength(2);
		switchHomeMode('chronological');
		expect(feed.snapshot.loaded).toBe(false);
		expect(feed.snapshot.entries).toEqual([]);
		expect(feed.snapshot.hasEarlier).toBe(false);
		expect(feed.snapshot.ended).toBe(false);
		await feed.loadMore();
		expect(calls).toEqual(['/feed/home', '/feed/home?mode=chronological']);
		expect(feed.snapshot.entries.map((e) => [e.post.id, e.requestId])).toEqual([
			['9', 'c'.repeat(32)],
			['8', 'c'.repeat(32)]
		]);
		await feed.loadMore();
		expect(calls.at(-1)).toBe('/feed/home?mode=chronological&cursor=8');
	});

	it('drops a page of the old mode that arrives after the switch', async () => {
		const late = deferred<Response>();
		const calls = server((path) =>
			path === '/feed/home'
				? late.promise
				: json(page(['9'], null, 'c'.repeat(32), 'chronological'))
		);
		const feed = homeFeed('1', yes);
		const first = feed.loadMore();
		switchHomeMode('chronological');
		late.resolve(json(page(['1', '2'], 'r.20', 'a'.repeat(32), 'ranked')));
		await first;
		await flush();
		expect(feed.snapshot.entries).toEqual([]);
		await feed.loadMore();
		expect(feed.snapshot.entries.map((e) => e.post.id)).toEqual(['9']);
		expect(homeServed()).toBe('chronological');
		expect(calls).toEqual(['/feed/home', '/feed/home?mode=chronological']);
	});

	it('falls back to Newest first when the server refuses ranked, and says so once', async () => {
		const calls = server((path) =>
			path.includes('mode=ranked')
				? json({ error: { code: 'validation_failed', message: 'ranked mode is turned off' } }, 422)
				: json(page(['9'], null, 'c'.repeat(32), 'chronological'))
		);
		const feed = homeFeed('1', yes);
		switchHomeMode('ranked');
		await feed.loadMore();
		await flush();
		expect(calls).toEqual(['/feed/home?mode=ranked', '/feed/home?mode=chronological']);
		expect(feed.snapshot.entries.map((e) => e.post.id)).toEqual(['9']);
		expect(homeServed()).toBe('chronological');
		expect(takeRefused()).toBe(true);
		expect(takeRefused()).toBe(false);
	});

	it('tells the truth on a 429 and keeps the mode for the retry', async () => {
		let limited = true;
		const calls = server(() =>
			limited
				? json({ error: { code: 'rate_limited', message: 'slow down' } }, 429, {
						'Retry-After': '7'
					})
				: json(page(['9'], null, 'c'.repeat(32), 'chronological'))
		);
		const feed = homeFeed('1');
		switchHomeMode('chronological');
		await feed.loadMore();
		expect(feed.snapshot.status).toBe('waiting');
		expect(feedMessage('feed', feed.snapshot.failure)).toMatch(/7 seconds/);
		limited = false;
		await feed.retry();
		expect(calls).toEqual(['/feed/home?mode=chronological', '/feed/home?mode=chronological']);
		expect(feed.snapshot.entries.map((e) => e.post.id)).toEqual(['9']);
	});
});

describe('saving the choice', () => {
	it('sends the surface field of PATCH /me and reports the account the server answered', async () => {
		const bodies: unknown[] = [];
		const saved: Me[] = [];
		const s = new ModeSave(
			'home',
			'ranked',
			async (body) => {
				bodies.push(body);
				return { ...me(), settings: { ...me().settings, feed_mode_default: 'chronological' } };
			},
			(m) => saved.push(m)
		);
		s.choose('chronological');
		expect(s.state).toBe('saving');
		await s.settled();
		expect(bodies).toEqual([{ settings: { feed_mode_default: 'chronological' } }]);
		expect(s.state).toBe('saved');
		expect(saved.map((m) => m.settings.feed_mode_default)).toEqual(['chronological']);

		const r = new ModeSave('reels', 'ranked', async (body) => {
			bodies.push(body);
			return me();
		});
		r.choose('popular');
		await r.settled();
		expect(bodies.at(-1)).toEqual({ settings: { reels_mode_default: 'popular' } });
	});

	it('never shows a failed save as saved', async () => {
		const saved: Me[] = [];
		const s = new ModeSave(
			'home',
			'ranked',
			async () => {
				throw new ApiFailure('unavailable', 503, 'down');
			},
			(m) => saved.push(m)
		);
		s.choose('chronological');
		await s.settled();
		expect(s.state).toBe('failed');
		expect(s.failure?.status).toBe(503);
		expect(s.confirmed).toBe('ranked');
		expect(saved).toEqual([]);
	});

	it('sends one request at a time and ends on the last choice', async () => {
		const answers: ReturnType<typeof deferred<Me>>[] = [];
		const bodies: unknown[] = [];
		const s = new ModeSave('home', 'ranked', (body) => {
			bodies.push(body);
			const d = deferred<Me>();
			answers.push(d);
			return d.promise;
		});
		s.choose('chronological');
		s.choose('ranked');
		s.choose('chronological');
		expect(bodies).toHaveLength(1);
		answers[0].resolve(me());
		await flush();
		// The server holds what was last chosen: nothing more is sent.
		expect(bodies).toHaveLength(1);
		await s.settled();
		expect(s.state).toBe('saved');
		expect(s.confirmed).toBe('chronological');
		s.choose('ranked');
		s.choose('chronological');
		s.choose('ranked');
		expect(bodies).toHaveLength(2);
		answers[1].resolve(me());
		await flush();
		expect(bodies).toEqual([
			{ settings: { feed_mode_default: 'chronological' } },
			{ settings: { feed_mode_default: 'ranked' } }
		]);
		await s.settled();
		expect(s.confirmed).toBe('ranked');
	});

	it('tries the last choice again after a failure', async () => {
		let fail = true;
		const bodies: unknown[] = [];
		const s = new ModeSave('reels', 'ranked', async (body) => {
			bodies.push(body);
			if (fail) throw new ApiFailure('rate_limited', 429, 'slow', 3);
			return me();
		});
		s.choose('popular');
		await s.settled();
		expect(s.state).toBe('failed');
		fail = false;
		s.retry();
		await s.settled();
		expect(s.state).toBe('saved');
		expect(s.confirmed).toBe('popular');
		expect(bodies).toHaveLength(2);
	});
});

describe('the control on the page', () => {
	const page = readFileSync(new URL('../../routes/(app)/+page.svelte', import.meta.url), 'utf8');
	const switchCss = readFileSync(
		new URL('../components/ModeSwitch.svelte', import.meta.url),
		'utf8'
	);

	it('sits in the band under the top bar, before the stories and the feed, and scrolls away', () => {
		expect(page.indexOf('<ModeSwitch')).toBeGreaterThan(page.indexOf('class="modes-row"'));
		expect(page.indexOf('<ModeSwitch')).toBeLessThan(page.indexOf('<StoriesStrip'));
		expect(page.indexOf('<StoriesStrip')).toBeLessThan(page.indexOf('<PostCard'));
		expect(switchCss).not.toMatch(/position:\s*sticky/);
	});

	it('leaves the tab order and the accessibility tree on a phone instead of sitting off screen', () => {
		const phone =
			/@media \(max-width: 767\.98px\) \{\s*\.modes-row :global\(\.modes\) \{([^}]*)\}/.exec(page);
		expect(phone, 'the phone rule of the mode row').not.toBeNull();
		expect(phone![1]).toMatch(/display:\s*none/);
		expect(phone![1]).not.toMatch(/position:\s*absolute|clip-path|inline-size:\s*1px/);
		// The menu beside the brand holds each mode and the link, so nothing is lost on a phone.
		expect(page).toMatch(
			/\{#each options as option[\s\S]*?<a href=\{TERMS_FEED_HREF\}>How feeds work<\/a>/
		);
	});

	it('is a pill 32 px tall with 44 px of hit area and no Refresh button beside it', () => {
		expect(switchCss).toMatch(/min-block-size: 28px/);
		expect(switchCss).toMatch(/\.modes \{[^}]*min-block-size: var\(--touch\)/);
		expect(switchCss).toMatch(/block-size: calc\(100% \+ 16px\)/);
		expect(page).not.toMatch(
			/>\s*\{refreshing \? 'Refreshing…' : fresh \? 'New posts' : 'Refresh'\}/
		);
		expect(page).not.toContain("'Refresh'");
	});

	it('refreshes by a pull down and by Home tapped again', () => {
		expect(page).toMatch(/watchPull\(\(\) => void onRefresh\(\)\)/);
		expect(page).toMatch(/onHomeTap\(\(\) => \{\s*toTop\(\);\s*void onRefresh\(\);/);
	});
});
