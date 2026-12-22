import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The story page on a wide screen, read from its source.

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const story = read('../routes/(app)/stories/[id]/+page.svelte');

describe('the story page on a wide screen', () => {
	it('keeps the stage and its 32 px buttons inside the window', () => {
		expect(story).toMatch(
			/--stage-w: min\(calc\(100vw - 112px\), calc\(\(100dvh - 32px\) \* 9 \/ 16\)\);/
		);
		expect(story).toMatch(/inset-inline-start: calc\(50% - var\(--stage-w\) \/ 2 - 48px\);/);
		expect(story).toMatch(/inset-inline-end: calc\(50% - var\(--stage-w\) \/ 2 - 48px\);/);
	});

	it('carries the brand mark in a corner from 768 px and not on a phone', () => {
		expect(story).toMatch(/<a class="corner" href=\{resolve\('\/\(app\)'\)\}>/);
		expect(story).toMatch(/\.corner \{\s*display: none;/);
		expect(story).toMatch(/@media \(min-width: 768px\) \{\s*\.corner \{\s*display: inline-flex;/);
	});
	it('keeps only the mark of the corner while the stage fills the width, below 1024 px', () => {
		expect(story).toMatch(
			/@media \(min-width: 768px\) and \(max-width: 1023\.98px\) \{\s*\.corner span \{\s*position: absolute;/
		);
	});
});
