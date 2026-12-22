// What a user wrote is shown to a moderator as text and nothing else: no markup, no link, no media
// that loads or plays by itself, every hidden character marked, every name inside bdi, and the
// reporter nowhere.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { MediaView, PostView, UserBrief } from '#lib/api/types.ts';
import type { ModReport } from '#lib/mod/api.ts';
import Content from './Content.svelte';
import Inert from './Inert.svelte';
import Media from './Media.svelte';

const HOSTILE =
	'<script>window.__pwn=1</script><img src=x onerror="window.__pwn=2"> [x](javascript:window.__pwn=3) ' +
	'‮evil‬ a‍b​c';
const strip = (s: string): string => s.replace(/<!--.*?-->/g, '');
const user = (display_name: string): UserBrief => ({
	id: '5',
	username: 'ada_l',
	display_name,
	avatar: null,
	is_private: false
});
const video: MediaView = {
	id: '1',
	kind: 'video',
	state: 'ready',
	failure: null,
	width: 720,
	height: 1280,
	duration_ms: 4000,
	thumbhash: null,
	renditions: [{ url: '/m/v/1.mp4', width: 720, height: 1280 }],
	poster: { url: '/m/p/1.jpg', width: 720, height: 1280 },
	hls: null
};
const image: MediaView = {
	...video,
	id: '2',
	kind: 'image',
	renditions: [{ url: '/m/i/2.jpg', width: 800, height: 600 }],
	poster: null
};
const post = (caption: string, media: MediaView[] = []): PostView => ({
	id: '9',
	author: user(HOSTILE),
	kind: 'photo',
	state: 'published',
	caption,
	media,
	created_at: '2026-12-01T10:00:00Z',
	published_at: null,
	expires_at: null,
	counts: { likes: 0, comments: 0 },
	liked: false
});
const report = (over: Partial<ModReport> = {}): ModReport => ({
	id: '3',
	source: 'user_report',
	category: 'terms_spam',
	explanation: HOSTILE,
	target_type: 'post',
	target_id: '9',
	target_url: null,
	message: null,
	created_at: '2026-12-01T10:00:00Z',
	...over
});

describe('inert text', () => {
	it('escapes markup and never makes an element of it', () => {
		const out = strip(render(Inert, { props: { text: HOSTILE } }).body);
		expect(out).toContain('&lt;script>');
		expect(out).toContain('&lt;img src=x onerror=');
		expect(out).not.toMatch(/<script|<img|<a\b|href=/);
	});

	it('shows a right to left override, joiners and zero width characters as markers', () => {
		const out = strip(render(Inert, { props: { text: HOSTILE } }).body);
		for (const label of ['U+202E', 'U+202C', 'U+200D', 'U+200B']) expect(out).toContain(label);
		for (const ch of ['‮', '‬', '‍', '​']) expect(out).not.toContain(ch);
	});

	it('sits in bdi', () => {
		expect(strip(render(Inert, { props: { text: 'x' } }).body)).toMatch(
			/^<bdi class="[^"]*">x<\/bdi>$/
		);
	});
});

describe('the reported content', () => {
	const html = (props: Parameters<typeof Content>[1] extends infer P ? P : never): string =>
		strip(render(Content, { props }).body);

	it('shows a post with hostile caption and author as inert text in bdi, with no link', () => {
		const out = html({ report: report(), target: post(HOSTILE) });
		expect(out).not.toMatch(/<script|<img|<a\b|href=|<video|<iframe/);
		expect((out.match(/<bdi/g) ?? []).length).toBeGreaterThanOrEqual(3);
		expect(out).toContain('U+202E');
		expect(out).not.toContain('‮');
	});

	it('shows a comment and an account the same way', () => {
		const comment = html({
			report: report({ target_type: 'comment' }),
			target: { id: '4', post_id: '9', author: user(HOSTILE), body: HOSTILE, created_at: 'x' }
		});
		const account = html({ report: report({ target_type: 'user' }), target: user(HOSTILE) });
		for (const out of [comment, account]) {
			expect(out).not.toMatch(/<script|<img|<a\b|href=/);
			expect(out).toContain('U+202E');
		}
	});

	it('says the content is gone when the server holds none', () => {
		expect(html({ report: report(), target: null })).toContain('not there any more');
	});

	it('never names a reporter: the page holds only the fields of the report that the server sends', () => {
		const out = html({ report: report(), target: post('x') });
		expect(out).not.toMatch(/reporter/i);
	});
});

describe('media', () => {
	const html = (media: MediaView[]): string => strip(render(Media, { props: { media } }).body);

	it('loads nothing and plays nothing until Show is tapped', () => {
		const out = html([image, video]);
		expect(out).not.toMatch(/<img|<video|<source|autoplay|src=/);
		expect(out).toContain('Show');
		expect(out).toContain('aria-expanded="false"');
	});

	it('is written with no autoplay, no inline handler and no HTML injection', () => {
		const source = readFileSync(new URL('./Media.svelte', import.meta.url), 'utf8');
		expect(source).not.toMatch(/\sautoplay[\s=>]|\smuted[\s=>]|\{@html/);
		expect(source).toMatch(/preload="none"/);
		expect(source).toMatch(/controls/);
	});
});

describe("every file of the moderators' screens", () => {
	const roots = [
		fileURLToPath(new URL('./', import.meta.url)),
		fileURLToPath(new URL('../../../lib/mod/', import.meta.url))
	];
	const files = roots.flatMap((root) =>
		(readdirSync(root, { recursive: true, encoding: 'utf8' }) as string[])
			.map((f) => join(root, f))
			.filter((f) => statSync(f).isFile() && /\.(svelte|ts)$/.test(f) && !/\.test\.ts$/.test(f))
	);

	it('finds the files', () => expect(files.length).toBeGreaterThan(10));

	it.each(files.map((f) => [f.split(/[\\/]/).slice(-3).join('/'), f]))(
		'%s writes no HTML and no inner HTML',
		(_n, file) => {
			const source = readFileSync(file, 'utf8');
			expect(source).not.toMatch(
				/\{@html|innerHTML|outerHTML|insertAdjacentHTML|document\.write|eval\(/
			);
		}
	);
});
