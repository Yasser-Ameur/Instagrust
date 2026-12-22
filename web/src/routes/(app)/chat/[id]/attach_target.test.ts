// The attach button of the reply composer is a target of 44 px, whatever the screen; the circle
// people see stays 32 px, drawn behind the icon. Read as text, since the tests run without a DOM;
// the measure in Chromium at 320 px wide is in the report of the change that made it.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

describe('the attach button of the reply composer', () => {
	const page = readFileSync(new URL('./Thread.svelte', import.meta.url), 'utf8');
	const rule = (selector: string) => {
		const at = page.indexOf(`\n\t${selector} {`);
		return at < 0 ? '' : page.slice(at, page.indexOf('\n\t}', at));
	};

	it('is a box of 44 px both ways', () => {
		expect(rule('.round')).toMatch(/inline-size: var\(--touch\);/);
		expect(rule('.round')).toMatch(/block-size: var\(--touch\);/);
		expect(rule('.round')).toMatch(/min-inline-size: var\(--touch\);/);
		expect(rule('.round')).not.toMatch(/\b32px/);
	});

	it('draws the same 32 px circle, centred in the box, with the margins that keep its place', () => {
		expect(rule('.round::before')).toMatch(/inset: 6px;/);
		expect(rule('.round::before')).toMatch(/background: var\(--accent\);/);
		expect(rule('.round')).toMatch(/margin-inline: -6px 0;/);
		expect(page).not.toMatch(/\.round::after/);
	});

	it('is a square box, the circle only drawn behind the icon, and reaches no neighbour', () => {
		// A radius on the box would cut the corners of the target (the button rule gives 22px, so the
		// box says 0); only the pseudo element is round.
		expect(rule('.round')).toMatch(/border-radius: 0;/);
		expect(rule('.round::before')).toMatch(/border-radius: 50%;/);
		// The one margin is at the start, over the padding of the row; at the end the field begins
		// where the box ends, so no target lies over another.
		expect(rule('.round')).not.toMatch(/margin-inline-end|margin-right/);
		expect(rule('.round')).not.toMatch(/margin-inline: -6px;/);
	});
});
