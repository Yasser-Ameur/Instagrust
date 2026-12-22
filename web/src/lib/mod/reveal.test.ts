// Hidden characters in what a moderator reads are made visible, never left to reorder or disguise.
import { describe, expect, it } from 'vitest';
import { codePointLabel, hasHidden, isolated, pieces, revealed } from './reveal.ts';

describe('pieces', () => {
	it('leaves plain text whole', () => {
		expect(pieces('hello <b>there</b>')).toEqual([{ text: 'hello <b>there</b>' }]);
		expect(hasHidden('hello')).toBe(false);
	});

	it('marks a right to left override with its code point and takes it out of the text', () => {
		expect(pieces('ab‮cd')).toEqual([{ text: 'ab' }, { mark: 'U+202E' }, { text: 'cd' }]);
	});

	it('marks the other bidirectional controls', () => {
		for (const cp of [
			0x061c, 0x200e, 0x200f, 0x202a, 0x202b, 0x202c, 0x202d, 0x2066, 0x2067, 0x2068, 0x2069
		])
			expect(revealed(`a${String.fromCodePoint(cp)}b`)).toBe(`a[${codePointLabel(cp)}]b`);
	});

	it('marks zero width characters, joiners included, and the byte order mark', () => {
		expect(revealed('a​b‌c‍d⁠e﻿f')).toBe('a[U+200B]b[U+200C]c[U+200D]d[U+2060]e[U+FEFF]f');
	});

	it('marks controls but keeps a line feed and a tab', () => {
		expect(revealed('a\nb\tc\u0000d\u007Fe\u0085f')).toBe('a\nb\tc[U+0000]d[U+007F]e[U+0085]f');
	});

	it('marks tag characters and a lone surrogate, and writes five digits when it must', () => {
		expect(revealed('a\u{E0041}b')).toBe('a[U+E0041]b');
		expect(revealed('a\uD800b')).toBe('a[U+D800]b');
	});

	it('keeps an emoji with its variation selector and a joined family', () => {
		expect(hasHidden('❤️')).toBe(false);
		expect(hasHidden('x\u{1F600}y')).toBe(false);
	});

	it('copes with something that is not text', () => {
		expect(pieces(undefined as unknown as string)).toEqual([]);
	});
});

describe('a name in a sentence', () => {
	it('shows its hidden characters and sits between the isolate marks', () => {
		expect(isolated('a‮b')).toBe('⁨a[U+202E]b⁩');
	});
});
