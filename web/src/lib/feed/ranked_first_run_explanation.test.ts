// The first run explanation (PRD R26): the first time an adult opens a feed, a plain explanation
// says that Ranked is the default for adults, what it uses and records, and how to switch. It is
// shown once per account, then never: the mark is kept in this browser's storage under the
// account's id, since GET /me carries no field for it.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';
import RankedIntro from '#lib/components/RankedIntro.svelte';
import { claimIntro, introDue, TERMS_FEED_HREF } from './modes.ts';
import { user } from './test-support.ts';

function me(id: string, minor = false): Me {
	return {
		user: user(id),
		role: 'user',
		is_minor: minor,
		settings: {
			feed_mode_default: minor ? 'chronological' : 'ranked',
			reels_mode_default: minor ? 'popular' : 'ranked',
			is_private: minor,
			show_activity: !minor
		},
		bio: '',
		pending_deletion_at: null,
		has_password: true,
		security_events_since_last_seen: 0
	};
}

function memoryStorage(): Pick<Storage, 'getItem' | 'setItem'> & { keys: () => string[] } {
	const map = new Map<string, string>();
	return {
		getItem: (k) => map.get(k) ?? null,
		setItem: (k, v) => void map.set(k, v),
		keys: () => [...map.keys()]
	};
}

describe('the first run explanation', () => {
	it('is shown once to an adult, then never, across reloads of the same storage', () => {
		const storage = memoryStorage();
		// Asking whether it is due marks nothing: a page whose explanation did not load shows it later.
		expect(introDue(me('7'), 'ranked', storage)).toBe(true);
		expect(introDue(me('7'), 'ranked', storage)).toBe(true);
		expect(claimIntro(me('7'), 'ranked', storage)).toBe(true);
		expect(introDue(me('7'), 'ranked', storage)).toBe(false);
		expect(claimIntro(me('7'), 'ranked', storage)).toBe(false);
		// A reload is a new module with the same storage.
		expect(claimIntro(me('7'), 'ranked', memoryStorage())).toBe(true);
		expect(claimIntro(me('7'), 'ranked', storage)).toBe(false);
		expect(storage.keys()).toEqual(['ranked-intro-seen:7']);
	});

	it('is kept per account', () => {
		const storage = memoryStorage();
		expect(claimIntro(me('7'), 'ranked', storage)).toBe(true);
		expect(claimIntro(me('8'), 'ranked', storage)).toBe(true);
		expect(claimIntro(me('8'), 'ranked', storage)).toBe(false);
	});

	it('is never shown to a minor, nor without an account', () => {
		const storage = memoryStorage();
		expect(claimIntro(me('9', true), 'ranked', storage)).toBe(false);
		expect(claimIntro(null, 'ranked', storage)).toBe(false);
		expect(storage.keys()).toEqual([]);
	});

	it('waits for a page served ranked, and a page served otherwise spends nothing', () => {
		const storage = memoryStorage();
		expect(introDue(me('12'), 'chronological', storage)).toBe(false);
		expect(claimIntro(me('12'), 'chronological', storage)).toBe(false);
		expect(claimIntro(me('12'), 'popular', storage)).toBe(false);
		expect(claimIntro(me('12'), null, storage)).toBe(false);
		expect(storage.keys()).toEqual([]);
		expect(claimIntro(me('12'), 'ranked', storage)).toBe(true);
	});

	it('is shown once per load when storage cannot be used', () => {
		const broken = {
			getItem: () => {
				throw new Error('denied');
			},
			setItem: () => {
				throw new Error('denied');
			}
		};
		expect(claimIntro(me('11'), 'ranked', broken)).toBe(true);
		expect(claimIntro(me('11'), 'ranked', broken)).toBe(false);
	});

	it('says Ranked is the adult default, what it uses and records, and how to switch', () => {
		const html = render(RankedIntro, { props: { onclose: () => {} } }).body.replace(/\s+/g, ' ');
		expect(html).toMatch(/<dialog[^>]*aria-labelledby="intro-title"/);
		expect(html).toMatch(/id="intro-title"[^>]*>Ranked is on</);
		expect(html).toContain('Ranked is the default for adults.');
		expect(html).toMatch(/likes, comments and completed views/);
		// What DESIGN 4.8.2 records from a ranked page, not interested included; views and actions
		// only on the feed, where the app reports them. Saving is not a feature, so it is not named.
		expect(html).toMatch(/keeps a record of each post it shows you/);
		expect(html).toMatch(/On your feed it also records your views of those posts/);
		expect(html).toMatch(/likes, comments, shares and marks of not interested/);
		expect(html).not.toMatch(/\bsaves?\b|\bsaved\b/);
		// The candidate windows are configuration the app cannot read: no number of days is claimed
		// for them.
		expect(html).not.toMatch(/(posts|reels) from the last \d+ days/);
		expect(html).toMatch(/Newest first[\s\S]*Popular[\s\S]*keep no record about you/);
		expect(html).toMatch(/switch at the top of your feed and of Reels/);
		expect(html).toContain(`href="${TERMS_FEED_HREF}"`);
		expect(html).toMatch(/<button[^>]*>Got it<\/button>/);
	});

	it('opens at its top: focus goes to Got it without scrolling the long text to its foot', () => {
		const source = readFileSync(
			new URL('../components/RankedIntro.svelte', import.meta.url),
			'utf8'
		);
		expect(source).toMatch(/done\?\.focus\(\{ preventScroll: true \}\)/);
		expect(source).toMatch(/dialog\.scrollTop = 0/);
	});
});
