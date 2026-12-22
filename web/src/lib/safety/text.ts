// The text rules of DESIGN 4.4.3 and DECISIONS Revision 40 for what a report or a notice carries,
// checked before sending so the reader learns what to fix in place. They only save a round trip:
// the server decides, and every refusal it still gives has its own sentence. Lengths count code
// points, as sn-safety counts with chars().count().

import { SAFETY_TEXT } from './sentences.ts';

export const EXPLANATION_MAX = 5_000;
export const URL_MAX = 2_048;
export const NAME_MAX = 200;
export const EMAIL_MAX = 254;

// Not imported from media/text.ts: a module shared with another lazy chunk becomes a chunk of
// its own, which every route that used it would then load before it renders.
const codePoints = (text: string): number => Array.from(text).length;

const number = new Intl.NumberFormat('en-US');

export const counter = (text: string, max: number): string =>
	`${number.format(codePoints(text))} / ${number.format(max)}`;

// The bidirectional formatting characters the server refuses in what a moderator reads: U+061C,
// the two marks, the embeddings and overrides, the isolates.
function isBidi(cp: number): boolean {
	return (
		cp === 0x061c ||
		cp === 0x200e ||
		cp === 0x200f ||
		(cp >= 0x202a && cp <= 0x202e) ||
		(cp >= 0x2066 && cp <= 0x2069)
	);
}

// A C0 or C1 control, including DEL and U+0000.
const isControl = (cp: number): boolean => cp <= 0x1f || (cp >= 0x7f && cp <= 0x9f);

// A lone surrogate cannot travel in JSON.
const isLoneSurrogate = (cp: number): boolean => cp >= 0xd800 && cp <= 0xdfff;

function tooLong(text: string, max: number): string | null {
	const n = codePoints(text);
	return n > max
		? `Use at most ${number.format(max)} characters; this has ${number.format(n)}.`
		: null;
}

// The place (counting from 1) of the first character the server refuses in `text`, or 0. With
// `lineBreaks` a line feed and a tab are accepted, as in an explanation.
function refusedAt(text: string, lineBreaks: boolean): number {
	let place = 0;
	for (const ch of text) {
		place++;
		const cp = ch.codePointAt(0) ?? 0;
		if (lineBreaks && (cp === 0x0a || cp === 0x09)) continue;
		if (isControl(cp) || isBidi(cp) || isLoneSurrogate(cp)) return place;
	}
	return 0;
}

const unsendable = (place: number) => `Character ${place} cannot be sent. Remove it.`;

// An explanation: at most 5,000 characters, no control or bidirectional character but line feed
// and tab. `required` also refuses an empty one or one of white space only (a notice).
export function explanationProblem(text: string, required: boolean): string | null {
	if (required && text.trim() === '') return SAFETY_TEXT.explanationRequired;
	const place = refusedAt(text, true);
	if (place > 0) return unsendable(place);
	return tooLong(text, EXPLANATION_MAX);
}

// A name for the moderators: empty means none; otherwise 1 to 200 characters that are not all
// white space, with no control character at all.
export function nameProblem(text: string): string | null {
	if (text === '') return null;
	if (text.trim() === '') return SAFETY_TEXT.nameBlank;
	const place = refusedAt(text, false);
	if (place > 0) return unsendable(place);
	return tooLong(text, NAME_MAX);
}

// An email address: empty means none; otherwise at most 254 characters, no white space or control
// character, and exactly one @ between two parts. Nothing is ever sent to it.
export function emailProblem(text: string): string | null {
	if (text === '') return null;
	if (codePoints(text) > EMAIL_MAX) return tooLong(text, EMAIL_MAX);
	const parts = text.split('@');
	const spaced = Array.from(text).some((ch) => {
		const cp = ch.codePointAt(0) ?? 0;
		return /\s/u.test(ch) || isControl(cp) || isBidi(cp) || isLoneSurrogate(cp);
	});
	if (spaced || parts.length !== 2 || parts[0] === '' || parts[1] === '')
		return SAFETY_TEXT.emailInvalid;
	return null;
}

// The address of the content: an absolute http or https URL with a host and no username or
// password, at most 2,048 characters.
export function urlProblem(text: string): string | null {
	if (text.trim() === '') return SAFETY_TEXT.urlRequired;
	if (codePoints(text) > URL_MAX) return tooLong(text, URL_MAX);
	if (refusedAt(text, false) > 0) return SAFETY_TEXT.urlInvalid;
	let url: URL;
	try {
		url = new URL(text);
	} catch {
		return SAFETY_TEXT.urlInvalid;
	}
	if (url.protocol !== 'http:' && url.protocol !== 'https:') return SAFETY_TEXT.urlInvalid;
	if (url.hostname === '') return SAFETY_TEXT.urlInvalid;
	if (url.username !== '' || url.password !== '') return SAFETY_TEXT.urlCredentials;
	return null;
}
