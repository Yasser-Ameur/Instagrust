// Notes (DESIGN 4.3.12): a short text status that the mutual followers of its author read for 24
// hours. The text is stored in plain text, so the compose sheet says so; nothing here is sealed.
// The calls, the rules a note's text follows before it is sent, the words of every failure, and
// the hand off from a note to a reply in chat.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { UserBrief } from '#lib/api/types.ts';
import { graphemeCount, graphemes as segments } from '#lib/components/grapheme.ts';

export const NOTE_MAX = 60;
export const NOTE_NOTICE =
	'Notes are not encrypted. Your mutual followers can see this for 24 hours, and a moderator can read it if it is reported.';

export type Note = {
	id: string;
	author: UserBrief;
	text: string;
	created_at: string;
	expires_at: string;
	liked: boolean;
	mine: boolean;
	// The author's alone.
	like_count?: number;
};

export type NoteList = { own: Note | null; items: Note[] };
export type NoteLikers = { count: number; items: UserBrief[] };

export const listNotes = (signal?: AbortSignal): Promise<NoteList> =>
	api<NoteList>('GET', '/notes', undefined, { signal });
export const putNote = (text: string): Promise<Note> => api<Note>('PUT', '/me/note', { text });
export const deleteNote = (): Promise<void> => api<void>('DELETE', '/me/note');
export const likeNote = (id: string): Promise<void> =>
	api<void>('PUT', `/notes/${encodeURIComponent(id)}/like`, {});
export const unlikeNote = (id: string): Promise<void> =>
	api<void>('DELETE', `/notes/${encodeURIComponent(id)}/like`);
export const noteLikers = (): Promise<NoteLikers> => api<NoteLikers>('GET', '/me/note/likes');

// The words for each rule a note's text can break, by the reason the server gives; the screen
// applies the same rules before it sends, so a refusal is told with the same sentence.
export const NOTE_PROBLEMS = {
	empty: 'Write something first.',
	characters: 'A note cannot hold line breaks, control characters or text direction overrides.',
	start: 'A note cannot start with a mark that belongs to the character before it.',
	tags: 'A note cannot hold stray tag characters.',
	too_many: 'This note has too many symbols. Remove some.',
	too_long: `A note is at most ${NOTE_MAX} characters.`,
	marks: 'A character can carry at most four marks.'
} as const;
type Reason = keyof typeof NOTE_PROBLEMS;

const NOTE_MAX_CODE_POINTS = 720;
const MARKS_MAX = 4;

// Line breaks, control characters and characters that reorder text are refused; so is a note of
// nothing but white space or characters that show nothing.
const REFUSED = /[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069\u2028\u2029\ufeff]/u;
const INVISIBLE =
	/^[\s\u00ad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f\u200b-\u200f\u2060-\u206f\u2800\u3164\ufe00-\ufe0f\uffa0\ufff9-\ufffb]*$/u;
// Nonspacing and enclosing marks, except the variation selectors and the keycap of emoji.
const STACKED = /[\p{Mn}\p{Me}]/u;
const NOT_STACKED = /[\ufe00-\ufe0f\u{e0100}-\u{e01ef}\u20e3]/u;

// What to send for what was typed: the ends trimmed.
export const noteText = (typed: string): string => typed.trim();

export const noteLength = (typed: string): number => graphemeCount(noteText(typed));

// Whether `c` joins the character before it instead of starting one.
const continues = (c: string): boolean => graphemeCount(`a${c}`) === 1;

// Whether every tag character sits inside an emoji tag sequence: a black flag, tags from space to
// tilde, then the cancel tag.
function tagsInSequences(text: string): boolean {
	const stray = /[\u{e0020}-\u{e007f}]/u;
	if (!stray.test(text)) return true;
	const without = text.replace(/\u{1f3f4}[\u{e0020}-\u{e007e}]+\u{e007f}/gu, '');
	return !stray.test(without);
}

