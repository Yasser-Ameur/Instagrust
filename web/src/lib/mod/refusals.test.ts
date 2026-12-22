// Every refusal of the moderators' routes has its own sentence, chosen by status and code and never
// by the server's words (but for the one 422 that has two causes). A failure keeps what was typed.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { ActionControl, emptyFields, type Fields, type Subject } from './action.ts';
import { REFUSAL, classify, refusal } from './messages.ts';

const fail = (
	status: number,
	code: string,
	message = 'RAW SERVER TEXT',
	extra = null,
	wait = null
) => new ApiFailure(code, status, message, wait, extra);

afterEach(() => vi.unstubAllGlobals());

describe('the sentence of each refusal of a decision', () => {
	it('403: not allowed, an admin decides about staff and nobody about themselves', () => {
		const r = refusal(fail(403, 'forbidden'), 'decide');
		expect(r.kind).toBe('forbidden');
		expect(r.words).toMatch(/admin decides about moderators and admins/);
		expect(r.words).toMatch(/nobody decides about their own account or content/);
	});

	it('404: the report or its content is not here any more', () => {
		expect(refusal(fail(404, 'not_found'), 'decide')).toEqual({
			kind: 'not_found',
			words: REFUSAL.not_found
		});
	});

	it('409 with reason target_gone: gone, and closing as gone is the way on', () => {
		const r = refusal(fail(409, 'conflict', 'x', { reason: 'target_gone' } as never), 'decide');
		expect(r.kind).toBe('gone');
		expect(r.words).toMatch(/close the reports as gone/);
	});

	it('409 without that reason: someone else decided first', () => {
		expect(refusal(fail(409, 'conflict'), 'decide').kind).toBe('decided');
	});

	it('422 for a report that is not open any more: someone else decided first', () => {
		const r = refusal(
			fail(422, 'validation_failed', 'report_ids must name open reports about this target'),
			'decide'
		);
		expect(r.kind).toBe('decided');
		expect(r.words).toBe(REFUSAL.decided);
	});

	it('422 with the reason already_decided: decided first, whatever the words', () => {
		const r = refusal(
			fail(422, 'validation_failed', 'words the server may change', {
				reason: 'already_decided'
			} as never),
			'decide'
		);
		expect(r.kind).toBe('decided');
		expect(r.words).toBe(REFUSAL.decided);
	});

	it('409 with the reason already_decided: decided first', () => {
		expect(
			refusal(fail(409, 'conflict', 'x', { reason: 'already_decided' } as never), 'decide').kind
		).toBe('decided');
	});

	it('422 with another reason and no known words: not accepted', () => {
		expect(
			refusal(fail(422, 'validation_failed', 'x', { reason: 'other' } as never), 'decide').kind
		).toBe('invalid');
	});

	it('422 for a message whose sender is not known: only a dismissal is possible', () => {
		const r = refusal(
			fail(
				422,
				'validation_failed',
				'the sender of this message is not known, so only a dismissal'
			),
			'decide'
		);
		expect(r.kind).toBe('sender_unknown');
	});

	it('any other 422: the server did not accept it, check each field', () => {
		const r = refusal(fail(422, 'validation_failed', 'reference is required'), 'decide');
		expect(r).toEqual({ kind: 'invalid', words: REFUSAL.invalid });
		expect(r.words).not.toContain('required');
	});

	it('429: the wait, from Retry-After', () => {
		expect(refusal(fail(429, 'rate_limited', 'x', null, 12 as never), 'decide').words).toBe(
			'Too many attempts. Try again in 12 seconds.'
		);
		expect(refusal(fail(429, 'rate_limited'), 'decide').words).toBe(
			'Too many attempts. Try again later.'
		);
	});

	it('5xx: the server had a problem and the decision may not be saved', () => {
		for (const status of [500, 502, 503]) {
			const r = refusal(fail(status, status === 500 ? 'internal' : 'unavailable'), 'decide');
			expect(r.kind).toBe('server');
			expect(r.words).toMatch(/may not have been saved/);
		}
	});

	it('offline: says so, and that what was typed is kept', () => {
		vi.stubGlobal('navigator', { onLine: false });
		const r = refusal(fail(0, 'unavailable'), 'decide');
		expect(r.kind).toBe('offline');
		expect(r.words).toMatch(/offline/);
		expect(r.words).toMatch(/kept/);
	});

	it('no answer while online: the server could not be reached', () => {
		vi.stubGlobal('navigator', { onLine: true });
		expect(refusal(fail(0, 'unavailable'), 'decide').kind).toBe('unreachable');
	});

	it('401: signed out', () => {
		expect(refusal(fail(401, 'unauthenticated'), 'decide').kind).toBe('signed_out');
	});

	it('never shows the server text', () => {
		for (const status of [400, 403, 404, 409, 422, 500, 503]) {
			const r = refusal(fail(status, 'x', 'RAW SERVER TEXT'), 'decide');
			expect(r.words).not.toContain('RAW');
		}
	});
});

