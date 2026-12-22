import { afterEach, describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import { setMe } from '#lib/auth/session.svelte.ts';
import type { Me } from '#lib/api/types.ts';
import { user } from './test-support.ts';
import UserRow from './UserRow.svelte';

const viewer: Me = {
	user: user('9', 'ada'),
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
	security_events_since_last_seen: 0
};

afterEach(() => setMe(null));

describe('user row', () => {
	it('offers a follow button for another user', () => {
		setMe(viewer);
		const { body } = render(UserRow, { props: { user: user('10', 'bob'), follow: true } });
		expect(body).toContain('aria-label="Follow bob"');
	});

	it('offers no follow button for the viewer themselves', () => {
		setMe(viewer);
		const { body } = render(UserRow, { props: { user: user('9', 'ada'), follow: true } });
		expect(body).toContain('/u/ada');
		expect(body).not.toContain('follow-button');
	});
});
