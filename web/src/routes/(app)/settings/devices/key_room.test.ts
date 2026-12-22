// The own key sentence arrives after a slow rotation check; the room for it is reserved, so the
// page does not grow when it comes. A measurement showed the empty alert at 0 px and the sentence
// at 146 px (320 wide), 122 px (360 and 390) and 74 px (768), each with a margin of --space-4
// (16 px) under it. The reserved room is checked here from the page's own CSS, for those widths.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const page = readFileSync(new URL('./+page.svelte', import.meta.url), 'utf8');
const MARGIN = 16;
const MEASURED: [width: number, height: number][] = [
	[320, 146],
	[360, 122],
	[390, 122],
	[768, 74]
];

// The min-block-size of .key-room at a viewport width: the last rule whose min-width matches.
function reserved(width: number): number {
	const rules = [
		...page.matchAll(
			/(?:@media \(min-width: (\d+)px\) \{\s*)?\.key-room \{\s*min-block-size: calc\(([\d.]+)rem \+ var\(--space-4\)\);\s*\}/g
		)
	];
	let found = 0;
	for (const [, from, rem] of rules) {
		if (from === undefined || width >= Number(from)) found = Number(rem) * 16 + MARGIN;
	}
	return found;
}

describe('the room reserved for the own key sentence', () => {
	it('puts the alert in a wrapper that keeps its room whether the sentence is there or not', () => {
		expect(page).toMatch(
			/<div class="key-room">\s*<p class="auth-alert" role="alert">\{keyWarning\(userId\) \? DEVICES_TEXT\.keyChanged : ''\}<\/p>\s*<\/div>/
		);
	});

	for (const [width, height] of MEASURED) {
		it(`covers the sentence and its margin at ${width} px wide`, () => {
			expect(reserved(width)).toBeGreaterThanOrEqual(height + MARGIN);
		});
	}

	it('reserves no more than the sentence needs at the widest measured width', () => {
		expect(reserved(768)).toBeLessThanOrEqual(74 + MARGIN + 8);
	});
});
