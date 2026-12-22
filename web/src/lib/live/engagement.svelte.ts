// What the action row of a post shows: its like and comment counts and whether the viewer likes
// it, shared by every card of the same post and kept across a card's remount, so the way back to
// the feed shows a like made on the post's own page.
//
// `likes` is the server's count as last known, from the post or a counts event, and `counted` the
// liked state that count includes: the viewer's own like at the time. The count shown adds the
// difference between the button and `counted`, so a tap moves the number at once and the next
// counts event, which includes every like the server confirmed, takes over without counting the
// tap twice.
//
// A post object the page has not shown before is fresh from the server and replaces what is kept
// for its post, unless a like request of it still runs; one shown before (the feed's kept copy)
// keeps what was learnt since. At most 500 posts are kept.

import type { PostView } from '#lib/api/types.ts';
import { LikeControl } from '#lib/events/like.ts';

const MAX_KEPT = 500;

export class Engagement {
	likes = $state(0);
	comments = $state(0);
	liked = $state(false);
	failure: unknown = $state(null);
	private counted = $state(false);
	readonly control: LikeControl;

	constructor(post: PostView) {
		this.likes = post.counts.likes;
		this.comments = post.counts.comments;
		this.liked = post.liked;
		this.counted = post.liked;
		this.control = new LikeControl(post.id, post.liked, undefined, () => {
			this.liked = this.control.liked;
			this.failure = this.control.error;
		});
	}

	get shownLikes(): number {
		return Math.max(0, this.likes + Number(this.liked) - Number(this.counted));
	}

	toggle(requestId: string | undefined): void {
		this.control.toggle(requestId);
	}

	// The server's counts, from a counts event.
	setCounts(likes: number, comments: number): void {
		this.likes = likes;
		this.comments = comments;
		this.counted = this.control.confirmed;
	}

	// A comment the viewer added (1) or deleted (-1), until the next counts event.
	addComments(delta: number): void {
		this.comments = Math.max(0, this.comments + delta);
	}
}

// eslint-disable-next-line svelte/prefer-svelte-reactivity -- a lookup of state objects, never rendered itself
const kept = new Map<string, Engagement>();
const shown = new WeakSet<PostView>();

export function engagementOf(post: PostView): Engagement {
	const known = kept.get(post.id);
	const fresh = !shown.has(post);
	shown.add(post);
	if (known && (!fresh || known.control.busy)) return known;
	const made = new Engagement(post);
	kept.delete(post.id);
	kept.set(post.id, made);
	if (kept.size > MAX_KEPT) kept.delete(kept.keys().next().value as string);
	return made;
}
