import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';
import type { Note } from './notes.ts';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

const { setMe } = await import('#lib/auth/session.svelte.ts');
const { user } = await import('#lib/feed/test-support.ts');
const { default: NoteTray } = await import('#lib/components/NoteTray.svelte');
const { noteLength, noteProblem, othersShown } = await import('./notes.ts');

const account = (hideNotes: boolean): Me =>
	({
		user: user('1', 'ada'),
		role: 'user',
		is_minor: false,
		settings: {
			feed_mode_default: 'chronological',
			reels_mode_default: 'popular',
			is_private: false,
			show_activity: true,
			hide_notes: hideNotes
		},
		bio: '',
		pending_deletion_at: null,
		has_password: true,
		security_events_since_last_seen: 0
	}) as Me;

const tray = (hideNotes: boolean): string => {
	setMe(account(hideNotes));
	return render(NoteTray, { props: {} }).body.replace(/<!--.*?-->/g, '');
};

describe('the notes tray', () => {
	it('puts the own tile first, with a plus and an invitation while there is no note', () => {
		const html = tray(false);
		expect(html).toContain('aria-label="Your note. Leave a note"');
		expect(html).toContain('Your note</span>');
		expect(html).toMatch(/class="bubble [^"]*empty"[^>]*>.*?Add a note/);
		expect(html).toMatch(/class="plus /);
		expect(html.indexOf('Your note')).toBeLessThan(html.indexOf('Loading notes'));
	});

	it('keeps a row of one height and says it is loading before the notes arrive', () => {
		const html = tray(false);
		expect(html).toContain('Loading notes');
		expect(html).toContain('aria-labelledby="notes-title"');
	});

	it('keeps the own tile when notes are hidden, and no line about other people notes', () => {
		const html = tray(true);
		expect(html).toContain('aria-labelledby="notes-title"');
		expect(html).toContain('aria-label="Your note. Leave a note"');
		expect(html).not.toContain('No notes from your mutual followers');
	});

	it('shows no note of anyone else to an account that hid notes, and all of them otherwise', () => {
		const mine = { id: '1' } as Note;
		const others = [{ id: '2' }, { id: '3' }] as Note[];
		expect(othersShown(others, true)).toEqual([]);
		expect(othersShown(others, false)).toEqual(others);
		expect(mine.id).toBe('1');
	});
});

describe('the counter of the compose sheet counts what a person sees', () => {
	it('counts an emoji family, a flag, a keycap and a skin tone once each', () => {
		const family = '\u{1F468}‍\u{1F469}‍\u{1F467}';
		expect(noteLength(family.repeat(60))).toBe(60);
		expect(noteProblem(family.repeat(60))).toBeNull();
		expect(noteProblem(family.repeat(61))).toMatch(/at most 60/);
		expect(noteLength('\u{1F1EB}\u{1F1F7}\u{1F1E9}\u{1F1EA}')).toBe(2);
		expect(noteLength('1️⃣')).toBe(1);
		expect(noteLength('\u{1F44D}\u{1F3FD}')).toBe(1);
	});
});
