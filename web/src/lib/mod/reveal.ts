// What a moderator reads is text somebody else wrote, so nothing in it may hide. A bidirectional
// control, a zero width character or an invisible format character is taken out of the text and
// shown as a small marker with its code point (U+202E), so the text cannot reorder what is
// around it or look like another text. A line feed and a tab stay as they are.

export type Piece = { text: string } | { mark: string };

// The characters that draw nothing or change how their neighbours are drawn.
const HIDDEN: [number, number][] = [
	[0x0000, 0x0008],
	[0x000b, 0x001f],
	[0x007f, 0x009f],
	[0x00ad, 0x00ad],
	[0x034f, 0x034f],
	[0x061c, 0x061c],
	[0x115f, 0x1160],
	[0x17b4, 0x17b5],
	[0x180b, 0x180f],
	[0x200b, 0x200f],
	[0x2028, 0x202e],
	[0x2060, 0x206f],
	[0x3164, 0x3164],
	[0xd800, 0xdfff],
	[0xfeff, 0xfeff],
	[0xffa0, 0xffa0],
	[0xfff9, 0xfffb],
	[0xe0000, 0xe007f]
];

export function isHidden(cp: number): boolean {
	return HIDDEN.some(([from, to]) => cp >= from && cp <= to);
}

// `U+202E`: at least four hex digits, capitals.
export const codePointLabel = (cp: number): string =>
	`U+${cp.toString(16).toUpperCase().padStart(4, '0')}`;

// The text as runs of visible text and markers, in order. Empty runs are left out.
export function pieces(text: string): Piece[] {
	const out: Piece[] = [];
	let run = '';
	for (const ch of typeof text === 'string' ? text : '') {
		const cp = ch.codePointAt(0) ?? 0;
		if (isHidden(cp)) {
			if (run !== '') out.push({ text: run });
			run = '';
			out.push({ mark: codePointLabel(cp) });
		} else run += ch;
	}
	if (run !== '') out.push({ text: run });
	return out;
}

// The text with every hidden character written out as its marker, for a place that takes a
// string (a sentence for a screen reader, a test).
export const revealed = (text: string): string =>
	pieces(text)
		.map((p) => ('mark' in p ? `[${p.mark}]` : p.text))
		.join('');

// Whether the text holds anything hidden.
export const hasHidden = (text: string): boolean => pieces(text).some((p) => 'mark' in p);

// A name placed inside a sentence: the hidden characters shown, then isolated, so nothing left in
// it reorders the words around it.
export const isolated = (name: string): string => `⁨${revealed(name)}⁩`;
