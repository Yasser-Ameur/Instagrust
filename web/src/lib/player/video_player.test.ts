// A ready video renders its player: the poster with a named Play button, muted and inline, loading
// nothing before it is wanted. In a post the player's code itself waits until a video slide needs
// it, the poster standing in its place (lazy_player.test.ts says what happens when it never comes).
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { MediaView } from '#lib/api/types.ts';
import PostMedia from '#lib/components/PostMedia.svelte';
import VideoPlayer from '#lib/components/VideoPlayer.svelte';

const video = (over: Partial<MediaView> = {}): MediaView => ({
	id: '7',
	kind: 'video',
	state: 'ready',
	failure: null,
	width: 720,
	height: 1280,
	duration_ms: 12_000,
	thumbhash: null,
	renditions: [],
	poster: { url: 'https://media.example.org/m/p.jpg', width: 720, height: 1280 },
	hls: 'https://media.example.org/m/master.m3u8',
	...over
});

describe('VideoPlayer', () => {
	it('shows the poster with a Play button and loads no stream yet', () => {
		const html = render(VideoPlayer, { props: { media: video(), label: 'Video' } }).body;
		const tag = /<video[^>]*>/.exec(html)?.[0] ?? '';
		expect(tag).toContain('poster="https://media.example.org/m/p.jpg"');
		expect(tag).toContain('preload="none"');
		expect(tag).toMatch(/\smuted/);
		expect(tag).toContain('playsinline');
		expect(tag).toContain('aria-label="Video"');
		expect(tag).not.toMatch(/\ssrc=/);
		expect(tag).not.toMatch(/\scontrols/);
		expect(html).toMatch(/<button[^>]*aria-label="Play Video"/);
	});

	it('keeps Play over a story the browser refused to play, which is stopped but on screen', () => {
		// The props the stories page passes while its story is stopped (a refused play() pauses it).
		const props = { media: video(), label: 'Story 1 of 3', surface: 'reels' as const };
		const story = { ...props, active: false, hold: true, controls: false };
		expect(render(VideoPlayer, { props: story }).body).toMatch(/aria-label="Play Story 1 of 3"/);
	});

	it('offers no Play on a neighbouring reel, out of view', () => {
		const props = { media: video(), label: 'Reel by ana', surface: 'reels' as const };
		const neighbour = { ...props, active: false, hold: true, shown: false };
		expect(render(VideoPlayer, { props: neighbour }).body).not.toContain('Play Reel by ana');
		const onScreen = { ...props, active: true, hold: true, shown: true };
		expect(render(VideoPlayer, { props: onScreen }).body).toContain('Play Reel by ana');
	});

	it('marks a reel and loops it', () => {
		const html = render(VideoPlayer, {
			props: { media: video(), label: 'Reel by ana', surface: 'reels', loop: true }
		}).body;
		const tag = /<video[^>]*>/.exec(html)?.[0] ?? '';
		expect(tag).toContain('data-surface="reels"');
		expect(tag).toContain('loop');
	});

	it('keeps a poster that is not http or https out of the page', () => {
		const media = video({ poster: { url: 'javascript:alert(1)', width: 1, height: 1 } });
		const html = render(VideoPlayer, { props: { media, label: 'Video' } }).body;
		expect(/<video[^>]*>/.exec(html)?.[0]).not.toContain('poster=');
	});
});

describe('video in PostMedia', () => {
	it('holds the slide with the video poster until the player has loaded', () => {
		const html = render(PostMedia, { props: { media: [video()] } }).body;
		expect(html).toMatch(/<img[^>]*src="https:\/\/media\.example\.org\/m\/p\.jpg"[^>]*alt="Video"/);
		expect(html).not.toContain('<video');
	});

	it('says in words that a video is still processing', () => {
		const html = render(PostMedia, {
			props: { media: [video({ state: 'processing', hls: null, poster: null })] }
		}).body;
		expect(html).toContain('This video is still processing.');
		expect(html).not.toContain('<video');
	});
});
