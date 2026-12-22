// Each post kind takes the upload purpose DESIGN 4.4.3 pairs with it, and the post names its kind.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { acceptFor, createPost, mediaKindOf, purposeFor } from './purpose.ts';

afterEach(() => vi.unstubAllGlobals());

describe('purposeFor', () => {
	it('pairs every kind with the purpose the server checks', () => {
		expect(purposeFor('photo', 'image')).toBe('post_image');
		expect(purposeFor('video', 'video')).toBe('post_video');
		expect(purposeFor('reel', 'video')).toBe('reel_video');
		expect(purposeFor('story', 'image')).toBe('post_image');
		expect(purposeFor('story', 'video')).toBe('story_video');
	});

	it('has no purpose for a medium the kind does not take', () => {
		expect(purposeFor('photo', 'video')).toBeNull();
		expect(purposeFor('video', 'image')).toBeNull();
		expect(purposeFor('reel', 'image')).toBeNull();
	});
});

describe('mediaKindOf', () => {
	it('reads the medium from the file type', () => {
		expect(mediaKindOf('image/jpeg')).toBe('image');
		expect(mediaKindOf('video/webm;codecs=vp8')).toBe('video');
		expect(mediaKindOf('Video/MP4')).toBe('video');
		expect(mediaKindOf('application/pdf')).toBeNull();
		expect(mediaKindOf('')).toBeNull();
	});
});

describe('acceptFor', () => {
	it('offers the file types of each kind, with no forced capture', () => {
		expect(acceptFor('photo')).toBe('image/jpeg,image/png,image/webp,image/heic,image/heif');
		expect(acceptFor('video')).toBe('video/mp4,video/quicktime,video/webm');
		expect(acceptFor('reel')).toBe('video/mp4,video/quicktime,video/webm');
		expect(acceptFor('story')).toBe(
			'image/jpeg,image/png,image/webp,image/heic,image/heif,video/mp4,video/quicktime,video/webm'
		);
	});
});

describe('createPost', () => {
	it('sends POST /posts with the kind, the caption and the one medium', async () => {
		const calls: { url: string; init: RequestInit }[] = [];
		vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
			calls.push({ url, init });
			return new Response(JSON.stringify({ id: '9' }), { status: 201 });
		});
		for (const kind of ['photo', 'video', 'reel', 'story'] as const) {
			await createPost(kind, '42', 'hello');
		}
		expect(calls.map((c) => [c.url, c.init.method])).toEqual(
			Array(4).fill(['/api/v1/posts', 'POST'])
		);
		expect(calls.map((c) => JSON.parse(String(c.init.body)))).toEqual(
			['photo', 'video', 'reel', 'story'].map((kind) => ({
				kind,
				caption: 'hello',
				media_ids: ['42']
			}))
		);
	});
});
