// The stories row of the home page: the viewer's own tile first, a ring that is new or seen and
// says so in words, and the source rules that keep the row inside the page.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import StoriesStrip from '#lib/components/StoriesStrip.svelte';
import type { StoryTrayEntry, UserBrief } from '#lib/api/types.ts';

const user = (id: string, username: string): UserBrief =>
	({ id, username, display_name: username, avatar: null, is_private: false }) as UserBrief;
const entry = (id: string, name: string, n = 2): StoryTrayEntry => ({
	user: user(id, name),
	latest_story_at: '2026-01-02T10:00:00Z',
	story_count: n
});
const me = user('1', 'ada');

describe('the stories row', () => {
	it("starts with the viewer's own tile, which adds a story when there is none", () => {
		const out = render(StoriesStrip, {
			props: { entries: [entry('2', 'bo')], viewer: me, seen: {} }
		}).body;
		const first = /<li[^>]*>([\s\S]*?)<\/li>/.exec(out)?.[1] ?? '';
		expect(first).toMatch(/href="\/new\/capture\?kind=story"/);
		expect(first).toContain('Your story');
		expect(first).toContain('add a story');
		expect(first).toMatch(/class="plus[ "]/);
	});

	it('shows the own story as a ring to open when there is one, without the plus', () => {
		const out = render(StoriesStrip, {
			props: { entries: [entry('1', 'ada'), entry('2', 'bo')], viewer: me, seen: {} }
		}).body;
		expect(out).toMatch(/href="\/stories\/1"[\s\S]*Your story/);
		expect(out).not.toMatch(/class="plus[ "]/);
		expect(out.match(/<li[^>]*>/g)).toHaveLength(2);
	});

	it('marks a ring new or seen in words as well as colour, and counts stories', () => {
		const out = render(StoriesStrip, {
			props: {
				entries: [entry('2', 'bo', 1), entry('3', 'cy', 3)],
				viewer: me,
				seen: { '2': '2026-01-02T10:00:00Z' }
			}
		}).body;
		expect(out).toMatch(/ring seen/);
		expect(out).toMatch(/ring new/);
		expect(out).toMatch(/, 1\s+story, seen/);
		expect(out).toMatch(/, 3\s+stories, new/);
	});

	it('holds only the own tile when nobody has a story, and nothing without a viewer', () => {
		expect(
			render(StoriesStrip, { props: { entries: [], viewer: me, seen: {} } }).body.match(
				/<li[^>]*>/g
			)
		).toHaveLength(1);
		expect(
			render(StoriesStrip, { props: { entries: [], viewer: null, seen: {} } }).body
		).not.toMatch(/<li[ >]/);
	});

	it('scrolls sideways inside itself, snaps, hides its scrollbar and uses the two tone ring', () => {
		const src = readFileSync(new URL('../components/StoriesStrip.svelte', import.meta.url), 'utf8');
		expect(src).toMatch(/contain: inline-size/);
		expect(src).toMatch(/scroll-snap-type: x proximity/);
		expect(src).toMatch(/scrollbar-width: none/);
		expect(src).toMatch(/mask-image/);
		expect(src).toMatch(/linear-gradient\(45deg, var\(--ring-from\), var\(--ring-to\)\)/);
		expect(src).toMatch(/size=\{66\}/);
		expect(src).toMatch(/\.name \{[^}]*font-size: var\(--text-meta\)/);
	});

	it('brings a tile focused by the keyboard wholly into the row', () => {
		const source = readFileSync(
			new URL('../components/StoriesStrip.svelte', import.meta.url),
			'utf8'
		);
		expect(source).toMatch(/scrollIntoView\(\{ block: 'nearest', inline: 'nearest' \}\)/);
		// Every tile carries it: the own tile in both of its forms and each followed user's.
		expect(source.match(/onfocus=\{reveal\}/g)).toHaveLength(3);
	});
});
