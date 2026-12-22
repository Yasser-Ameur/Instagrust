// The text rules the server applies, checked before sending so the user learns what to fix in
// place. Lengths count code points, as sn-accounts counts with chars().count() and PostgreSQL's
// char_length does (DESIGN 4.3.2, 4.3.6).

// display_name and bio (DESIGN 4.3.2, 4.4.3); a post caption (DESIGN 4.3.6, PRD R16).
export const DISPLAY_NAME_MAX = 64;
export const BIO_MAX = 300;
export const CAPTION_MAX = 2200;

const number = new Intl.NumberFormat('en-US');

export function codePoints(text: string): number {
	return Array.from(text).length;
}

// A code point that iteration yields as a lone surrogate cannot be sent: JSON carries it as an
// escape that the server's parser refuses.
function isLoneSurrogate(cp: number): boolean {
	return cp >= 0xd800 && cp <= 0xdfff;
}

// What display_name and bio refuse (DESIGN 4.4.3 Text fields): C0 and C1 controls with DEL, the
// bidirectional embedding, override and isolate controls, the line and paragraph separators and
// U+FEFF. The joiners and the direction marks are accepted.
function refusedInProfile(cp: number): boolean {
	return (
		cp <= 0x1f ||
		(cp >= 0x7f && cp <= 0x9f) ||
		(cp >= 0x202a && cp <= 0x202e) ||
		(cp >= 0x2066 && cp <= 0x2069) ||
		cp === 0x2028 ||
		cp === 0x2029 ||
		cp === 0xfeff ||
		isLoneSurrogate(cp)
	);
}

function tooLong(text: string, max: number): string | null {
	const n = codePoints(text);
	return n > max
		? `Use at most ${number.format(max)} characters; this has ${number.format(n)}.`
		: null;
}

// The sentence for the first problem of a display name or bio, or null when the server accepts it.
export function profileTextProblem(text: string, max: number): string | null {
	let place = 0;
	for (const ch of text) {
		place++;
		const cp = ch.codePointAt(0) ?? 0;
		if (cp === 0x0a || cp === 0x0d || cp === 0x09)
			return `Remove the line break or tab at character ${place}.`;
		if (refusedInProfile(cp))
			return `Character ${place} is an invisible formatting character that cannot be saved. Remove it.`;
	}
	return tooLong(text, max);
}

// A caption follows the server's rules only (DESIGN 4.4.3): at most 2,200 code points and no
// U+0000; it keeps line breaks and every other character.
export function captionProblem(text: string): string | null {
	let place = 0;
	for (const ch of text) {
		place++;
		const cp = ch.codePointAt(0) ?? 0;
		if (cp === 0) return `Character ${place} cannot be saved. Remove it.`;
	}
	return tooLong(text, CAPTION_MAX);
}
