// The follow button's state (DESIGN 4.4.3: PUT and DELETE /users/{user_id}/follow).
//
// A click shows its outcome at once. Requests run one at a time: clicks made while one runs only
// change what the user wants, and when the answer comes the control sends one more request if the
// server's state still differs from it. So twenty quick clicks cost at most two requests, no
// answer can arrive out of order, and the button ends on the state the server holds. A failure
// rolls the button back to the server's last known state and drops the clicks that were waiting.
// After a 429 a click sends nothing until its Retry-After has passed (10 seconds without one).
//
// Without `optimistic` (a private account) the button shows only what the server confirmed: while a request runs it keeps its state, marked busy, and ignores clicks.

import { ApiFailure, api } from '#lib/api/client.ts';

export type FollowState = 'none' | 'requested' | 'following';
export type FollowApi = {
	follow(userId: string): Promise<'following' | 'requested'>;
	unfollow(userId: string): Promise<void>;
};

// A follow request counts as following for what the user wants: clicking either undoes it.
const wantsFollow = (s: FollowState) => s !== 'none';
const DEFAULT_WAIT_S = 10;

export class FollowControl {
	shown: FollowState;
	error: ApiFailure | null = null;
	busy = false;
	// What the server last confirmed; `shown` runs ahead of it while a request is asked, when
	// optimistic.
	confirmed: FollowState;
	// What the user wants, which `shown` follows when optimistic.
	private want: FollowState;
	private running: Promise<void> | null = null;
	private waitUntil = -Infinity;

	constructor(
		private readonly userId: string,
		initial: FollowState,
		private readonly api: FollowApi,
		private readonly onChange: () => void = () => {},
		private readonly now: () => number = Date.now,
		private readonly optimistic = true
	) {
		this.shown = initial;
		this.confirmed = initial;
		this.want = initial;
	}

	toggle(): void {
		if (this.now() < this.waitUntil) return;
		if (!this.optimistic && this.running) return;
		this.want = wantsFollow(this.want) ? 'none' : 'following';
		this.show();
		this.error = null;
		this.onChange();
		if (!this.running) this.running = this.pump();
	}

	// Resolves when no request runs.
	async settled(): Promise<void> {
		while (this.running) await this.running;
	}

	private show(): void {
		this.shown = this.optimistic ? this.want : this.confirmed;
	}

	private async pump(): Promise<void> {
		this.busy = true;
		this.onChange();
		try {
			while (wantsFollow(this.want) !== wantsFollow(this.confirmed)) {
				if (wantsFollow(this.want)) {
					const result = await this.api.follow(this.userId);
					this.confirmed = result;
					// The answer replaces the optimistic state only while the user still wants it.
					if (wantsFollow(this.want)) this.want = result;
				} else {
					await this.api.unfollow(this.userId);
					this.confirmed = 'none';
				}
				this.show();
				this.onChange();
			}
		} catch (e) {
			this.want = this.confirmed;
			this.show();
			this.error = e instanceof ApiFailure ? e : new ApiFailure('internal', 0, String(e));
			if (this.error.code === 'rate_limited') {
				const seconds =
					this.error.retryAfter !== null && this.error.retryAfter > 0
						? this.error.retryAfter
						: DEFAULT_WAIT_S;
				this.waitUntil = this.now() + seconds * 1000;
			}
		} finally {
			this.busy = false;
			this.running = null;
			this.onChange();
		}
	}
}

export function followLabel(state: FollowState): string {
	return state === 'following' ? 'Following' : state === 'requested' ? 'Requested' : 'Follow';
}

// The real routes.
export const followApi: FollowApi = {
	async follow(userId) {
		const { following } = await api<{ following: 'following' | 'requested' }>(
			'PUT',
			`/users/${encodeURIComponent(userId)}/follow`,
			{}
		);
		return following === 'requested' ? 'requested' : 'following';
	},
	unfollow: (userId) => api<void>('DELETE', `/users/${encodeURIComponent(userId)}/follow`)
};

// Whether a profile offers the follow button: on every other user's profile, never on the own
// (no relationship). A private account answers a follow with a request, which the button shows as
// Requested and a tap withdraws (DECISIONS Revision 41).
export function offersFollow(relationship: { following: FollowState } | null): boolean {
	return relationship !== null;
}

// Whether the page shows a profile's posts: as loaded, until the server confirmed an unfollow of
// a private account, after which the page shows what a reload shows (DECISIONS Revision 24).
export function canSeePosts(
	profile: { user: { is_private: boolean }; can_view_posts: boolean },
	confirmed: FollowState | null
): boolean {
	return profile.can_view_posts && !(profile.user.is_private && confirmed === 'none');
}
