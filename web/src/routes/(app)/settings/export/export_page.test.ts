import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';

vi.mock('$app/state', () => ({ page: { params: {}, url: new URL('http://localhost/') } }));

const { setMe } = await import('#lib/auth/session.svelte.ts');
const { user } = await import('#lib/feed/test-support.ts');
const { default: Page } = await import('./+page.svelte');

describe('the export page', () => {
	it('has its heading, the request and a link to the privacy notice', () => {
		setMe({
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
			pending_deletion_at: null,
			has_password: true,
			security_events_since_last_seen: 0
		} as Me);
		const body = render(Page, { props: {} }).body.replace(/<!--.*?-->/g, '');
		expect(body).toMatch(/<h1[^>]*>\s*Download your data\s*<\/h1>/);
		expect(body).toContain('Ask for my data');
		expect(body).toMatch(/<a[^>]*href="\/legal\/privacy"/);
	});
});
