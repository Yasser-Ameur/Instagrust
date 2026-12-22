// What the post page shows (DESIGN 4.4.3: GET /posts/{post_id}): the post, the neutral page of a
// 404, or a failure to retry. While the post is processing it is asked for again (post_watch.ts)
// and the photo, or the words of its failure, replaces it in the frame first shown.
import { ApiFailure, api } from '#lib/api/client.ts';
import type { PostView } from '#lib/api/types.ts';
import { refreshMe } from '#lib/auth/session.svelte.ts';
import { frameRatio } from '#lib/components/PostMedia.svelte';
import { isId } from './links.ts';
import { watchPost } from './post_watch.ts';
import { browserWatch } from './unpublished.ts';
import { postPath, takeStart } from '#lib/start_data.ts';

export class PostPage {
	post: PostView | null = $state.raw(null);
	notFound = $state(false);
	failure: unknown = $state(null);
	// The frame's shape while the post was first shown processing, kept for this visit.
	kept: number | undefined = $state();
	#controller: AbortController | null = null;
	#watch: ReturnType<typeof watchPost> | null = null;

	// Shows the post `postId`, ending what an earlier load started. Resolves true once the page
	// shows the answer, false for an id that is not one and for a load a later one or stop() ended.
	async load(postId: string): Promise<boolean> {
		this.stop();
		this.post = null;
		this.kept = undefined;
		this.notFound = false;
		this.failure = null;
		if (!isId(postId)) {
			this.notFound = true;
			return false;
		}
		const c = (this.#controller = new AbortController());
		let post: PostView;
		try {
			// The post may already be on its way, asked for as the app started.
			post =
				(await takeStart<PostView>(postPath(postId))) ??
				(await api<PostView>('GET', postPath(postId), undefined, { signal: c.signal }));
		} catch (e) {
			if (c.signal.aborted) return false;
			if (e instanceof ApiFailure && e.status === 404) this.notFound = true;
			else this.failure = e;
			return true;
		}
		// An answer for a post the page has left, as the start data may be, changes nothing.
		if (c.signal.aborted) return false;
		this.post = post;
		if (post.state === 'processing') {
			this.kept = frameRatio(post.media);
			this.#watch = watchPost({
				...browserWatch(async () => (await refreshMe()) === null),
				current: () => this.post,
				get: (id, signal) => api<PostView>('GET', postPath(id), undefined, { signal }),
				show: (fresh) => (this.post = fresh),
				gone: () => {
					this.post = null;
					this.notFound = true;
				}
			});
			this.#watch.kick();
		}
		return true;
	}

	stop(): void {
		this.#controller?.abort();
		this.#watch?.stop();
		this.#watch = null;
	}
}
