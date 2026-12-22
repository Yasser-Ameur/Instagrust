import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import PostCard from './PostCard.svelte';
import TwoPosts from '../../../test/fixtures/TwoPosts.svelte';
import type { MediaView, PostView } from '#lib/api/types.ts';

const thumbhash = '4BcCZZJ2h3dweHh3h3iHh4aAZwh3';

function image(id: string): MediaView {
	return {
		id,
		kind: 'image',
		state: 'ready',
		failure: null,
		width: 1080,
		height: 1350,
		duration_ms: null,
		thumbhash,
		renditions: [
			{ url: `https://media.example.org/m/${id}/320.webp`, width: 320, height: 400 },
			{ url: `https://media.example.org/m/${id}/1080.webp`, width: 1080, height: 1350 }
		],
		poster: null,
		hls: null
	};
}

const post: PostView = {
	id: '7310000000000001',
	author: {
		id: '7310000000000002',
		username: 'ada',
		display_name: 'Ada',
		avatar: {
			thumbhash,
			width: 320,
			height: 320,
			renditions: [{ url: 'https://media.example.org/m/av/160.webp', width: 160, height: 160 }]
		},
		is_private: false
	},
	kind: 'photo',
	state: 'published',
	caption: 'Three from the lake',
	media: [image('a1'), image('a2'), image('a3')],
	created_at: '2026-12-01T10:00:00Z',
	published_at: '2026-12-01T10:00:05Z',
	expires_at: null,
	counts: { likes: 3, comments: 1 },
	liked: false
};

function count(haystack: string, needle: string): number {
	return haystack.split(needle).length - 1;
}

