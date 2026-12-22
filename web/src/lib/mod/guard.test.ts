// The moderators' screens carry their own copies of three small things of the safety screens, so
// they reach none of the modules those screens share (the chunks of the build stay as they were).
// These tests hold each copy equal to the original.
import { describe, expect, it } from 'vitest';
import { CATEGORIES } from '#lib/safety/categories.ts';
import { ActionGuard as Original, QUIET_MS as ORIGINAL_QUIET } from '#lib/safety/guard.ts';
import {
	STATEMENTS_TEXT,
	STATEMENT_ACTION,
	STATEMENT_GROUND,
	STATEMENT_TARGET
} from '#lib/safety/sentences.ts';
import { counter } from '#lib/safety/text.ts';
import { ActionGuard, QUIET_MS } from './guard.ts';
import { REASONS, SHOWN, counted } from './sentences.ts';

describe('the guard', () => {
	it('keeps the quiet time of the safety lists', () => {
		expect(QUIET_MS).toBe(ORIGINAL_QUIET);
	});

	it('behaves as the original through a call, its quiet time and a longer hold', () => {
		for (const hold of [0, 9000]) {
			let a = 0;
			let b = 0;
			const mine = new ActionGuard(() => a);
			const theirs = new Original(() => b);
			const same = () => {
				expect([mine.locked(), mine.remaining()]).toEqual([theirs.locked(), theirs.remaining()]);
			};
			same();
			expect(mine.begin()).toBe(theirs.begin());
			same();
			expect(mine.begin()).toBe(theirs.begin());
			mine.end(hold);
			theirs.end(hold);
			for (const t of [0, 100, 499, 501, 8999, 9001]) {
				a = b = t;
				same();
			}
		}
	});
});

describe('the words copied from the safety screens', () => {
	it('give each reason the label of the report form', () => {
		expect(REASONS).toEqual(Object.fromEntries(CATEGORIES.map((c) => [c.value, c.label])));
	});

	it("give a statement the words of the owner's page", () => {
		expect(SHOWN).toEqual({
			action: STATEMENT_ACTION,
			target: STATEMENT_TARGET,
			ground: STATEMENT_GROUND,
			text: { person: STATEMENTS_TEXT.person, software: STATEMENTS_TEXT.software },
			labels: {
				decision: STATEMENTS_TEXT.decision,
				about: STATEMENTS_TEXT.about,
				ground: STATEMENTS_TEXT.ground,
				reference: STATEMENTS_TEXT.reference,
				facts: STATEMENTS_TEXT.facts,
				maker: STATEMENTS_TEXT.maker,
				redress: STATEMENTS_TEXT.redress
			}
		});
	});

	it('count characters as the form of the report does', () => {
		for (const [text, max] of [
			['', 500],
			['abc', 5000],
			['\u{1F600}x', 500],
			['x'.repeat(1234), 5000]
		] as const)
			expect(counted(text, max)).toBe(counter(text, max));
	});
});
