import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { MediaView, PostView } from '#lib/api/types.ts';
import { post } from '#lib/feed/test-support.ts';
import PostGrid from './PostGrid.svelte';

// The author's own processing and failed posts as the first cells of the profile grid (DESIGN
// 6.5): a badge in words, a failed tile with its cause and a Delete control of a touch target's
// size, a processing tile linking to its post; a tile that published holds its post in its cell.

function medium(state: MediaView['state'], failure: MediaView['failure'] = null): MediaView {
	return {
		id: '5',
		kind: 'image',
		state,
		failure,
		width: null,
		height: null,
		duration_ms: null,
		thumbhash: null,
		renditions: [],
		poster: null,
		hls: null
	};
}

const waiting: PostView = {
	...post('21'),
	state: 'processing',
	published_at: null,
	caption: 'At the lake',
	media: [medium('processing')]
};
const broken: PostView = {
	...post('22'),
	state: 'failed',
	published_at: null,
	caption: '',
	media: [medium('failed', 'corrupt')]
};

const tiles = (posts: PostView[]) => posts.map((p) => ({ post: p, tile: true }));
const html = (props: Record<string, unknown>) =>
	render(PostGrid, {
		props: { posts: [post('3')], lead: tiles([waiting, broken]), ondelete: () => {}, ...props }
	}).body;

describe('the unpublished tiles', () => {
	it('are the first cells of the one grid, before the published posts', () => {
		const out = html({});
		expect(out.match(/<ul/g)).toHaveLength(1);
		expect([...out.matchAll(/data-entry="(\d+)"/g)].map((m) => m[1])).toEqual(['21', '22', '3']);
	});

	it('are each described by the name of their group, which one list cannot hold as its own', () => {
		const out = html({});
		const id = /<span id="([^"]+)" hidden[^>]*>Processing and failed posts<\/span>/.exec(out)?.[1];
		expect(id).toBeTruthy();
		for (const tile of out.matchAll(/<li[^>]*data-entry="2[12]"[^>]*>/g))
			expect(tile[0]).toContain(`aria-describedby="${id}"`);
		expect(/<li[^>]*data-entry="3"[^>]*>/.exec(out)?.[0]).not.toContain('aria-describedby');
	});

	it('hold a published post in the cell its tile had, as any post of the grid', () => {
		const out = render(PostGrid, {
			props: { posts: [post('3')], lead: [{ post: post('21'), tile: false }, ...tiles([broken])] }
		}).body;
		expect([...out.matchAll(/data-entry="(\d+)"/g)].map((m) => m[1])).toEqual(['21', '22', '3']);
		const cell = /<li[^>]*data-entry="21"[^>]*>([\s\S]*?)<\/li>/.exec(out)?.[1] ?? '';
		expect(cell).toMatch(/<a[^>]*href="\/p\/21"/);
		expect(cell).not.toContain('Processing');
	});

	it('badge a processing post in words and link it to its post', () => {
		const tile = /<li[^>]*data-entry="21"[^>]*>([\s\S]*?)<\/li>/.exec(html({}))?.[1] ?? '';
		expect(tile).toMatch(/<a[^>]*href="\/p\/21"/);
		expect(tile).toMatch(/class="badge[^"]*"[^>]*>Processing</);
		expect(tile).toContain('At the lake');
		expect(tile).not.toContain('<button');
	});

	it('give a failed post its badge, its cause and a named Delete, and no link', () => {
		const tile = /<li[^>]*data-entry="22"[^>]*>([\s\S]*?)<\/li>/.exec(html({}))?.[1] ?? '';
		expect(tile).not.toMatch(/<a\b/);
		expect(tile).toMatch(/class="badge[^"]*"[^>]*>Failed</);
		expect(tile).toContain('The file is damaged.');
		expect(tile).toMatch(
			/<button[^>]*type="button"[^>]*aria-label="Delete failed post: Photo post"/
		);
		expect(tile).toMatch(/>\s*Delete\s*</);
	});

	it('mark every post being deleted as busy, several at once', () => {
		const other = { ...broken, id: '23' };
		const out = html({ lead: tiles([waiting, broken, other]), deleting: new Set(['22', '23']) });
		expect([...out.matchAll(/data-delete="(\d+)"[^>]*aria-busy="true"/g)].map((m) => m[1])).toEqual(
			['22', '23']
		);
		expect(html({})).not.toMatch(/aria-busy/);
	});

	it('leave no trace without unpublished posts', () => {
		const out = html({ lead: [] });
		expect(out).not.toContain('Processing and failed posts');
		expect([...out.matchAll(/data-entry="(\d+)"/g)].map((m) => m[1])).toEqual(['3']);
	});

	it('size the Delete control as a touch target 8 px inside its tile, by words not colour', () => {
		const css = readFileSync(new URL('./UnpublishedTile.svelte', import.meta.url), 'utf8');
		const button = /\.delete \{([^}]*)\}/.exec(css)?.[1] ?? '';
		expect(button).toMatch(/min-block-size:\s*var\(--touch\)/);
		expect(button).toMatch(/touch-action:\s*manipulation/);
		expect(/\.failed \{([^}]*)\}/.exec(css)?.[1] ?? '').toMatch(/padding:\s*var\(--space-2\)/);
	});
});
