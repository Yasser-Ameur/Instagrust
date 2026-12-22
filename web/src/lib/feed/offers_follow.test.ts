import { describe, expect, it } from 'vitest';
import { canSeePosts, offersFollow } from './follow.ts';

// A private account answers a follow with a request (DECISIONS Revision 41), so every other user's
// profile offers the button, in every state.
describe('the follow button on a profile', () => {
	const rel = (following: 'none' | 'requested' | 'following') => ({ following });

	it("is offered on another user's profile in every state, private or not", () => {
		for (const f of ['none', 'requested', 'following'] as const)
			expect(offersFollow(rel(f))).toBe(true);
	});

	it('is never offered on the own profile', () => {
		expect(offersFollow(null)).toBe(false);
	});
});

// After the server confirmed an unfollow of a private account, the page shows what a reload shows.
describe('the posts of a private profile', () => {
	const profile = (following: 'none' | 'following', can: boolean, isPrivate = true) => ({
		user: { is_private: isPrivate },
		relationship: { following },
		can_view_posts: can
	});

	it('close once the server confirmed the unfollow, not while it is asked', () => {
		expect(canSeePosts(profile('following', true), null)).toBe(true);
		expect(canSeePosts(profile('following', true), 'following')).toBe(true);
		expect(canSeePosts(profile('following', true), 'none')).toBe(false);
		expect(canSeePosts(profile('none', true, false), 'none')).toBe(true);
		expect(canSeePosts(profile('none', false), null)).toBe(false);
	});
});
