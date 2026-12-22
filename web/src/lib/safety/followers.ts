// Removing a follower from the own list of followers (DESIGN 4.4.3, DELETE /me/followers/{id}).
// The row stays where it is and says Removed, so the list does not move under a finger, and the
// follower is not told. One call runs at a time; while it runs, and for half a second after, every
// row ignores taps, and after a 429 for the wait the server gave.

import { ApiFailure, api } from '#lib/api/client.ts';
import { ActionGuard } from './guard.ts';
import { RELATION_FAILURES, safetyMessage } from './messages.ts';
import { confirmRemoveFollower, isolate, removedFollower } from './sentences.ts';

export type FollowersApi = { remove(userId: string): Promise<void> };

export const followersApi: FollowersApi = {
	remove: (id) => api<void>('DELETE', `/me/followers/${encodeURIComponent(id)}`)
};

const DEFAULT_WAIT_S = 10;

export class FollowerRemoval {
	status = '';
	error = '';
	private readonly removed = new Set<string>();
	private current: string | null = null;
	private readonly guard: ActionGuard;

	constructor(
		private readonly api: FollowersApi = followersApi,
		private readonly onChange: () => void = () => {},
		now: () => number = Date.now
	) {
		this.guard = new ActionGuard(now);
	}

	isRemoved(userId: string): boolean {
		return this.removed.has(userId);
	}

	isBusy(userId: string): boolean {
		return this.current === userId;
	}

	locked(): boolean {
		return this.guard.locked();
	}

	// Milliseconds until taps work again; Infinity while a call runs.
	holdMs(): number {
		return this.guard.remaining();
	}

	// `confirm` shows the sentence of what removing does and answers whether to go on.
	async remove(userId: string, name: string, confirm: (words: string) => boolean): Promise<void> {
		if (this.removed.has(userId) || this.guard.locked()) return;
		if (!confirm(confirmRemoveFollower(isolate(name))) || !this.guard.begin()) return;
		this.current = userId;
		this.status = '';
		this.error = '';
		this.onChange();
		let hold = 0;
		try {
			await this.api.remove(userId);
			this.removed.add(userId);
			this.status = removedFollower(isolate(name));
		} catch (e) {
			this.error = safetyMessage(RELATION_FAILURES, e);
			if (e instanceof ApiFailure && e.code === 'rate_limited')
				hold = (e.retryAfter !== null && e.retryAfter > 0 ? e.retryAfter : DEFAULT_WAIT_S) * 1000;
		} finally {
			this.current = null;
			this.guard.end(hold);
		}
		this.onChange();
	}
}
