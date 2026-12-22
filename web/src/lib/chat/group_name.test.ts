// The one rule for a group name (DESIGN 4.10.11): trimmed, 1 to 64 graphemes, no control
// character, bidi override characters stripped, empty meaning no name. The sender checks it before
// anything is encrypted and every receiver checks it again before anything is kept.
import { describe, expect, it } from 'vitest';
import { MAX_NAME, cleanName } from './group_name.ts';

describe('cleaning a group name', () => {
	it('trims the ends and keeps the inside as typed', () => {
		expect(cleanName('  Weekend plans \t')).toEqual({ ok: true, name: 'Weekend plans' });
		expect(cleanName('a   b')).toEqual({ ok: true, name: 'a   b' });
	});

	it('takes an empty or blank name as no name', () => {
		expect(cleanName('')).toEqual({ ok: true, name: null });
		expect(cleanName('   \u00a0 ')).toEqual({ ok: true, name: null });
	});

	it('counts graphemes, so 64 emoji fit and 65 do not', () => {
		expect(MAX_NAME).toBe(64);
		const family = '\u{1F468}\u200d\u{1F469}\u200d\u{1F467}';
		expect(cleanName(family.repeat(64)).ok).toBe(true);
		expect(cleanName(family.repeat(65))).toEqual({ ok: false, reason: 'long' });
		expect(cleanName('x'.repeat(64)).ok).toBe(true);
		expect(cleanName('x'.repeat(65))).toEqual({ ok: false, reason: 'long' });
	});

	it('bounds the code points as well, so one grapheme cannot carry a thousand marks', () => {
		expect(cleanName('e' + '\u0301'.repeat(600))).toEqual({ ok: false, reason: 'long' });
	});

	it('refuses a control character inside the name', () => {
		for (const bad of ['a\nb', 'a\u0000b', 'a\u0007b', 'a\u007fb', 'a\u0085b', 'a\u2028b'])
			expect(cleanName(bad)).toEqual({ ok: false, reason: 'control' });
	});

	it('strips bidi override, embedding and isolate characters and marks', () => {
		expect(cleanName('a\u202eb\u202c')).toEqual({ ok: true, name: 'ab' });
		expect(cleanName('\u2066x\u2069\u200fy\u061c')).toEqual({ ok: true, name: 'xy' });
		expect(cleanName('\u202e')).toEqual({ ok: true, name: null });
	});

	it('refuses a name with nothing to see in it', () => {
		expect(cleanName('\u200b\u200b')).toEqual({ ok: false, reason: 'invisible' });
	});

	it('keeps the joiners an emoji needs', () => {
		const flag = '\u{1F3F3}\ufe0f\u200d\u{1F308}';
		expect(cleanName(flag)).toEqual({ ok: true, name: flag });
	});
});
