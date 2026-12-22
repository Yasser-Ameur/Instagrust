// The media of a post on the post page: a failure in the words the author's tiles use, and a frame
// that keeps the shape it had while the post was processing (DESIGN 6.5).
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { compile } from 'svelte/compiler';
import { render } from 'svelte/server';
import { medium } from '#lib/feed/test-support.ts';
import PostMedia from './PostMedia.svelte';

describe('PostMedia', () => {
	it('says a failure in the words of the failed tiles', () => {
		const html = render(PostMedia, { props: { media: [medium('failed', 'too_large')] } }).body;
		expect(html).toContain('The file is too large.');
		const unknown = render(PostMedia, { props: { media: [medium('failed')] } }).body;
		expect(unknown).toContain('Processing failed on the server.');
	});

	it('takes the shape of its first photo', () => {
		const html = render(PostMedia, { props: { media: [medium('ready')] } }).body;
		expect(html).toMatch(/--ratio: 0\.8/);
		expect(html).not.toContain('data-fit="contain"');
	});

	it('keeps a shape it is given and contains the photo in it', () => {
		const html = render(PostMedia, { props: { media: [medium('ready')], keepRatio: 1 } }).body;
		expect(html).toMatch(/--ratio: 1;/);
		expect(html).toContain('data-fit="contain"');
	});

	// What the browser runs: the client code and the scoped styles the compiler makes of a component.
	const compiled = (file: string) =>
		compile(readFileSync(new URL(file, import.meta.url), 'utf8'), {
			generate: 'client',
			filename: file
		});

	it('makes new words a new element, so words that change move nothing', () => {
		expect(compiled('./PostMedia.svelte').js.code).toMatch(/\$\.key\([^,]+, \(\) => s\(\)\.text,/);
	});

	it('shows the whole photo in a frame of another shape', () => {
		expect(compiled('./ThumbHashImage.svelte').css?.code).toMatch(
			/\[data-fit='contain'\][^{]* img[^{]*\{\s*object-fit: contain;/
		);
	});
});
