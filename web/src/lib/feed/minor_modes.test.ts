// Minors get only the modes that profile nothing (PRD R26, ADR-46): Newest first on home and
// Popular on reels. A minor never sees a ranked option, a ranked label or the ranked
// explanation, whatever the stored setting or the mode a caller passes says.
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { Me, Meta } from '#lib/api/types.ts';
import ModeSwitch from '#lib/components/ModeSwitch.svelte';
import {
	allowedMode,
	claimIntro,
	modeOptions,
	rankedOffered,
	storedMode,
	TERMS_FEED_HREF
} from './modes.ts';
import { user } from './test-support.ts';

function me(minor: boolean): Me {
	return {
		user: user('5'),
		role: 'user',
		is_minor: minor,
		// A stored setting that says ranked, as an account made before its owner's age was known
		// could hold.
		settings: {
			feed_mode_default: 'ranked',
			reels_mode_default: 'ranked',
			is_private: true,
			show_activity: false
		},
		bio: '',
		pending_deletion_at: null,
		has_password: true,
		security_events_since_last_seen: 0
	};
}

describe('the modes a minor gets', () => {
	it('offers no ranked mode on either surface', () => {
		const on = { ranked_enabled: true } as Meta;
		expect(rankedOffered(me(true), on)).toBe(false);
		expect(rankedOffered(me(false), on)).toBe(true);
		expect(modeOptions('home', false)).toEqual(['chronological']);
		expect(modeOptions('reels', false)).toEqual(['popular']);
		expect(modeOptions('home', true)).toEqual(['ranked', 'chronological']);
		expect(modeOptions('reels', true)).toEqual(['ranked', 'popular']);
	});

	it('lowers a stored ranked setting', () => {
		const offered = (m: Me | null) => rankedOffered(m, { ranked_enabled: true } as Meta);
		expect(storedMode('home', me(true), offered(me(true)))).toBe('chronological');
		expect(storedMode('reels', me(true), offered(me(true)))).toBe('popular');
		expect(storedMode('home', me(false), offered(me(false)))).toBe('ranked');
		// Without a known account nothing ranked is assumed.
		expect(storedMode('home', null, offered(null))).toBe('chronological');
		expect(storedMode('reels', null, offered(null))).toBe('popular');
	});

	it('lowers a ranked mode from anywhere else, and anything unknown', () => {
		expect(allowedMode('home', false, 'ranked')).toBe('chronological');
		expect(allowedMode('reels', false, 'ranked')).toBe('popular');
		expect(allowedMode('home', true, 'popular')).toBe('chronological');
		expect(allowedMode('reels', true, 'chronological')).toBe('popular');
		expect(allowedMode('home', true, 'ranked')).toBe('ranked');
		expect(allowedMode('reels', true, undefined)).toBe('popular');
	});

	it('shows no ranked option or label to a minor, even when told the mode is ranked', () => {
		for (const surface of ['home', 'reels'] as const) {
			const html = render(ModeSwitch, {
				props: { surface, mode: 'ranked', ranked: false, onchoose: () => {} }
			}).body;
			expect(html).not.toMatch(/ranked/i);
			expect(html).not.toMatch(/<input/);
			expect(html).toContain(surface === 'home' ? 'Newest first' : 'Popular');
			expect(html).toContain(`href="${TERMS_FEED_HREF}"`);
		}
	});

	it('never shows a minor the ranked explanation', () => {
		const storage = { getItem: () => null, setItem: () => {} };
		expect(claimIntro(me(true), 'ranked', storage)).toBe(false);
	});
});
