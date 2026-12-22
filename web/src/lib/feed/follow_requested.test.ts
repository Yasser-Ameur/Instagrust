import { describe, expect, it } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { FollowControl, followLabel, offersFollow, type FollowApi } from './follow.ts';
import { feedMessage } from './messages.ts';
import { deferred } from './test-support.ts';

function fake() {
	const calls: { kind: 'follow' | 'unfollow'; answer: ReturnType<typeof deferred<unknown>> }[] = [];
	const api: FollowApi = {
		follow: () => {
			const answer = deferred<unknown>();
			calls.push({ kind: 'follow', answer });
			return answer.promise as Promise<'following' | 'requested'>;
		},
		unfollow: () => {
			const answer = deferred<unknown>();
			calls.push({ kind: 'unfollow', answer });
			return answer.promise as Promise<void>;
		}
	};
	return { api, calls };
}

describe('the follow button on a private account', () => {
	it('asks, then shows Requested once the server says requested', async () => {
		const f = fake();
		const c = new FollowControl('7', 'none', f.api, () => {}, Date.now, false);
		c.toggle();
		expect(c.shown).toBe('none');
		expect(c.busy).toBe(true);
		f.calls[0].answer.resolve('requested');
		await c.settled();
		expect(c.shown).toBe('requested');
		expect(followLabel(c.shown)).toBe('Requested');
	});

	it('a tap on Requested withdraws the request, and the button ends on Follow', async () => {
		const f = fake();
		const c = new FollowControl('7', 'requested', f.api, () => {}, Date.now, false);
		c.toggle();
		expect(f.calls.map((x) => x.kind)).toEqual(['unfollow']);
		expect(c.shown).toBe('requested');
		f.calls[0].answer.resolve(undefined);
		await c.settled();
		expect(c.shown).toBe('none');
		expect(c.confirmed).toBe('none');
	});

	it('a failed withdrawal leaves Requested with the sentence', async () => {
		const f = fake();
		const c = new FollowControl('7', 'requested', f.api, () => {}, Date.now, false);
		c.toggle();
		f.calls[0].answer.reject(new ApiFailure('internal', 500, 'x'));
		await c.settled();
		expect(c.shown).toBe('requested');
		expect(c.error?.code).toBe('internal');
	});
});

describe('who is offered the button', () => {
	it('every viewer of another user, in every state, private account or not', () => {
		for (const following of ['none', 'requested', 'following'] as const)
			expect(offersFollow({ following })).toBe(true);
		expect(offersFollow(null)).toBe(false);
	});
});

describe('a follow refused at a cap', () => {
	const conflict = (limit: string) => new ApiFailure('conflict', 409, 'x', null, { limit });

	it('says which cap it was', () => {
		expect(feedMessage('follow', conflict('followees'))).toBe(
			'You follow 7,500 people, the most this app allows. Unfollow someone and try again.'
		);
		expect(feedMessage('follow', conflict('follow_requests'))).toBe(
			'You have 1,000 follow requests waiting, the most this app allows. Withdraw one and try again.'
		);
	});

	it('falls back to the shared sentence for a cap it does not know', () => {
		expect(feedMessage('follow', conflict('other'))).toBe(
			'Something went wrong. Try again in a moment.'
		);
	});
});
