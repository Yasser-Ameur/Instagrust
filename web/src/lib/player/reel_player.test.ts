// One reel as rendered, and the reels page before its first page arrives.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { PostView } from '#lib/api/types.ts';
import ReelPlayer from '#lib/components/ReelPlayer.svelte';
import ReelsPage from '../../routes/(app)/reels/+page.svelte';

const reel = (over: Partial<PostView['media'][0]> = {}): PostView => ({
	id: '5',
	author: { id: '2', username: 'ana', display_name: 'Ana', avatar: null, is_private: false },
	kind: 'reel',
	state: 'published',
	caption: 'By the lake',
	media: [
		{
			id: '9',
			kind: 'video',
			state: 'ready',
			failure: null,
			width: 720,
			height: 1280,
			duration_ms: 9000,
			thumbhash: null,
			renditions: [],
			poster: { url: 'https://media.example.org/m/p.jpg', width: 720, height: 1280 },
			hls: 'https://media.example.org/m/master.m3u8',
			...over
		}
	],
	created_at: '2026-12-01T00:00:00Z',
	published_at: '2026-12-01T00:00:00Z',
	expires_at: null,
	counts: { likes: 0, comments: 0 },
	liked: false
});

describe('ReelPlayer overlay controls', () => {
	const html = render(ReelPlayer, {
		props: { post: reel(), active: true, hold: false, position: 1, total: 3 }
	}).body;

	it('names every icon only control', () => {
		expect(html).toMatch(/aria-label="Pause Reel by ana"|aria-label="Play Reel by ana"/);
		expect(html).toMatch(/Turn the sound on/);
		expect(html).toMatch(/aria-pressed="false"/);
		expect(html).toMatch(/aria-label="[^"]*[Cc]omments[^"]*"|>[^<]*[Cc]omments[^<]*</);
		expect(html).toMatch(/Share/);
		expect(html).toMatch(/aria-label="More options"/);
	});

	it('shows the author and the caption over the picture, and a thin progress line', () => {
		expect(html).toMatch(/<a[^>]*href="\/u\/ana"/);
		expect(html).toContain('By the lake');
		expect(html).toMatch(/class="[^"]*progress/);
	});

	it('says the sound is on when it is', () => {
		const on = render(ReelPlayer, {
			props: { post: reel(), active: true, hold: false, position: 1, total: 3, muted: false }
		}).body;
		expect(on).toMatch(/Turn the sound off/);
	});
});

describe('ReelPlayer', () => {
	it('names the reel with its place, links its author and lets the caption set its direction', () => {
		const html = render(ReelPlayer, {
			props: { post: reel(), active: false, hold: false, position: 2, total: 7 }
		}).body;
		expect(html).toMatch(/<article[^>]*aria-label="Reel by ana, 2 of 7"/);
		expect(html).toMatch(/<a[^>]*href="\/u\/ana"/);
		expect(html).toMatch(/<p[^>]*dir="auto"[^>]*>By the lake<\/p>/);
		// The player's code loads on its own; a box of the same size holds its place until then.
		expect(html).not.toContain('<video');
	});

	it('keeps a reel out of view out of the tab order, so its Try again is no tab stop, and the one on screen in it', () => {
		const props = { post: reel(), hold: false, position: 2, total: 7 };
		const off = render(ReelPlayer, { props: { ...props, active: false } }).body;
		expect(off).toMatch(/<div class="still[^"]*"[^>]*\binert\b/);
		const on = render(ReelPlayer, { props: { ...props, active: true } }).body;
		expect(on).toMatch(/<div class="still/);
		expect(on).not.toMatch(/\binert\b/);
	});

	it('says in words what a reel that cannot play is', () => {
		const processing = render(ReelPlayer, {
			props: {
				post: reel({ state: 'processing', hls: null }),
				active: true,
				hold: true,
				position: 1,
				total: 1
			}
		}).body;
		expect(processing).toContain('This reel is still processing.');
		const failed = render(ReelPlayer, {
			props: {
				post: reel({ state: 'failed', failure: 'not_vertical', hls: null }),
				active: true,
				hold: true,
				position: 1,
				total: 1
			}
		}).body;
		expect(failed).toContain('This reel cannot be shown here.');
	});
});

describe('reels page', () => {
	it('has its heading, a way to make a reel and a loading status', () => {
		const html = render(ReelsPage, { props: {} }).body;
		expect(html).toMatch(/<h1[^>]*>Reels<\/h1>/);
		expect(html).toMatch(
			/<a[^>]*href="\/new\/capture\?kind=reel"[^>]*>[\s\S]*New reel[\s\S]*<\/a>/
		);
		expect(html).toMatch(/role="status"[^>]*>Loading/);
	});
});

describe('the more button of a caption', () => {
	it('is itself 44 px tall, its padding made good by an equal negative margin', () => {
		const source = readFileSync(
			new URL('../components/ReelPlayer.svelte', import.meta.url),
			'utf8'
		);
		const rule = /\n\t\.more \{([^}]*)\}/.exec(source)?.[1] ?? '';
		expect(rule).toMatch(/min-block-size: var\(--touch\)/);
		expect(rule).toMatch(/padding: 13px 8px/);
		expect(rule).toMatch(/margin: -13px -8px/);
	});
});
