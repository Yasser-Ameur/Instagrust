// The reader's sound choice: once they turn the sound on (or off again), it holds for the session
// across reels, the feed and stories, and only the reader's own change counts, never the player's.
import { beforeEach, describe, expect, it } from 'vitest';
import type { Me } from '#lib/api/types.ts';
import { setMe } from '#lib/auth/session.svelte.ts';
import { readerChose, setSoundOn, soundOn, startMuted } from './sound.ts';

beforeEach(() => setSoundOn(false));

describe('sound', () => {
	it('starts muted until the reader turns the sound on', () => {
		expect(soundOn()).toBe(false);
		expect(startMuted()).toBe(true);
		setSoundOn(true);
		expect(startMuted()).toBe(false);
	});

	it('reads a change the player did not make as the reader choosing', () => {
		expect(readerChose(false, true)).toBe(true);
		expect(soundOn()).toBe(true);
		expect(readerChose(true, false)).toBe(true);
		expect(soundOn()).toBe(false);
	});

	it('ignores the change the player itself made', () => {
		expect(readerChose(true, true)).toBe(false);
		expect(soundOn()).toBe(false);
		setSoundOn(true);
		expect(readerChose(false, false)).toBe(false);
		expect(soundOn()).toBe(true);
	});
});

describe('sound across accounts', () => {
	const account = (id: string, username: string): Me => ({
		user: { id, username, display_name: username, avatar: null, is_private: false },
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
	});

	it('is forgotten at sign out', () => {
		setMe(account('1', 'gate_viewer'));
		setSoundOn(true);
		setMe(null);
		expect(soundOn()).toBe(false);
	});

	it('is forgotten when another user signs in, and kept when the same user is read again', () => {
		setMe(account('1', 'gate_viewer'));
		setSoundOn(true);
		setMe(account('1', 'gate_viewer'));
		expect(soundOn()).toBe(true);
		setMe(account('2', 'ana'));
		expect(soundOn()).toBe(false);
	});
});
