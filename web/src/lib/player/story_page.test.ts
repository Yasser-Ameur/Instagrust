// The story viewer's page as laid out: the whole screen on a phone, a 9:16 stage on a wider one,
// the segmented bars, who posted, Close at the top and the buttons and keys that were there before.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const page = readFileSync(
	new URL('../../routes/(app)/stories/[id]/+page.svelte', import.meta.url),
	'utf8'
);

describe('the story viewer page', () => {
	it('fills the screen over the bars of the app, and hides them from the keyboard', () => {
		expect(page).toMatch(/\.viewer \{[^}]*position: fixed;\s*inset: 0;/);
		expect(page).toMatch(/:global\(\.app:has\(\.viewer\) :is\(\.bar, \.tabs, aside, footer\)\)/);
		expect(page).toMatch(/visibility: hidden/);
	});

	it('is a 9:16 stage on a near black screen from 768 px', () => {
		expect(page).toMatch(/@media \(min-width: 768px\) \{[^@]*background: #0a0a0a;/);
		expect(page).toMatch(/calc\(\(100dvh - 32px\) \* 9 \/ 16\)/);
	});

	it('draws one progress segment per story, hidden from assistive technology', () => {
		expect(page).toMatch(/<ol class="bars" aria-hidden="true">\s*\{#each stories as s, i/);
		expect(page).toMatch(/Story \{current \+ 1\} of \{stories\.length\}/);
	});

	it('shows who posted and when, top left, and Close top right with its name', () => {
		const top =
			/<div class="top">([\s\S]*?)<\/div>\s*\{#if viewer\.failure\}/.exec(page)?.[1] ?? '';
		expect(top.indexOf('<Avatar')).toBeGreaterThan(-1);
		expect(top.indexOf('<time')).toBeGreaterThan(top.indexOf('<Avatar'));
		expect(top.indexOf('class="close"')).toBeGreaterThan(top.indexOf('<time'));
		expect(top).toMatch(/aria-label="Close"/);
		expect(top).toMatch(/Stories of /);
	});

	it('keeps the buttons and keys that were there, each with its name', () => {
		for (const name of ['Previous story', 'Next story', 'Sound'])
			expect(page).toContain(`aria-label="${name}"`);
		expect(page).toMatch(/viewer\.paused \? 'Play stories' : 'Pause stories'/);
		expect(page).toContain('Watch again');
		expect(page).toMatch(/event\.key === 'ArrowRight'/);
		expect(page).toMatch(/event\.key === 'ArrowLeft'/);
		expect(page).toMatch(/event\.key === ' '/);
	});

	it('closes on a swipe down, to the same place as Close', () => {
		expect(page).toMatch(/storyPress\([\s\S]*?\(\) => void goto\('\/stories'\)/);
		expect(page).toMatch(/class="close" href="\/stories"/);
	});

	it('keeps the safe areas clear at the top and the foot', () => {
		expect(page).toMatch(/env\(safe-area-inset-top\)/);
		expect(page).toMatch(/env\(safe-area-inset-bottom\)/);
	});
});