// The rule `typed` breaks, or null when it can be shared. The order is the server's.
export function noteReason(typed: string): Reason | null {
	if (REFUSED.test(typed)) return 'characters';
	const text = noteText(typed);
	if (INVISIBLE.test(text)) return 'empty';
	const first = String.fromCodePoint(text.codePointAt(0) ?? 0x61);
	if (continues(first)) return 'start';
	if (!tagsInSequences(text)) return 'tags';
	if (Array.from(text).length > NOTE_MAX_CODE_POINTS) return 'too_many';
	if (graphemeCount(text) > NOTE_MAX) return 'too_long';
	if (
		segments(text).some(
			(g) => Array.from(g).filter((c) => STACKED.test(c) && !NOT_STACKED.test(c)).length > MARKS_MAX
		)
	)
		return 'marks';
	return null;
}

// The sentence that says why `typed` cannot be shared, or null when it can.
export function noteProblem(typed: string): string | null {
	const reason = noteReason(typed);
	return reason === null ? null : NOTE_PROBLEMS[reason];
}

// The age of a note in a few words.
export function ageWords(iso: string, now: number = Date.now()): string {
	const minutes = Math.max(0, Math.floor((now - Date.parse(iso)) / 60_000));
	if (minutes < 1) return 'just now';
	if (minutes < 60) return `${minutes} min ago`;
	return `${Math.floor(minutes / 60)} h ago`;
}

// The wait a 429 asks for, in words.
function waited(seconds: number | null): string {
	if (!seconds || seconds <= 0) return 'a while';
	if (seconds < 60) return `${seconds} seconds`;
	const minutes = Math.ceil(seconds / 60);
	return minutes === 1 ? '1 minute' : `${minutes} minutes`;
}

// The plain sentence for a failure of one of the calls above. `share` is the call that leaves a
// note, whose refusals have their own true sentences.
export function noteFailure(e: unknown, call: 'share' | 'other' = 'other'): string {
	if (!(e instanceof ApiFailure)) return 'Something went wrong. Try again in a moment.';
	if (e.status === 0) return 'You are offline. Try again when you are back online.';
	if (e.code === 'rate_limited') {
		const wait = waited(e.retryAfter);
		return call === 'share'
			? `You have changed your note often. Try again in ${wait}.`
			: `Too many requests. Try again in ${wait}.`;
	}
	if (call === 'share') {
		if (e.status === 422) {
			const reason = e.extra?.reason;
			return typeof reason === 'string' && reason in NOTE_PROBLEMS
				? NOTE_PROBLEMS[reason as Reason]
				: 'This note cannot be shared.';
		}
		if (e.code === 'account_restricted')
			return 'Your account is restricted, so you cannot share a note right now.';
		if (e.status === 404) return 'Notes are not available for your account right now.';
	}
	if (e.status === 404) return 'This note is no longer there.';
	if (e.status === 401) return 'You are signed out. Sign in again.';
	if (e.status >= 500) return 'The server did not answer. Try again in a moment.';
	return 'Something went wrong. Try again in a moment.';
}

// The line a reply carries above its text: an ordinary line of the message, so any version of the
// chat shows it and the server, which never reads a message, sees nothing of it.
export const quoteLine = (text: string): string => `↩ “${text}”`;

// The text a reply sends: the quote as its first line, then what was typed. With no quote, the
// text as typed.
export const replyText = (quote: string, typed: string): string =>
	quote ? `${quoteLine(quote)}\n${typed}` : typed;

// Whether the address of the new chat screen asks to open the conversation at once.
export const opensAtOnce = (search: Pick<URLSearchParams, 'get'>, username: string): boolean =>
	search.get('go') === '1' && username.trim() !== '';

export { setReplyQuote, takeReplyQuote, forgetReplyQuote } from './reply_quote.ts';

// The notes of other people the tray shows: none when the account chose to hide notes.
export const othersShown = (items: Note[], hidden: boolean): Note[] => (hidden ? [] : items);
