import { describe, expect, it } from 'vitest';
import cases from './note_text_cases.json';
import { graphemeCount } from '#lib/components/grapheme.ts';
import { NOTE_MAX, NOTE_PROBLEMS, noteProblem } from './notes.ts';

// The table the server's test reads too (crates/sn-social/tests/note_text.rs): each row's code
// points and what Intl.Segmenter counted for it in the Node it was made with. The server never
// refuses a text this screen counts at 60 characters or fewer, so both sides read one table.
const text = (cps: string[]): string => String.fromCodePoint(...cps.map((c) => parseInt(c, 16)));

describe('the shared table of note texts', () => {
	it('has at least 40 rows over the scripts the counter must agree on', () => {
		expect(cases.rows.length).toBeGreaterThanOrEqual(40);
	});

	it('counts each row as the segmenter did when the table was made', () => {
		for (const row of cases.rows) {
			const one = text(row.cps);
			expect(graphemeCount(one), row.name).toBe(row.graphemes);
			const many = one.repeat(row.repeat);
			expect(graphemeCount(many), `${row.name} repeated`).toBe(row.repeat_graphemes);
			expect(Array.from(many).length, `${row.name} code points`).toBe(row.repeat_cps);
		}
	});

	it('shares every row that fits in 60 characters and 720 code points', () => {
		for (const row of cases.rows) {
			const many = text(row.cps).repeat(row.repeat);
			const fits = row.repeat_graphemes <= NOTE_MAX && row.repeat_cps <= 720;
			expect(noteProblem(many) === null, `${row.name} repeated`).toBe(fits);
		}
	});
});

describe('the texts a note refuses', () => {
	it('refuses a text that starts with a mark, too many marks and stray tag characters', () => {
		for (const row of cases.refused) {
			expect(noteProblem(text(row.cps)), row.name).toBe(
				row.reason === 'start'
					? NOTE_PROBLEMS.start
					: row.reason === 'marks'
						? NOTE_PROBLEMS.marks
						: NOTE_PROBLEMS.tags
			);
		}
	});

	it('takes four marks, a flag made of tag characters, and ordinary text', () => {
		for (const row of cases.accepted) {
			expect(noteProblem(text(row.cps)), row.name).toBeNull();
			expect(graphemeCount(text(row.cps)), row.name).toBe(row.graphemes);
		}
	});

	it('refuses more than 720 code points with its own sentence, whatever they show', () => {
		// One Hangul syllable written as 13 jamo: a single character of 13 code points.
		const syllable = '\u1100'.repeat(5) + '\u1161'.repeat(4) + '\u11a8'.repeat(4);
		expect(graphemeCount(syllable.repeat(60))).toBe(60);
		expect(noteProblem(syllable.repeat(55))).toBeNull();
		expect(noteProblem(syllable.repeat(56))).toBe(NOTE_PROBLEMS.too_many);
		expect(noteProblem(syllable.repeat(60))).toBe(NOTE_PROBLEMS.too_many);
	});

	it('says the same thing for plain letters over the code point limit, in words that are true', () => {
		expect(noteProblem('a'.repeat(720))).toBe(NOTE_PROBLEMS.too_long);
		expect(noteProblem('a'.repeat(721))).toBe(NOTE_PROBLEMS.too_many);
		expect(NOTE_PROBLEMS.too_many).toBe('This note has too many symbols. Remove some.');
		expect(NOTE_PROBLEMS.too_many).not.toContain('marks');
		expect(NOTE_PROBLEMS.too_many).not.toBe(NOTE_PROBLEMS.too_long);
	});
});