describe('the places that are not a decision', () => {
	it('answer a 403 as "not found", so the section does not show itself', () => {
		for (const where of ['load', 'post'] as const) {
			const r = refusal(fail(403, 'forbidden'), where);
			expect(r.kind).toBe('hidden');
			expect(r.words).toBe('There is nothing at this address.');
		}
	});

	it('map a notice with its own sentences', () => {
		expect(refusal(fail(404, 'not_found'), 'map').words).toMatch(/Nothing has that number/);
		expect(refusal(fail(422, 'validation_failed'), 'map').words).toMatch(/cannot be mapped now/);
		expect(classify(fail(403, 'forbidden'), 'map')).toBe('forbidden');
	});
});

describe('a failure never loses typed text', () => {
	const subject: Subject = { type: 'post', id: '7', name: 'the post' };
	const typed: Fields = {
		...emptyFields('terms'),
		decision: 'restrict',
		reference: 'Terms 4.2',
		facts: 'What happened.'
	};

	it.each([
		[403, 'forbidden', undefined],
		[404, 'not_found', undefined],
		[409, 'conflict', { reason: 'target_gone' }],
		[409, 'conflict', undefined],
		[422, 'validation_failed', undefined],
		[500, 'internal', undefined],
		[0, 'unavailable', undefined]
	])('%i %s returns to the form with the body as it was', async (status, code, extra) => {
		const act = vi.fn().mockRejectedValue(fail(status, code, 'm', extra as never));
		const decided = vi.fn();
		const c = new ActionControl(
			subject,
			() => ['7', '8'],
			{ act },
			() => {},
			decided
		);
		c.review({ ...typed });
		await c.proceed();
		expect(c.stage).toBe('form');
		expect(c.error).not.toBe('');
		expect(c.body).toMatchObject({
			reference: 'Terms 4.2',
			facts: 'What happened.',
			report_ids: ['7', '8']
		});
		// Sending again works once the quiet time is over: the control kept the body.
		expect(decided).toHaveBeenCalledTimes((status === 409 && !extra) || status === 404 ? 1 : 0);
	});

	it('offers closing as gone after target_gone, and a decided report is told to the queue', async () => {
		const act = vi
			.fn()
			.mockRejectedValue(fail(409, 'conflict', 'x', { reason: 'target_gone' } as never));
		const c = new ActionControl(subject, () => ['7'], { act });
		c.review({ ...typed });
		await c.proceed();
		expect(c.gone).toBe(true);
		const decided = vi.fn();
		const d = new ActionControl(
			subject,
			() => ['7', '8'],
			{
				act: vi
					.fn()
					.mockRejectedValue(
						fail(422, 'validation_failed', 'report_ids must name open reports about this target')
					)
			},
			() => {},
			decided
		);
		d.review({ ...typed });
		await d.proceed();
		expect(decided).toHaveBeenCalledWith(['7', '8']);
	});
});
