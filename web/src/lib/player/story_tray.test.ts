// The story tray as it first renders: a fixed row that always offers to make a story and says it
// is loading, so its arrival moves nothing below it.
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import StoryTray from '#lib/components/StoryTray.svelte';

describe('StoryTray', () => {
	const html = render(StoryTray, { props: {} }).body;

	it('is a labelled region whose first cell makes a story', () => {
		expect(html).toMatch(/<section[^>]*aria-labelledby="tray-title"/);
		expect(html).toMatch(/<h2[^>]*id="tray-title"[^>]*>Stories<\/h2>/);
		expect(html).toMatch(/<a[^>]*href="\/new\/capture\?kind=story"[^>]*>[\s\S]*Your story/);
	});

	it('says it is loading in a status region', () => {
		expect(html).toMatch(/role="status"[^>]*>Loading stories/);
	});
});
