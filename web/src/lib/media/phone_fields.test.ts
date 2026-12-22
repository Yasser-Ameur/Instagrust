// The phone rules of the new post and profile settings pages as rendered: the keyboard each field
// opens, words that fit a touch screen, and a way back from a deep screen.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import NewPostPage from '../../routes/(app)/new/+page.svelte';
import ProfilePage from '../../routes/(app)/settings/profile/+page.svelte';

const tag = (html: string, id: string) =>
	new RegExp(`<(input|textarea)[^>]*id="${id}"[^>]*>`).exec(html)?.[0] ?? '';

describe('new post page on a phone', () => {
	const html = render(NewPostPage, { props: {} }).body;

	it('tells a touch screen to choose a photo and keeps the drag sentence for pointers', () => {
		expect(html).toMatch(/class="pointer-only[^"]*"[^>]*>Drag a photo here, or choose one\./);
		expect(html).toMatch(/class="touch-only[^"]*"[^>]*>Choose a photo or take one\./);
	});

	it('holds room for the storage line, which arrives after the page and moved the caption 42 px', () => {
		const source = readFileSync(
			fileURLToPath(new URL('../../routes/(app)/new/+page.svelte', import.meta.url)),
			'utf8'
		);
		expect(html).toMatch(/<p[^>]*id="new-usage"[^>]*class="[^"]*usage/);
		expect(source).toMatch(/\.usage \{[^}]*min-block-size: 2lh/);
	});

	it('opens a sentence keyboard with a return key for the caption', () => {
		const caption = tag(html, 'new-caption');
		expect(caption).toContain('autocapitalize="sentences"');
		expect(caption).toContain('enterkeyhint="enter"');
	});
});

describe('profile settings page on a phone', () => {
	const html = render(ProfilePage, { props: {} }).body;

	it('capitalises words in the name and sentences in the bio', () => {
		const name = tag(html, 'profile-display-name');
		expect(name).toContain('autocapitalize="words"');
		expect(name).toContain('enterkeyhint="next"');
		const bio = tag(html, 'profile-bio');
		expect(bio).toContain('autocapitalize="sentences"');
		expect(bio).toContain('enterkeyhint="enter"');
	});

	it('has a Back control like the other deep screens', () => {
		expect(html).toMatch(/<a[^>]*class="back[^"]*"[^>]*>[\s\S]*Back/);
	});
});
