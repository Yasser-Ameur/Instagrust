// The thread's band of cards (a warning, a stuck group, a changed key, a request, a closed chat)
// takes no room in the page: it is laid over the message list from a sticky anchor of no height,
// so its arrival moves no message at any width (the first message sat 388 px lower at 320 px when the
// band came). Read as text, since the tests run without a DOM; the measure is made in Chromium.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

describe('the thread band', () => {
	const page = readFileSync(new URL('./Thread.svelte', import.meta.url), 'utf8');
	const rule = (selector: string) => {
		const at = page.indexOf(`\n\t${selector} {`);
		return at < 0 ? '' : page.slice(at, page.indexOf('\n\t}', at));
	};

	it('reserves no height that depends on which card is showing', () => {
		expect(page).not.toMatch(/class:room/);
		expect(page).not.toMatch(/\.slot\.room/);
		expect(page).not.toMatch(/24\.25rem|20rem \+|13rem \+/);
	});

	it('anchors the band with a sticky slot of no height, below the sticky header', () => {
		expect(rule('.slot')).toMatch(/position: sticky;/);
		expect(rule('.slot')).toMatch(/inset-block-start: var\(--header-stuck\);/);
		expect(rule('.slot')).toMatch(/block-size: 0;/);
		expect(rule('.slot')).not.toMatch(/min-block-size|padding|gap/);
	});

	it('lays the cards over the list: out of flow, from the top of the anchor, above the messages', () => {
		expect(page).toMatch(/<div class="slot" aria-live="polite">\s*<div class="band">/);
		expect(rule('.band')).toMatch(/position: absolute;/);
		expect(rule('.band')).toMatch(/inset-inline: 0;/);
		expect(rule('.band')).toMatch(/inset-block-start: 0;/);
		expect(rule('.band')).toMatch(/z-index: 1;/);
	});

	// Mutant: `position: static` added to .band put the cards back in the flow, and the first
	// assertion above still saw the earlier `position: absolute`. The band has one position, the
	// absolute one, in its rule and in every other rule that names it.
	it('gives the band exactly one position, and no other rule moves it back into the flow', () => {
		expect(rule('.band').match(/position:/g)).toHaveLength(1);
		const rules = [...page.matchAll(/(^|\n)[^\n{}]*\.band\b[^{}]*\{([^}]*)\}/g)];
		for (const [, , body] of rules) {
			expect(body).not.toMatch(/position:\s*(static|relative|sticky|fixed)/);
		}
		expect(rule('.slot').match(/position:/g)).toHaveLength(1);
	});

	it('keeps a tall band reachable: it scrolls inside the room the screen leaves', () => {
		expect(rule('.band')).toMatch(/max-block-size: calc\(100dvh - var\(--chrome-block\)[^;]*\);/);
		expect(rule('.band')).toMatch(/overflow-y: auto;/);
	});

	it('draws each card opaque, so the messages under it do not show through', () => {
		expect(rule('.card')).toMatch(/background: var\(--surface\);/);
		expect(rule('.band .status')).toMatch(/background: var\(--bg\);/);
	});
});
