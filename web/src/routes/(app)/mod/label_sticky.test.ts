// "Plaintext not verified" must stay in view while any of a long message is: the label sticks to
// the top of its figure, under the header, with a background of its own, at every size.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

describe('the label of an unverified message', () => {
	const source = readFileSync(new URL('./MessageText.svelte', import.meta.url), 'utf8');
	const rule = /figcaption \{([^}]*)\}/.exec(source)?.[1] ?? '';

	it('sticks to the top of the figure, below the sticky header', () => {
		expect(rule).toMatch(/position: sticky/);
		expect(rule).toMatch(/inset-block-start: var\(--header-stuck\)/);
	});

	it('has a background of its own, so the text does not show through it', () => {
		expect(rule).toMatch(/background: var\(--(surface|bg|background)\)/);
		expect(rule).toMatch(/z-index: 1/);
	});

	it('is not inside anything that clips or scrolls', () => {
		expect(source).not.toMatch(/overflow:\s*(hidden|auto|scroll)/);
	});
});
