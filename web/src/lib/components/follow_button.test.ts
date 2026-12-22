import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { ApiFailure } from '#lib/api/client.ts';
import { FollowControl, followLabel, type FollowApi } from '#lib/feed/follow.ts';
import { deferred, flush } from '#lib/feed/test-support.ts';
import FollowButton from './FollowButton.svelte';

// A fake server that records each call and how many were in flight at once. Each call waits for
// the test to answer it, so the order of answers is the test's to choose.
function fakeApi() {
	const calls: { kind: 'follow' | 'unfollow'; answer: ReturnType<typeof deferred<unknown>> }[] = [];
	let inFlight = 0;
	let peak = 0;
	const track = async <T>(kind: 'follow' | 'unfollow'): Promise<T> => {
		const answer = deferred<unknown>();
		calls.push({ kind, answer });
		inFlight++;
		peak = Math.max(peak, inFlight);
		try {
			return (await answer.promise) as T;
		} finally {
			inFlight--;
		}
	};
	const api: FollowApi = {
		follow: () => track<'following' | 'requested'>('follow'),
		unfollow: () => track<void>('unfollow')
	};
	return { api, calls, peak: () => peak };
}

describe('follow button: optimistic update', () => {
	it('shows following at once and keeps it when the server agrees', async () => {
		const f = fakeApi();
		const c = new FollowControl('7', 'none', f.api);
		c.toggle();
		expect(c.shown).toBe('following');
		expect(f.calls.map((x) => x.kind)).toEqual(['follow']);
		f.calls[0].answer.resolve('following');
		await c.settled();
		expect(c.shown).toBe('following');
		expect(c.error).toBeNull();
	});

	it('shows requested when the server answers requested', async () => {
		const f = fakeApi();
		const c = new FollowControl('7', 'none', f.api);
		c.toggle();
		f.calls[0].answer.resolve('requested');
		await c.settled();
		expect(c.shown).toBe('requested');
	});

	it('rolls back and keeps the error when the follow fails', async () => {
		const f = fakeApi();
		const c = new FollowControl('7', 'none', f.api);
		c.toggle();
		expect(c.shown).toBe('following');
		f.calls[0].answer.reject(new ApiFailure('not_found', 404, 'no such user'));
		await c.settled();
		expect(c.shown).toBe('none');
		expect(c.error?.code).toBe('not_found');
	});

	it('rolls back a failed unfollow to following', async () => {
		const f = fakeApi();
		const c = new FollowControl('7', 'following', f.api);
		c.toggle();
		expect(c.shown).toBe('none');
		f.calls[0].answer.reject(new ApiFailure('unavailable', 0, 'down'));
		await c.settled();
		expect(c.shown).toBe('following');
	});

	it('says what the server confirmed only once it answered', async () => {
		const f = fakeApi();
		const c = new FollowControl('7', 'following', f.api);
		c.toggle();
		expect(c.confirmed).toBe('following');
		f.calls[0].answer.reject(new ApiFailure('unavailable', 0, 'down'));
		await c.settled();
		expect(c.confirmed).toBe('following');
		c.toggle();
		f.calls[1].answer.resolve(undefined);
		await c.settled();
		expect(c.confirmed).toBe('none');
	});

	it('cancels a pending request with an unfollow', async () => {
		const f = fakeApi();
		const c = new FollowControl('7', 'requested', f.api);
		c.toggle();
		expect(c.shown).toBe('none');
		expect(f.calls[0].kind).toBe('unfollow');
	});
});

// A private account offers the button only to a follower until follow requests exist: an unfollow
// there shows nothing ahead of the server (DECISIONS Revision 24).
describe('follow button: a private account', () => {
	const privateControl = (f: ReturnType<typeof fakeApi>, onChange = () => {}) =>
		new FollowControl('7', 'following', f.api, onChange, Date.now, false);

	it('keeps Following while the unfollow runs, marked busy, and ignores taps', async () => {
		const f = fakeApi();
		const shown: string[] = [];
		const c = privateControl(f, () => shown.push(c.shown));
		c.toggle();
		expect(c.shown).toBe('following');
		expect(c.busy).toBe(true);
		// A second tap while it runs would follow again (a PUT the server answers 404).
		c.toggle();
		expect(f.calls.map((x) => x.kind)).toEqual(['unfollow']);
		expect(c.shown).toBe('following');
		f.calls[0].answer.resolve(undefined);
		await c.settled();
		expect(c.shown).toBe('none');
		expect(c.busy).toBe(false);
		expect(f.calls).toHaveLength(1);
		// Nothing but the confirmed states was ever shown.
		expect(new Set(shown)).toEqual(new Set(['following', 'none']));
		expect(shown.slice(shown.indexOf('none')).every((x) => x === 'none')).toBe(true);
	});

	it('stays Following with the error when the unfollow fails', async () => {
		const f = fakeApi();
		const c = privateControl(f);
		c.toggle();
		f.calls[0].answer.reject(new ApiFailure('internal', 500, 'x'));
		await c.settled();
		expect(c.shown).toBe('following');
		expect(c.error?.code).toBe('internal');
		expect(c.busy).toBe(false);
	});
});

