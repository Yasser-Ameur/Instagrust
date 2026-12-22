// Building a date formatter per card was a part of every page of posts arriving on a slow phone.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { PostView } from '#lib/api/types.ts';
import PostCard from './PostCard.svelte';

const post = (id: string): PostView => ({
	id,
	author: { id: '2', username: 'ada', display_name: 'Ada', avatar: null, is_private: false },
	kind: 'photo',
	state: 'published',
	caption: '',
	media: [],
	created_at: '2026-12-01T10:00:00Z',
	published_at: null,
	expires_at: null,
	counts: { likes: 0, comments: 0 },
	liked: false
});

describe('PostCard dates', () => {
	afterEach(() => vi.useRealTimers());

	it('builds its date formatters once for any number of cards, and still shows the date', () => {
		vi.useFakeTimers({ now: new Date('2026-12-20T10:00:00Z') });
		const made = vi.spyOn(Intl, 'DateTimeFormat');
		try {
			let html = '';
			for (let i = 0; i < 20; i++) html = render(PostCard, { props: { post: post(`${i}`) } }).body;
			expect(made.mock.calls.length).toBeLessThanOrEqual(2);
			expect(html).toMatch(/<time[^>]*>Dec 1<\/time>/);
		} finally {
			made.mockRestore();
		}
	});

	it('says how old a recent post is, with the full date and time as its title', () => {
		vi.useFakeTimers({ now: new Date('2026-12-01T10:05:30Z') });
		const html = render(PostCard, { props: { post: post('1') } }).body;
		expect(html).toMatch(
			/<time datetime="2026-12-01T10:00:00Z" title="[^"]*2026[^"]*"[^>]*>5 min<\/time>/
		);
	});
});
