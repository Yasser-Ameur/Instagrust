// Which upload purpose each post kind takes, and the post itself (DESIGN 4.4.3: photo takes
// post_image, video exactly one post_video, reel exactly one reel_video, story exactly one
// post_image or story_video). The server refuses any other pairing with 422.
import { api } from '#lib/api/client.ts';
import type { PostView, UploadPurpose } from '#lib/api/types.ts';

export type PostKind = PostView['kind'];
export type MediaKind = 'image' | 'video';

export const KINDS: PostKind[] = ['photo', 'video', 'reel', 'story'];

const IMAGES = 'image/jpeg,image/png,image/webp,image/heic,image/heif';
const VIDEOS = 'video/mp4,video/quicktime,video/webm';

export function purposeFor(kind: PostKind, media: MediaKind): UploadPurpose | null {
	switch (kind) {
		case 'photo':
			return media === 'image' ? 'post_image' : null;
		case 'video':
			return media === 'video' ? 'post_video' : null;
		case 'reel':
			return media === 'video' ? 'reel_video' : null;
		case 'story':
			return media === 'image' ? 'post_image' : 'story_video';
	}
}

export function mediaKindOf(type: string): MediaKind | null {
	const t = type.toLowerCase();
	if (t.startsWith('image/')) return 'image';
	if (t.startsWith('video/')) return 'video';
	return null;
}

// The file picker's types: photos the browser turns into JPEG (as on the photo post page), and the
// video containers the upload route takes. No `capture` attribute, so a phone offers the camera
// and the library both.
export function acceptFor(kind: PostKind): string {
	if (kind === 'photo') return IMAGES;
	if (kind === 'story') return `${IMAGES},${VIDEOS}`;
	return VIDEOS;
}

// POST /posts with one uploaded medium. The medium may still be processing: the post is then
// created waiting and published when it settles (DESIGN 4.9.2).
export function createPost(kind: PostKind, mediaId: string, caption: string): Promise<PostView> {
	return api<PostView>('POST', '/posts', { kind, caption, media_ids: [mediaId] });
}
