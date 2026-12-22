import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { ApiFailure } from '#lib/api/client.ts';
import { user } from '#lib/feed/test-support.ts';
import NoteCompose from '#lib/components/NoteCompose.svelte';
import NoteSheet from '#lib/components/NoteSheet.svelte';
import {
	NOTE_NOTICE,
	NOTE_PROBLEMS,
	ageWords,
	noteFailure,
	noteLength,
	noteProblem,
	noteText,
	opensAtOnce,
	quoteLine,
	replyText,
	setReplyQuote,
	takeReplyQuote,
	type Note
} from './notes.ts';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

describe('what a note may hold', () => {
	it('counts what a person sees as one character each', () => {
		expect(noteLength('hello')).toBe(5);
		expect(noteLength('á')).toBe(1);
		expect(noteLength('\u{1F468}‍\u{1F469}‍\u{1F467}')).toBe(1);
		expect(noteLength('\u{1F1EB}\u{1F1F7}')).toBe(1);
		expect(noteLength('  hi  ')).toBe(2);
	});

	it('takes 60 characters and refuses the 61st', () => {
		expect(noteProblem('a'.repeat(60))).toBeNull();
		expect(noteProblem('a'.repeat(61))).toMatch(/at most 60/);
		expect(noteProblem('\u{1F600}'.repeat(60))).toBeNull();
		expect(noteProblem('\u{1F600}'.repeat(61))).toMatch(/at most 60/);
	});

	it('refuses nothing, white space, and characters that show nothing', () => {
		for (const t of ['', '   ', '​​', '⠀', 'ㅤ', '‍']) {
			expect(noteProblem(t), JSON.stringify(t)).toBe('Write something first.');
		}
	});

	it('refuses line breaks, control characters and characters that reorder text', () => {
		for (const t of ['a\nb', 'a\tb', 'a\u0000b', 'a‮b', 'a⁦b', 'a b']) {
			expect(noteProblem(t), JSON.stringify(t)).toBe(NOTE_PROBLEMS.characters);
		}
	});

	it('trims the ends before it sends', () => {
		expect(noteText('  hi there ')).toBe('hi there');
	});
});

describe('the words of a failure', () => {
	it('says the wait after a limit and states no rate', () => {
		const e = new ApiFailure('rate_limited', 429, 'x', 1800);
		expect(noteFailure(e, 'share')).toBe(
			'You have changed your note often. Try again in 30 minutes.'
		);
		const short = new ApiFailure('rate_limited', 429, 'x', 20);
		expect(noteFailure(short)).toBe('Too many requests. Try again in 20 seconds.');
	});

	it('has a plain sentence for offline, gone, signed out, server and other failures', () => {
		expect(noteFailure(new ApiFailure('network', 0, 'x'))).toMatch(/offline/);
		expect(noteFailure(new ApiFailure('not_found', 404, 'x'))).toBe(
			'This note is no longer there.'
		);
		expect(noteFailure(new ApiFailure('unauthenticated', 401, 'x'))).toMatch(/signed out/);
		expect(noteFailure(new ApiFailure('internal', 503, 'x'))).toMatch(/did not answer/);
		expect(noteFailure(new Error('boom'))).toMatch(/Something went wrong/);
	});

	it('uses no dash as punctuation in any sentence', () => {
		const all = [
			NOTE_NOTICE,
			noteFailure(new ApiFailure('rate_limited', 429, 'x', 5)),
			noteFailure(new ApiFailure('network', 0, 'x')),
			noteProblem('a\nb') ?? '',
			noteProblem('') ?? ''
		];
		for (const s of all) expect(s).not.toMatch(/[–—]| - /);
	});
});

describe('age and the reply hand off', () => {
	it('words an age', () => {
		const now = Date.parse('2026-12-20T12:00:00Z');
		expect(ageWords('2026-12-20T11:59:40Z', now)).toBe('just now');
		expect(ageWords('2026-12-20T11:15:00Z', now)).toBe('45 min ago');
		expect(ageWords('2026-12-20T05:00:00Z', now)).toBe('7 h ago');
	});

	it('quotes the note as an ordinary first line', () => {
		expect(quoteLine('Out for a run')).toBe('↩ “Out for a run”');
	});

	it('sends the quote as the first line of the message, or the text alone', () => {
		expect(replyText('Out for a run', 'nice!')).toBe('\u21A9 \u201COut for a run\u201D\nnice!');
		expect(replyText('', 'nice!')).toBe('nice!');
	});

	it('opens the new chat at once only for go=1 with a name', () => {
		expect(opensAtOnce(new URLSearchParams('to=ada&go=1'), 'ada')).toBe(true);
		expect(opensAtOnce(new URLSearchParams('to=ada'), 'ada')).toBe(false);
		expect(opensAtOnce(new URLSearchParams('to=&go=1'), ' ')).toBe(false);
	});

	it('hands a quote to the chat with its author once, and only that chat', () => {
		setReplyQuote('7', 'hello', 1000);
		expect(takeReplyQuote('8', 1500)).toBeNull();
		expect(takeReplyQuote('7', 1500)).toBe('hello');
		expect(takeReplyQuote('7', 1600)).toBeNull();
	});

	it('lets a quote go stale after a minute', () => {
		setReplyQuote('7', 'hello', 1000);
		expect(takeReplyQuote('7', 1000 + 61_000)).toBeNull();
	});
});

const note = (over: Partial<Note> = {}): Note => ({
	id: '5',
	author: user('2', 'bob'),
	text: 'Out for a run',
	created_at: new Date(Date.now() - 3_600_000).toISOString(),
	expires_at: new Date(Date.now() + 23 * 3_600_000).toISOString(),
	liked: false,
	mine: false,
	...over
});
const strip = (html: string): string => html.replace(/<!--.*?-->/g, '');
const noop = (): void => {};

describe('the sheets', () => {
	it('shows the compose sheet with the notice, a counter and a labelled field', () => {
		const html = strip(render(NoteCompose, { props: { onclose: noop, onchanged: noop } }).body);
		expect(html).toContain(NOTE_NOTICE);
		expect(html).toContain('0 / 60');
		expect(html).toMatch(/<textarea[^>]*aria-labelledby|<label/);
	});

	it('shows a viewer the note, its age, Like and Reply when chat is on', () => {
		const html = strip(
			render(NoteSheet, {
				props: { note: note(), chat: true, onclose: noop, onchanged: noop, oncompose: noop }
			}).body
		);
		expect(html).toContain('Out for a run');
		expect(html).toContain('1 h ago');
		expect(html).toContain('Like');
		expect(html).toContain('Reply');
		expect(html).not.toContain('Delete');
	});

	it('hides Reply when chat is off', () => {
		const html = strip(
			render(NoteSheet, {
				props: { note: note(), chat: false, onclose: noop, onchanged: noop, oncompose: noop }
			}).body
		);
		expect(html).not.toContain('Reply');
		expect(html).toContain('Like');
	});

	it('shows the author Delete and a new note, and no Like or Reply', () => {
		const html = strip(
			render(NoteSheet, {
				props: {
					note: note({ mine: true, like_count: 2 }),
					chat: true,
					onclose: noop,
					onchanged: noop,
					oncompose: noop
				}
			}).body
		);
		expect(html).toContain('Delete');
		expect(html).toContain('Leave a new note');
		expect(html).not.toMatch(/>\s*Reply\s*</);
	});
});