describe('follow button: double clicks and answer order', () => {
	it('ends in a consistent state after 20 rapid clicks, never two requests at once', async () => {
		const f = fakeApi();
		const c = new FollowControl('7', 'none', f.api);
		for (let i = 0; i < 20; i++) c.toggle();
		expect(c.shown).toBe('none');
		// Answer every request as it arrives, as the server would.
		for (let i = 0; i < 10 && f.calls.some((x) => !('done' in x)); i++) {
			const open = f.calls.filter((x) => !('done' in x));
			for (const call of open) {
				Object.assign(call, { done: true });
				call.answer.resolve(call.kind === 'follow' ? 'following' : undefined);
			}
			await flush();
		}
		await c.settled();
		expect(f.peak()).toBe(1);
		expect(f.calls.length).toBeLessThanOrEqual(2);
		expect(c.shown).toBe('none');
		// The last request the server applied matches what the button shows.
		const last = f.calls.at(-1)?.kind;
		expect(last === undefined || last === 'unfollow').toBe(true);
	});

	it('lets a late answer to an older click neither change the shown state nor skip the newer intent', async () => {
		const f = fakeApi();
		const c = new FollowControl('7', 'none', f.api);
		c.toggle(); // follow sent
		c.toggle(); // the user changes their mind before the answer
		expect(c.shown).toBe('none');
		expect(f.calls).toHaveLength(1);
		f.calls[0].answer.resolve('following');
		await flush();
		expect(c.shown).toBe('none');
		expect(f.calls.map((x) => x.kind)).toEqual(['follow', 'unfollow']);
		f.calls[1].answer.resolve(undefined);
		await c.settled();
		expect(c.shown).toBe('none');
		expect(f.peak()).toBe(1);
	});

	it('sends nothing more when the intent returns to what the server already has', async () => {
		const f = fakeApi();
		const c = new FollowControl('7', 'none', f.api);
		c.toggle();
		c.toggle();
		c.toggle();
		f.calls[0].answer.resolve('following');
		await c.settled();
		expect(f.calls).toHaveLength(1);
		expect(c.shown).toBe('following');
	});

	it('sends nothing for a click during a 429 wait, and sends again once it is over', async () => {
		const f = fakeApi();
		let now = 0;
		const c = new FollowControl(
			'7',
			'none',
			f.api,
			() => {},
			() => now
		);
		c.toggle();
		f.calls[0].answer.reject(new ApiFailure('rate_limited', 429, 'slow down', 30));
		await c.settled();
		expect(c.shown).toBe('none');
		now = 29_999;
		c.toggle();
		c.toggle();
		c.toggle();
		await flush();
		expect(f.calls).toHaveLength(1);
		expect(c.shown).toBe('none');
		expect(c.error?.code).toBe('rate_limited');
		now = 30_000;
		c.toggle();
		expect(f.calls).toHaveLength(2);
		expect(c.shown).toBe('following');
	});

	it('reports each change to its listener', async () => {
		const f = fakeApi();
		const onChange = vi.fn();
		const c = new FollowControl('7', 'none', f.api, onChange);
		c.toggle();
		expect(onChange).toHaveBeenCalled();
	});
});

describe('follow button: rendering', () => {
	it.each([
		['none', 'Follow'],
		['following', 'Following'],
		['requested', 'Requested']
	] as const)('labels the %s state %s', (state, label) => {
		expect(followLabel(state)).toBe(label);
		const { body } = render(FollowButton, {
			props: { userId: '7', username: 'ada', initial: state }
		});
		expect(body).toMatch(/<button[^>]*type="button"/);
		expect(body).toContain(`>${label}<`);
	});

	// WCAG 2.5.3: the accessible name starts with the visible word, so a speech user can say it.
	it.each([
		['none', 'false', 'Follow ada'],
		['following', 'true', 'Following ada'],
		['requested', 'true', 'Requested ada']
	] as const)(
		'names the %s state by its visible word and marks it pressed=%s',
		(state, pressed, name) => {
			const { body } = render(FollowButton, {
				props: { userId: '7', username: 'ada', initial: state }
			});
			const button = /<button[^>]*>/.exec(body)?.[0] ?? '';
			expect(button).toContain(`aria-label="${name}"`);
			expect(button).toContain(`aria-pressed="${pressed}"`);
		}
	);

	it('names the user as text, escaped', () => {
		const { body } = render(FollowButton, {
			props: { userId: '7', username: '<b>x</b>', initial: 'none' }
		});
		expect(body).not.toContain('<b>x</b>');
		expect(body).toContain('&lt;b>x&lt;/b>');
	});
});
