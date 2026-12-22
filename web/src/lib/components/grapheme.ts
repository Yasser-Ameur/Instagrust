// The first grapheme of a text, so an emoji or a letter with combining marks is never cut in half.
// One segmenter serves the whole page: building one per avatar was most of the script time of a
// page of posts arriving on a phone class CPU.

let segmenter: Intl.Segmenter | null | undefined;

export function firstGrapheme(text: string): string {
	// Two printable ASCII characters never join into one grapheme, and the segmenter's first use is slow.
	if (/^[ -~](?:[ -~]|$)/.test(text)) return text.charAt(0);
	segmenter ??=
		typeof Intl.Segmenter === 'function'
			? new Intl.Segmenter(undefined, { granularity: 'grapheme' })
			: null;
	if (!segmenter) return Array.from(text)[0] ?? '';
	const first = segmenter.segment(text)[Symbol.iterator]().next();
	return first.done ? '' : first.value.segment;
}

// How many characters a person counts in `text`: its grapheme clusters, so an emoji family or a
// letter with its accents is one. Without a segmenter the code points are counted.
export function graphemeCount(text: string): number {
	segmenter ??=
		typeof Intl.Segmenter === 'function'
			? new Intl.Segmenter(undefined, { granularity: 'grapheme' })
			: null;
	if (!segmenter) return Array.from(text).length;
	return Array.from(segmenter.segment(text)).length;
}

// The grapheme clusters of `text`, one string each. Without a segmenter, its code points.
export function graphemes(text: string): string[] {
	segmenter ??=
		typeof Intl.Segmenter === 'function'
			? new Intl.Segmenter(undefined, { granularity: 'grapheme' })
			: null;
	if (!segmenter) return Array.from(text);
	return Array.from(segmenter.segment(text), (s) => s.segment);
}