describe('PostCard', () => {
	const { body } = render(PostCard, { props: { post } });

	it('renders a ThumbHash placeholder for each of the three images', () => {
		expect(count(body, 'data-media-image')).toBe(3);
		expect(count(body, 'data-thumbhash-placeholder')).toBe(4);
		expect(body).toContain('https://media.example.org/m/a3/1080.webp');
	});

	it("renders the author's Avatar", () => {
		expect(count(body, 'data-avatar')).toBe(1);
		expect(body).toContain('https://media.example.org/m/av/160.webp');
		expect(body).toContain('ada');
	});

	it('renders the caption as text', () => {
		expect(body).toContain('Three from the lake');
	});

	it('escapes markup in the caption', () => {
		const html = render(PostCard, {
			props: { post: { ...post, caption: '<img src=x onerror=alert(1)>' } }
		}).body;
		expect(html).not.toContain('<img src=x');
		expect(html).toContain('&lt;img src=x onerror=alert(1)>');
	});

	it('makes the photo strip a labelled, focusable region with previous and next buttons', () => {
		expect(body).toMatch(/<div[^>]*role="region"[^>]*>/);
		const region = /<div[^>]*role="region"[^>]*>/.exec(body)?.[0] ?? '';
		expect(region).toContain('aria-label="Photos"');
		expect(region).toContain('tabindex="0"');
		expect(body).toContain('aria-label="Previous photo"');
		expect(body).toContain('aria-label="Next photo"');
		expect(body).toContain('Photo 1 of 3');
		expect(body).toContain('aria-live="polite"');
	});

	it('says in words when media is processing or failed', () => {
		const html = render(PostCard, {
			props: {
				post: {
					...post,
					media: [
						{ ...image('p1'), state: 'processing', renditions: [] },
						{ ...image('f1'), state: 'failed', failure: 'too_many_pixels', renditions: [] }
					]
				}
			}
		}).body;
		expect(html).toContain('still processing');
		// The words of the author's failed tiles (failure_words.ts).
		expect(html).toContain('The photo has too many pixels.');
	});

	it('links the date to the post page', () => {
		const time = /<a[^>]*href="([^"]*)"[^>]*>\s*<time[^>]*datetime="2026-12-01T10:00:05Z"/.exec(
			body
		);
		expect(time?.[1]).toBe('/p/7310000000000001');
	});

	it('loads every image lazily unless the card has priority', () => {
		expect(body).not.toContain('fetchpriority');
		expect(count(body, 'loading="eager"')).toBe(0);
		const first = render(PostCard, { props: { post, priority: true } }).body;
		// Only the first photo of the card is the page's first image; the avatar stays lazy.
		expect(count(first, 'fetchpriority="high"')).toBe(1);
		expect(count(first, 'loading="eager"')).toBe(1);
		expect(first.indexOf('fetchpriority="high"')).toBeLessThan(first.indexOf('/m/a2/'));
		expect(first.indexOf('fetchpriority="high"')).toBeGreaterThan(first.indexOf('/m/av/'));
	});

	it('links neither the author nor the date when the username or the id does not check', () => {
		const author = { ...post.author, username: 'not a username!' };
		const html = render(PostCard, { props: { post: { ...post, id: 'x/../y', author } } }).body;
		expect(html).not.toContain('href="/u/');
		expect(html).not.toContain('href="/p/');
		expect(html).toMatch(/<a class="author[^"]*"(?![^>]*href)[^>]*>/);
		expect(html).toMatch(/<time[^>]*datetime="2026-12-01T10:00:05Z"/);
		expect(html).toContain('not a username!');
	});

	it('renders a bad timestamp without throwing', () => {
		const html = render(PostCard, {
			props: { post: { ...post, published_at: 'not a time', created_at: 'also not' } }
		}).body;
		expect(html).toContain('Three from the lake');
		expect(html).not.toContain('Invalid Date');
	});

	it('keeps a whole grapheme as the avatar initial', () => {
		const family = '\u{1F468}‍\u{1F469}‍\u{1F467}';
		const author = { ...post.author, avatar: null, display_name: `${family} Fam` };
		const html = render(PostCard, { props: { post: { ...post, author } } }).body;
		expect(html).toContain(`>${family}</span>`);
	});

	it('marks user text with dir="auto"', () => {
		const caption = /<p[^>]*class="caption[^>]*>/.exec(body)?.[0] ?? '';
		expect(caption).toContain('dir="auto"');
	});

	it('gives each post its own ids when two render on one page', () => {
		const html = render(TwoPosts, { props: { post } }).body;
		const ids = [...html.matchAll(/\sid="([^"]+)"/g)].map((m) => m[1]);
		expect(ids.length).toBeGreaterThanOrEqual(2);
		expect(new Set(ids).size).toBe(ids.length);
	});
});

