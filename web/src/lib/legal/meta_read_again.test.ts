import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The pages that say what the server does with learned ranking read GET /meta again when they
// are shown (refreshMeta), not once for the life of the tab, so a model that aged out while the
// tab stayed open is described as out of use the next time the page is shown.

const source = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

// The four legal pages are one route: going from the terms to the privacy notice keeps the page
// component, so it reads GET /meta again on each change of page and when the tab is shown again,
// not only when it first mounts.
describe('the legal page', () => {
	it('reads GET /meta again on each page and when the tab becomes visible', () => {
		const text = source('../../routes/legal/[page]/+page.svelte');
		expect(text).toMatch(/\$effect\(\(\) => \{[^}]*page\.params\.page[^}]*refreshMeta/s);
		expect(text).toContain('refreshMetaWhenVisible');
	});
});

describe('what states the ranking reads GET /meta again', () => {
	it.each([
		['the legal pages', '../../routes/legal/[page]/+page.svelte'],
		['the Ranked explanation', '../components/RankedIntro.svelte'],
		['the delete screen', '../../routes/(app)/settings/delete/+page.svelte']
	])('%s', (_name, path) => {
		const text = source(path);
		expect(text).toContain('refreshMeta');
		expect(text).not.toMatch(/loadMeta\(\)/);
	});

	// A tab that stays open while the model ages out or the setting changes is told again when it is
	// shown, on every page that states it, through the helper the legal pages use.
	it.each([
		['the legal pages', '../../routes/legal/[page]/+page.svelte'],
		['the Ranked explanation', '../components/RankedIntro.svelte'],
		['the delete screen', '../../routes/(app)/settings/delete/+page.svelte']
	])('%s read it again when the tab becomes visible', (_name, path) => {
		expect(source(path)).toMatch(
			/return refreshMetaWhenVisible\(|onMount\(\(\) => refreshMetaWhenVisible\(/
		);
	});
});
