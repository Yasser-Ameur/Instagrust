import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { FOLLOWERS_TEXT, confirmRemoveFollower, isolate, removedFollower } from './sentences.ts';
import { FollowerRemoval, followersApi } from './followers.ts';

function fake() {
	const calls: string[] = [];
	const held: { resolve: () => void; reject: (e: unknown) => void }[] = [];
	const api = {
		remove: (id: string) => {
			calls.push(`remove ${id}`);
			return new Promise<void>((resolve, reject) => held.push({ resolve, reject }));
		}
	};
	return { api, calls, held };
}
const yes = () => true;

describe('removing a follower', () => {
	it('sends DELETE /me/followers/{id}', async () => {
		const seen: string[] = [];
		vi.stubGlobal('fetch', (url: string, init: RequestInit) => {
			seen.push(`${init.method} ${url}`);
			return Promise.resolve(new Response(null, { status: 204 }));
		});
		await followersApi.remove('7');
		vi.unstubAllGlobals();
		expect(seen).toEqual(['DELETE /api/v1/me/followers/7']);
	});

	it('asks first with the sentence that says they are not told, and sends nothing on a no', async () => {
		const f = fake();
		const c = new FollowerRemoval(f.api, vi.fn());
		const ask = vi.fn().mockReturnValue(false);
		await c.remove('7', 'ada', ask);
		expect(ask).toHaveBeenCalledWith(confirmRemoveFollower(isolate('ada')));
		expect(f.calls).toEqual([]);
		expect(confirmRemoveFollower('ada')).toBe(
			'Remove ada from your followers? They are not told. They can follow you again, and if your account is private they must ask first.'
		);
	});

	it('marks the row removed where it is and says so', async () => {
		const f = fake();
		const c = new FollowerRemoval(f.api, vi.fn());
		const done = c.remove('7', 'ada', yes);
		expect(f.calls).toEqual(['remove 7']);
		expect(c.isBusy('7')).toBe(true);
		f.held[0].resolve();
		await done;
		expect(c.isRemoved('7')).toBe(true);
		expect(c.isBusy('7')).toBe(false);
		expect(c.status).toBe(removedFollower(isolate('ada')));
		expect(removedFollower('ada')).toBe('ada no longer follows you.');
		expect(FOLLOWERS_TEXT.settled).toBe('Removed');
		expect(FOLLOWERS_TEXT.remove).toBe('Remove');
	});

	it('ignores taps on every row while a call runs and for 500 ms after it', async () => {
		let now = 1000;
		const f = fake();
		const c = new FollowerRemoval(f.api, vi.fn(), () => now);
		const first = c.remove('7', 'ada', yes);
		expect(c.locked()).toBe(true);
		await c.remove('8', 'bob', yes);
		f.held[0].resolve();
		await first;
		for (const later of [1080, 1200, 1499]) {
			now = later;
			expect(c.locked()).toBe(true);
			await c.remove('8', 'bob', yes);
		}
		expect(f.calls).toEqual(['remove 7']);
		now = 1500;
		void c.remove('8', 'bob', yes);
		expect(f.calls).toEqual(['remove 7', 'remove 8']);
	});

	it('does not ask again for a row already removed', async () => {
		let now = 0;
		const f = fake();
		const c = new FollowerRemoval(f.api, vi.fn(), () => now);
		const done = c.remove('7', 'ada', yes);
		f.held[0].resolve();
		await done;
		now = 5000;
		const ask = vi.fn().mockReturnValue(true);
		await c.remove('7', 'ada', ask);
		expect(ask).not.toHaveBeenCalled();
	});

	it('a 429 keeps the row open, says the wait and holds every row until it is over', async () => {
		let now = 0;
		const f = fake();
		const c = new FollowerRemoval(f.api, vi.fn(), () => now);
		const done = c.remove('7', 'ada', yes);
		f.held[0].reject(new ApiFailure('rate_limited', 429, 'x', 30));
		await done;
		expect(c.isRemoved('7')).toBe(false);
		expect(c.error).toBe('Too many attempts. Try again in 30 seconds.');
		now = 29_000;
		await c.remove('7', 'ada', yes);
		expect(f.calls).toEqual(['remove 7']);
		now = 30_000;
		void c.remove('7', 'ada', yes);
		expect(f.calls).toHaveLength(2);
	});

	it('any other failure keeps the row open and says why', async () => {
		const f = fake();
		const c = new FollowerRemoval(f.api, vi.fn());
		const done = c.remove('7', 'ada', yes);
		f.held[0].reject(new ApiFailure('internal', 500, 'x'));
		await done;
		expect(c.isRemoved('7')).toBe(false);
		expect(c.error).toBe('Something went wrong. Try again in a moment.');
	});
});
