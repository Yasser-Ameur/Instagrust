// The create photo post page as rendered, the post request, and the sparse progress announcements.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import NewPostPage from '../../routes/(app)/new/+page.svelte';
import { progressAnnouncement } from './messages.ts';
import { createPhotoPost } from './post.ts';

afterEach(() => vi.unstubAllGlobals());

describe('create photo post page', () => {
	const html = render(NewPostPage, { props: {} }).body;

	it('offers a labelled file input for the photo types the browser can turn into JPEG', () => {
		expect(html).toMatch(
			/<input[^>]*type="file"[^>]*id="new-photo"|<input[^>]*id="new-photo"[^>]*type="file"/
		);
		expect(html).toContain('accept="image/jpeg,image/png,image/webp,image/heic,image/heif"');
		expect(html).toMatch(/<label[^>]*for="new-photo"/);
	});

	it('has a labelled caption with its count tied to it, and user text sets its own direction', () => {
		expect(html).toMatch(/<label[^>]*for="new-caption"/);
		const caption = /<textarea[^>]*id="new-caption"[^>]*>/.exec(html)?.[0] ?? '';
		expect(caption).toContain('dir="auto"');
		expect(caption).toMatch(/aria-describedby="[^"]*new-caption-count/);
		expect(html).toMatch(/id="new-caption-count"[^>]*>0 \/ 2,200/);
	});

	it('keeps Share disabled until a photo is uploaded', () => {
		expect(html).toMatch(/<button[^>]*type="submit"[^>]*disabled/);
	});

	it('has a polite live region for progress and status', () => {
		expect(html).toMatch(/role="status"/);
	});
});

describe('progressAnnouncement', () => {
	it('announces every 20 percent and nothing between', () => {
		const said: string[] = [];
		let step = -1;
		for (let sent = 0; sent <= 100; sent += 5) {
			const a = progressAnnouncement(step, sent, 100);
			step = a.step;
			if (a.text) said.push(a.text);
		}
		expect(said).toEqual([
			'Uploading, 0 percent',
			'Uploading, 20 percent',
			'Uploading, 40 percent',
			'Uploading, 60 percent',
			'Uploading, 80 percent',
			'Uploading, 100 percent'
		]);
	});

	it('says a jump past several steps once', () => {
		expect(progressAnnouncement(0, 90, 100)).toEqual({ step: 4, text: 'Uploading, 80 percent' });
		expect(progressAnnouncement(4, 95, 100)).toEqual({ step: 4, text: null });
	});
});

describe('createPhotoPost', () => {
	it('posts kind photo with the caption and the one media id', async () => {
		const sent: { url: string; body: unknown }[] = [];
		vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
			sent.push({ url, body: JSON.parse(String(init.body)) });
			return new Response(JSON.stringify({ id: '77', state: 'processing' }), { status: 201 });
		});
		const post = await createPhotoPost('42', 'hello\nworld');
		expect(post.id).toBe('77');
		expect(sent).toEqual([
			{ url: '/api/v1/posts', body: { kind: 'photo', caption: 'hello\nworld', media_ids: ['42'] } }
		]);
	});
});
