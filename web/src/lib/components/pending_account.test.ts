import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

const { setMe } = await import('#lib/auth/session.svelte.ts');
const { user } = await import('#lib/feed/test-support.ts');
const { default: PendingAccount } = await import('./PendingAccount.svelte');

const pending = (at: string | null): Me =>
	({
		user: user('1', 'ada'),
		role: 'user',
		is_minor: false,
		settings: {
			feed_mode_default: 'chronological',
			reels_mode_default: 'popular',
			is_private: false,
			show_activity: true
		},
		bio: '',
		pending_deletion_at: at,
		has_password: true,
		security_events_since_last_seen: 0
	}) as Me;

const html = () => {
	setMe(pending('2027-01-19T12:00:00Z'));
	return render(PendingAccount, { props: {} }).body.replace(/<!--.*?-->/g, '');
};

describe('the screen of an account pending deletion', () => {
	it('is one calm screen with the date, Restore and Sign out', () => {
		const body = html();
		expect(body).toMatch(
			/<h1[^>]*tabindex="-1"[^>]*>\s*Your account is scheduled for deletion\s*<\/h1>/
		);
		expect(body).toContain('19 January 2027');
		expect(body).toMatch(/<button[^>]*>\s*Restore my account\s*<\/button>/);
		expect(body).toMatch(/<button[^>]*>\s*Sign out\s*<\/button>/);
	});

	it('says what happens, from what the server does', () => {
		const body = html();
		expect(body).toContain('nobody else can see it');
		expect(body).toContain('Restoring brings it back as it was');
	});

	it('holds no link and no other control, so nothing else is reachable', () => {
		const body = html();
		expect(body).not.toMatch(/<a\s/);
		expect(body.match(/<button/g)).toHaveLength(2);
		expect(body).not.toMatch(/<input|<select|<textarea/);
	});

	it('keeps an alert region for a refused restore', () => {
		expect(html()).toMatch(/role="alert"/);
	});
});
