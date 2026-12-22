// Comments and the words for their failures (DESIGN 4.4.3, DECISIONS Revision 28).
//
// A page holds 20 comments, oldest first. A new comment is sent as typed, with the feed page's
// request id or null. Its body holds 1 to 2,200 characters, counted as code points, as the server
// counts them, so an emoji is one. A commenter can get 503 with Retry-After when many others
// comment on the same post at once; the comment was not kept, and the words say so.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { CommentView, Page } from '#lib/api/types.ts';
import { feedMessage } from '#lib/feed/messages.ts';
import { POST_GONE, requestIdOf } from './like.ts';

const PAGE = 20;
const MAX_CHARS = 2200;

export const COMMENT_TOO_LONG = 'A comment can be at most 2,200 characters.';

export function commentTooLong(body: string): boolean {
	if (body.length <= MAX_CHARS) return false;
	const chars = body[Symbol.iterator]();
	for (let n = 0; n < MAX_CHARS; n++) chars.next();
	return !chars.next().done;
}

const post = (id: string) => `/posts/${encodeURIComponent(id)}`;

export function loadComments(postId: string, cursor: string | null): Promise<Page<CommentView>> {
	const after = cursor === null ? '' : `&cursor=${encodeURIComponent(cursor)}`;
	return api('GET', `${post(postId)}/comments?limit=${PAGE}${after}`);
}

export function addComment(
	postId: string,
	body: string,
	requestId: string | null | undefined
): Promise<CommentView> {
	return api('POST', `${post(postId)}/comments`, { body, request_id: requestIdOf(requestId) });
}

export function deleteComment(commentId: string): Promise<void> {
	return api('DELETE', `/comments/${encodeURIComponent(commentId)}`);
}

// What a failure of a comment load, a comment or a comment delete says.
export function commentMessage(action: 'load' | 'add' | 'delete', failure: unknown): string {
	if (failure instanceof ApiFailure) {
		if (action === 'add' && failure.status === 503)
			return 'Many people are commenting on this post. Your comment was not posted. Try again in a moment.';
		if (action === 'add' && failure.code === 'validation_failed')
			return 'This comment was not accepted. Check it and try again.';
		if (action === 'delete' && failure.code === 'forbidden')
			return 'You cannot delete this comment.';
		if (failure.code === 'not_found')
			return action === 'delete' ? 'This comment is no longer available.' : POST_GONE;
	}
	return feedMessage('post', failure);
}
