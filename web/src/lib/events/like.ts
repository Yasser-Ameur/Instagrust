// The like button's state (DESIGN 4.4.3: PUT and DELETE /posts/{post_id}/like).
//
// A tap shows its outcome at once. Requests run one at a time: taps made while one runs only
// change what the user wants, and when the answer comes the control sends one more request if the
// server's state still differs from it, so quick taps cost at most two requests and the button
// ends on what the server holds. A failure rolls back to the server's last known state. After a
// 429 a tap does nothing until its Retry-After has passed (10 s without one).
//
// A like carries the request id of the feed page that showed the post, or null anywhere else
// (DECISIONS Revision 28); an unlike carries no body.

import { ApiFailure, api } from '#lib/api/client.ts';
import { feedMessage } from '#lib/feed/messages.ts';

const REQUEST_ID = /^[0-9a-fA-F]{32}$/;
const DEFAULT_WAIT_S = 10;

export const POST_GONE = 'This post is no longer available.';

// What a failed like or unlike says: a post the viewer may no longer engage with answers 404.
export function likeMessage(failure: unknown): string {
	return failure instanceof ApiFailure && failure.code === 'not_found'
		? POST_GONE
		: feedMessage('post', failure);
}

// The request id a write may carry: a feed page's, exactly 32 hex digits, else null.
export function requestIdOf(value: string | null | undefined): string | null {
	return typeof value === 'string' && REQUEST_ID.test(value) ? value : null;
}

export type LikeApi = {
	like(postId: string, requestId: string | null): Promise<void>;
	unlike(postId: string): Promise<void>;
};

export const likeApi: LikeApi = {
	like: (postId, requestId) =>
		api<void>('PUT', `/posts/${encodeURIComponent(postId)}/like`, { request_id: requestId }),
	unlike: (postId) => api<void>('DELETE', `/posts/${encodeURIComponent(postId)}/like`)
};

export class LikeControl {
	// What the button shows.
	liked: boolean;
	// What the server last confirmed.
	confirmed: boolean;
	error: ApiFailure | null = null;
	private requestId: string | null = null;
	private running: Promise<void> | null = null;
	private waitUntil = -Infinity;

	constructor(
		private readonly postId: string,
		initial: boolean,
		private readonly api: LikeApi = likeApi,
		private readonly onChange: () => void = () => {},
		private readonly now: () => number = Date.now
	) {
		this.liked = initial;
		this.confirmed = initial;
	}

	get busy(): boolean {
		return this.running !== null;
	}

	toggle(requestId: string | null | undefined): void {
		if (this.now() < this.waitUntil) return;
		this.requestId = requestIdOf(requestId);
		this.liked = !this.liked;
		this.error = null;
		this.onChange();
		this.running ??= this.pump();
	}

	// Resolves when no request runs.
	async settled(): Promise<void> {
		while (this.running) await this.running;
	}

	private async pump(): Promise<void> {
		try {
			while (this.liked !== this.confirmed) {
				const want = this.liked;
				if (want) await this.api.like(this.postId, this.requestId);
				else await this.api.unlike(this.postId);
				this.confirmed = want;
				this.onChange();
			}
		} catch (e) {
			this.liked = this.confirmed;
			this.error = e instanceof ApiFailure ? e : new ApiFailure('internal', 0, String(e));
			if (this.error.code === 'rate_limited') {
				this.waitUntil = this.now() + (this.error.retryAfter || DEFAULT_WAIT_S) * 1000;
			}
		} finally {
			this.running = null;
			this.onChange();
		}
	}
}
