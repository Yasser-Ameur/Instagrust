import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';
import { PRIVACY_TEXT } from '#lib/safety/sentences.ts';

vi.mock('$app/state', () => ({ page: { params: {}, url: new URL('http://localhost/') } }));

const { setMe } = await import('#lib/auth/session.svelte.ts');
const { user } = await import('#lib/feed/test-support.ts');
const { default: Page } = await import('../../routes/(app)/settings/privacy/+page.svelte');

const account = (isPrivate: boolean, isMinor = false): Me =>
	({
		user: { ...user('1', 'ada'), is_private: isPrivate },
		role: 'user',
		is_minor: isMinor,
		settings: {
			feed_mode_default: 'chronological',
			reels_mode_default: 'popular',
			is_private: isPrivate,
			show_activity: true
		},
		bio: '',
		pending_deletion_at: null,
		has_password: true,
		security_events_since_last_seen: 0
	}) as Me;

const html = (me: Me) => {
	setMe(me);
	return render(Page, { props: {} }).body;
};

describe('the privacy screen', () => {
	it('shows a private account with the switch on and what it changes', () => {
		const body = html(account(true));
		expect(body).toMatch(/<input[^>]*id="privacy-switch"[^>]*checked/);
		expect(body).toMatch(/role="switch"/);
		expect(body).toContain(PRIVACY_TEXT.on);
		expect(body).toContain('People who already follow you stay');
	});

	it('shows a public account with the switch off and what that means', () => {
		const body = html(account(false));
		expect(body).not.toMatch(/<input[^>]*id="privacy-switch"[^>]*checked/);
		expect(body).toContain(PRIVACY_TEXT.off);
	});

	it('locks the switch for an account under 18 and gives the reason', () => {
		const body = html(account(true, true));
		expect(body).toMatch(/<input[^>]*id="privacy-switch"[^>]*disabled/);
		expect(body).toContain(PRIVACY_TEXT.minor);
		expect(body).not.toContain(PRIVACY_TEXT.on);
	});

	it('names the switch by its label, keeps live regions for the result and the failure, and lists the requests', () => {
		const body = html(account(false));
		expect(body).toMatch(/<label[^>]*for="privacy-switch"[^>]*>[\s\S]*Private account/);
		expect(body).toMatch(/role="status"/);
		expect(body).toMatch(/role="alert"/);
		expect(body).toContain('Follow requests');
	});
});
