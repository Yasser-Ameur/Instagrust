// The caption of an Instant: at most 100 characters as a person counts them (a letter with its
// accents, an emoji with its skin tone, a flag each count one), and no control or direction
// override characters. The server checks the same rules; this tells the reader first.
import { profileTextProblem } from '#lib/media/text.ts';
import { WORDS } from './words.ts';

export const CAPTION_MAX_CHARS = 100;

let segmenter: Intl.Segmenter | null | undefined;

export function captionLength(text: string): number {
	segmenter ??=
		typeof Intl.Segmenter === 'function'
			? new Intl.Segmenter(undefined, { granularity: 'grapheme' })
			: null;
	if (!segmenter) return Array.from(text).length;
	return Array.from(segmenter.segment(text)).length;
}

export function captionProblem(text: string): string | null {
	// The code point bound is the server's hard one; the person's count is checked below.
	if (profileTextProblem(text, 400) !== null) {
		return Array.from(text).length > 400 ? WORDS.captionTooLong : WORDS.captionBad;
	}
	return captionLength(text) > CAPTION_MAX_CHARS ? WORDS.captionTooLong : null;
}
