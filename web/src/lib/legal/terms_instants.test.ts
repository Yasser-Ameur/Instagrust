import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { readFileSync } from 'node:fs';
import { FIXED_FIGURES, tokensIn, unknownTokens } from './tokens.ts';

vi.mock('#lib/meta.ts', async () => {
	const { legalMeta } = await import('../../../test/fixtures/legal_meta.ts');
	return {
		keptMeta: () => legalMeta(),
		loadMeta: () => Promise.resolve(legalMeta()),
		refreshMeta: () => Promise.resolve(legalMeta())
	};
});

vi.mock('$app/state', () => ({
	page: {
		get params() {
			return { page: 'terms' };
		},
		url: new URL('http://localhost/legal/terms')
	}
}));

const { default: Page } = await import('../../routes/legal/[page]/+page.svelte');
const body = render(Page, { props: {} }).body.replace(/<!--.*?-->/g, '');
const text = body.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ');
const source = readFileSync(
	new URL('../../content/legal/terms.md', import.meta.url),
	'utf8'
).replace(/\r\n/g, '\n');

// The terms say what an instant is under the rules of a post, that the photo is not end to end
// encrypted, and what a report keeps; the figures are tokens, pinned to the code or read from /meta.
describe('the instants paragraph of the terms', () => {
	const paragraph = (() => {
		const at = source.indexOf('An instant, the photo');
		return at < 0 ? '' : source.slice(at, source.indexOf('\n\n', at));
	})();

	it('is there, and says an instant is content like a post that anyone who opened it can report', () => {
		expect(paragraph).not.toBe('');
		expect(text).toContain('is content like a post');
		expect(text).toContain('anyone who opened it can report it, and a moderator can remove it');
	});

	it('says the photo is not end to end encrypted and that a screen can still be captured', () => {
		expect(text).toContain('An instant is not end to end encrypted: the server can read the photo');
		expect(text).toContain('a moderator sees it when it is reported');
		expect(text).toContain('can still capture their screen');
	});

	it('says what a report keeps, with the days from the server', () => {
		expect(text).toContain('kept for moderators for up to 60 days after the report');
	});

	it('types no figure: the hours and the evidence days are tokens, the hours pinned to the code', () => {
		expect(paragraph).toContain('{{instant_hours}}');
		expect(paragraph).toContain('{{evidence_days}}');
		expect(paragraph).not.toMatch(/\b\d+[ -](?:day|hour|week|month|year)s?\b/i);
		expect(unknownTokens(paragraph)).toEqual([]);
		for (const name of tokensIn(paragraph)) {
			expect(name in FIXED_FIGURES || name === 'evidence_days', name).toBe(true);
		}
		expect(text).toContain('in the 24 hours after you send it');
	});
});
