import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import ThumbHashImage from './ThumbHashImage.svelte';
import { cachedPlaceholder, clearPlaceholders, decodePlaceholder } from './placeholder.ts';

function image(thumbhash: string) {
	return {
		thumbhash,
		width: 100,
		height: 100,
		renditions: [{ url: 'https://media.example.org/m/x.webp', width: 100, height: 100 }]
	};
}

describe('ThumbHashImage', () => {
	it('paints a placeholder already decoded at once', () => {
		decodePlaceholder('4BcCZZJ2h3dweHh3h3iHh4aAZwh3');
		const { body } = render(ThumbHashImage, {
			props: { image: image('4BcCZZJ2h3dweHh3h3iHh4aAZwh3'), alt: '' }
		});
		// Drawn from the decoded pixels on a small canvas: no PNG is encoded, no data: URL made.
		expect(body).toMatch(/<canvas[^>]*width="\d+"[^>]*height="\d+"/);
		expect(body).not.toContain('data:image');
		clearPlaceholders();
	});

	it('leaves a placeholder not decoded yet to idle time, off the render', () => {
		clearPlaceholders();
		const { body } = render(ThumbHashImage, {
			props: { image: image('4BcCZZJ2h3dweHh3h3iHh4aAZwh3'), alt: '' }
		});
		// The canvas is there, empty, for the pixels to be drawn on once decoded.
		expect(body).toMatch(/<canvas[^>]*width="0"[^>]*height="0"/);
		expect(cachedPlaceholder('4BcCZZJ2h3dweHh3h3iHh4aAZwh3')).toBeUndefined();
		expect(body).toContain('data-thumbhash-placeholder');
	});

	it.each([
		['an empty hash', ''],
		['text that is not base64', 'not base64 at all!'],
		['a hash shorter than five bytes', 'AAAA']
	])('paints no placeholder for %s', (_name, hash) => {
		const { body } = render(ThumbHashImage, { props: { image: image(hash), alt: '' } });
		expect(body).toMatch(/<canvas[^>]*width="0"[^>]*height="0"/);
		expect(body).toContain('https://media.example.org/m/x.webp');
	});
});
