import { describe, expect, it } from 'vitest';
import type { Me } from '#lib/api/types.ts';
import { setMe } from '#lib/auth/session.svelte.ts';
import { user } from '#lib/feed/test-support.ts';
import { setReplyQuote, takeReplyQuote } from './notes.ts';

// A note quoted for a reply waits in memory for the screen of that chat. Another account, or
// nobody, must never be handed it.
const account = (id: string, name: string): Me =>
	({
		user: user(id, name),
		role: 'user',
		is_minor: false,
		settings: {
			feed_mode_default: 'chronological',
			reels_mode_default: 'popular',
			is_private: false,
			show_activity: true,
			hide_notes: false
		},
		bio: '',
		pending_deletion_at: null,
		has_password: true,
		security_events_since_last_seen: 0
	}) as Me;

describe('the quote of a reply', () => {
	it('is gone after a sign out', () => {
		setMe(account('1', 'ada'));
		setReplyQuote('7', 'Out for a run');
		setMe(null);
		expect(takeReplyQuote('7')).toBeNull();
	});

	it('is gone after another account signs in with no reload', () => {
		setMe(account('1', 'ada'));
		setReplyQuote('7', 'Out for a run');
		setMe(account('2', 'bob'));
		expect(takeReplyQuote('7')).toBeNull();
	});

	it('survives a refresh of the same account', () => {
		setMe(account('1', 'ada'));
		setReplyQuote('7', 'Out for a run');
		setMe(account('1', 'ada'));
		expect(takeReplyQuote('7')).toBe('Out for a run');
	});
});
