import { api } from '#lib/api/client.ts';
import type { PostView } from '#lib/api/types.ts';

// POST /posts with kind photo and one uploaded image (DESIGN 4.4.3). The media may still be
// processing: the post is then created in state processing and published when it settles
// (DESIGN 4.9.2).
export async function createPhotoPost(mediaId: string, caption: string): Promise<PostView> {
	return api<PostView>('POST', '/posts', { kind: 'photo', caption, media_ids: [mediaId] });
}
