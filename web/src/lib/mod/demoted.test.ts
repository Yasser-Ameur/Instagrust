// A moderator demoted while a screen is open: any 403 from a read of the section clears what was
// loaded and shows the screen of an address that does not exist, at once. A 403 to a decision
// from someone who is no longer staff does the same, and never talks about admins.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';

const client = vi.hoisted(() => ({ api: vi.fn() }));
vi.mock('#lib/api/client.ts', async (orig) => ({
	...(await orig<typeof import('#lib/api/client.ts')>()),
	api: client.api
}));

import { isRevoked, onRevoke, resetRevoked } from './access.ts';
import { ActionControl, emptyFields, type Subject } from './action.ts';
import { modApi } from './api.ts';
import { REFUSAL } from './messages.ts';
import { QueueControl, sharedQueue } from './queue.ts';

const forbidden = () => new ApiFailure('forbidden', 403, 'forbidden');
const item = (id: string) =>
	({
		report: { id, category: 'terms_spam', target_type: 'post', target_id: '9' },
		target: null,
		open_reports_on_target: 1,
		decided_by: 'moderator',
		no_eligible_decider: false
	}) as never;

beforeEach(() => {
	resetRevoked();
	client.api.mockReset();
});

describe('a 403 from a read of the section', () => {
	it.each([
		['the queue', () => modApi.queue(null)],
		['a post', () => modApi.post('9')],
		['the audit log', () => modApi.audit(null)]
	])('revokes the section at once for %s', async (_n, read) => {
		client.api.mockRejectedValue(forbidden());
		const heard = vi.fn();
		const off = onRevoke(heard);
		await expect(read()).rejects.toBeInstanceOf(ApiFailure);
		expect(isRevoked()).toBe(true);
		expect(heard).toHaveBeenCalledTimes(1);
		off();
	});

	it('does not revoke for any other refusal', async () => {
		for (const status of [404, 429, 500, 422]) {
			client.api.mockRejectedValue(new ApiFailure('x', status, 'x'));
			await expect(modApi.queue(null)).rejects.toBeDefined();
		}
		expect(isRevoked()).toBe(false);
	});

	it('clears the rows, the waiting reports and the cursor of the shared queue', async () => {
		const q = sharedQueue('77');
		client.api.mockResolvedValue({ items: [item('1'), item('2')], next_cursor: '1.2' });
		await q.load();
		expect(q.rows).toHaveLength(2);
		client.api.mockRejectedValue(forbidden());
		await q.reread('1').catch(() => {});
		expect(isRevoked()).toBe(true);
		expect(q.rows).toEqual([]);
		expect(q.waiting).toEqual([]);
		expect(q.loaded).toBe(false);
	});

	it('clears a queue of its own on a failed first read', async () => {
		const q = new QueueControl(modApi);
		client.api.mockRejectedValue(forbidden());
		await q.load();
		expect(q.rows).toEqual([]);
	});
});

describe('a 403 to a decision', () => {
	const subject: Subject = { type: 'post', id: '9', name: 'the post' };
	const fields = () => ({
		...emptyFields('terms'),
		decision: 'dismiss' as const,
		reference: 'r',
		facts: 'f'
	});
	const run = async (role: string | undefined) => {
		const act = vi.fn().mockRejectedValue(forbidden());
		const c = new ActionControl(
			subject,
			() => ['1'],
			{ act },
			() => {},
			() => {},
			Date.now,
			async () => role
		);
		c.review(fields());
		await c.proceed();
		return c;
	};

	it('shows the section as not found when the person is no longer staff', async () => {
		const c = await run('user');
		expect(isRevoked()).toBe(true);
		expect(c.kind).toBe('hidden');
		expect(c.error).toBe(REFUSAL.hidden);
		expect(c.error).not.toMatch(/admin/i);
	});

	it('keeps the sentence about staff and oneself when the person still is staff', async () => {
		const c = await run('moderator');
		expect(isRevoked()).toBe(false);
		expect(c.kind).toBe('forbidden');
		expect(c.error).toMatch(/admin decides about moderators and admins/);
	});

	it('keeps the sentence when the role cannot be read', async () => {
		const c = await run(undefined);
		expect(isRevoked()).toBe(false);
		expect(c.kind).toBe('forbidden');
	});
});
