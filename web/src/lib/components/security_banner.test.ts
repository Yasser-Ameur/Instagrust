// The security events banner shows on every signed in page while the user has security events
// they have not seen (Me.security_events_since_last_seen above 0, DESIGN 4.4.3).
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';
import { setMe } from '#lib/auth/session.svelte.ts';
import SecurityBanner, { countWords, dismissSecurityBanner } from './SecurityBanner.svelte';
import { EVENT_SENTENCES, eventSentence } from '../../routes/(app)/settings/security/events.ts';

function meWith(count: number): Me {
	return {
		user: { id: '9', username: 'ada', display_name: '', avatar: null, is_private: false },
		role: 'user',
		is_minor: false,
		settings: {
			feed_mode_default: 'ranked',
			reels_mode_default: 'ranked',
			is_private: false,
			show_activity: true
		},
		bio: '',
		pending_deletion_at: null,
		has_password: true,
		security_events_since_last_seen: count
	};
}

afterEach(() => {
	dismissSecurityBanner();
	setMe(null);
});

describe('the security banner', () => {
	it('shows nothing without unseen events', () => {
		setMe(meWith(0));
		expect(render(SecurityBanner).body).not.toContain('security');
	});

	it('names the count and links the security settings', () => {
		setMe(meWith(3));
		const html = render(SecurityBanner).body;
		expect(html).toContain('3 new security events on your account.');
		expect(html).toMatch(/<a[^>]*href="\/settings\/security"/);
		expect(html).toMatch(/<button[^>]*type="button"/);
	});

	it('uses the singular for one event and 99+ past 99, as the count saturates at 100', () => {
		expect(countWords(1)).toBe('1 new security event on your account.');
		expect(countWords(99)).toBe('99 new security events on your account.');
		expect(countWords(100)).toBe('99+ new security events on your account.');
	});

	it('stays until dismissed once seen, as the next GET /me counts from the newer visit', () => {
		setMe(meWith(2));
		// The server renderer renders when the body is read.
		expect(render(SecurityBanner).body).toContain('2 new security events');
		setMe({ ...meWith(0) });
		expect(render(SecurityBanner).body).toContain('2 new security events');
		dismissSecurityBanner();
		expect(render(SecurityBanner).body).not.toContain('security');
	});

	it('has a sentence for every security event the server records', () => {
		const actions = [
			'auth.recovery_used',
			'auth.password_changed',
			'auth.passkey_added',
			'auth.passkey_removed',
			'auth.recovery_codes_regenerated',
			'identity.rotated',
			'identity.reset',
			'device.certified',
			'device.revoked',
			'auth.login_failed_burst',
			'auth.passkey_clone_suspected'
		];
		expect(Object.keys(EVENT_SENTENCES).sort()).toEqual([...actions].sort());
		expect(new Set(Object.values(EVENT_SENTENCES)).size).toBe(actions.length);
		expect(eventSentence('auth.something_new')).toMatch(/security change/);
	});

	it('is mounted by the signed in layout', () => {
		const layout = readFileSync(
			new URL('../../routes/(app)/+layout.svelte', import.meta.url),
			'utf8'
		);
		expect(layout).toMatch(/\n\t<SecurityBanner \/>\n/);
	});
});