describe('the card as laid out for the phone and the desktop', () => {
	const read = (name: string) => readFileSync(new URL(`./${name}`, import.meta.url), 'utf8');
	const card = read('PostCard.svelte');
	const html = render(PostCard, {
		props: { post: { ...post, counts: { likes: 1, comments: 12 } } }
	}).body;

	it('has no border and no shadow on the card, and a hairline between cards from 768 px', () => {
		const rule = /\n\t\.post \{([^}]*)\}/.exec(card)?.[1] ?? '';
		expect(rule).not.toMatch(/border|shadow/);
		expect(card).toMatch(
			/@media \(min-width: 768px\) \{\s*\.post \{[^}]*border-block-end: 1px solid var\(--hairline\)/
		);
	});

	it('puts the name, a dot, the time and the three dots in the header', () => {
		const head = /<header class="head[^"]*">([\s\S]*?)<\/header>/.exec(html)?.[1] ?? '';
		expect(head.indexOf('ada')).toBeGreaterThan(-1);
		expect(head.indexOf('·')).toBeGreaterThan(head.indexOf('ada'));
		expect(head.indexOf('<time')).toBeGreaterThan(head.indexOf('·'));
		expect(head).toMatch(/<button[^>]*aria-label="More options"[^>]*aria-haspopup="dialog"/);
		expect(card).toMatch(/\.username \{\s*font-weight: 600/);
		expect(card).toMatch(/size=\{32\}/);
	});

	it("offers Share, then Report on another's post, in the menu, and no report icon in the row", () => {
		const menu = /<dialog[\s\S]*?<\/dialog>/.exec(html)?.[0] ?? '';
		expect(menu).toMatch(/>Share</);
		expect(menu).toMatch(/aria-label="Report this post"/);
		expect(menu).not.toMatch(/>Delete</);
		const row = /<div class="row[^"]*">([\s\S]*?)<\/div>/.exec(html)?.[1] ?? '';
		expect(row).not.toContain('Report');
		expect([...row.matchAll(/visually-hidden[^>]*>([^<]+)</g)].map((m) => m[1])).toEqual([
			'Like',
			'Comments',
			'Share'
		]);
	});

	it('says "N likes" in bold and "View all N comments" as a muted button', () => {
		expect(html).toMatch(/<p class="counts[^"]*"><bdi>1 like<\/bdi><\/p>/);
		expect(html).toMatch(
			/<button[^>]*class="all[^"]*"[^>]*aria-expanded="false"[^>]*>\s*View all 12 comments\s*<\/button>/
		);
		const one = render(PostCard, {
			props: { post: { ...post, counts: { likes: 1, comments: 1 } } }
		}).body;
		expect(one).toMatch(/View 1 comment\s*<\/button>/);
		const none = render(PostCard, {
			props: { post: { ...post, counts: { likes: 1, comments: 0 } } }
		}).body;
		expect(none).not.toContain('View ');
	});

	it('clamps the caption to two lines with a "more" button that opens the rest', () => {
		expect(html).toMatch(
			/<button[^>]*class="more[^"]*"[^>]*aria-expanded="false"[^>]*>\s*more\s*<\/button>/
		);
		expect(card).toMatch(/-webkit-line-clamp: 2;\s*line-clamp: 2;/);
		expect(card).toMatch(/\.caption\.open \{\s*display: block;\s*overflow: visible;/);
		expect(card).toMatch(/onclick=\{\(\) => \(expanded = true\)\}/);
		// The button only shows while the text is cut, and takes no room of its own.
		expect(card).toMatch(/\.more \{[^}]*position: absolute;[^}]*visibility: hidden;/);
		expect(card).toMatch(/\.more\.cut \{\s*visibility: visible;/);
		expect(card).toMatch(/scrollHeight > el\.clientHeight/);
	});

	it('likes on a double tap or double click on a photo only, and never unlikes that way', () => {
		expect(card).toMatch(/onpointerup=\{onPointerUp\}\s+ondblclick=\{likeFromMedia\}/);
		expect(card).toMatch(/closest\('\[data-media-image\]'\)/);
		expect(card).toMatch(/closest\('button, a, input'\)/);
		expect(card).toMatch(/if \(!engagement\.liked\) engagement\.toggle\(requestId\);\s*burst\+\+;/);
		expect(card).toMatch(/if \(e\.pointerType === 'mouse'\) return;/);
		expect(card).toMatch(/\.media \{[^}]*touch-action: manipulation/);
	});

	it('pops a heart that fades, still and brief when motion is reduced', () => {
		expect(card).toMatch(/\.burst \{[^}]*animation: fade-out 600ms/);
		expect(card).toMatch(
			/@media \(prefers-reduced-motion: no-preference\) \{\s*\.burst \{\s*animation: pop-fade 700ms/
		);
		// Nothing shows before the first double tap.
		expect(html).not.toContain('class="burst');
	});

	it("shows a carousel's dots and hides its arrows on a touch screen", () => {
		const dots =
			/<span class="dots[^"]*" aria-hidden="true">([\s\S]*?)<\/span>\s*<\/div>/.exec(html)?.[1] ??
			'';
		expect(dots.match(/<span/g)).toHaveLength(3);
		const media = read('PostMedia.svelte');
		expect(media).toMatch(/@media \(hover: none\) \{\s*\.nav \{\s*display: none/);
		expect(media).toMatch(/sizes="\(min-width: 768px\) 470px, 100vw"/);
		expect(media).toMatch(/border-radius: var\(--radius-media\)/);
	});
});
