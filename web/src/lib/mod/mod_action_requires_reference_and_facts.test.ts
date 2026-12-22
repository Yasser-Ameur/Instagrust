// A decision names the rule or law it rests on and says what happened, for every kind of decision,
// before anything is sent. The limits are the server's: the rule or law at most
// 500 characters, the facts at most 5,000, counted in code points. Nothing is called while either
// is missing, and a refusal later never empties the fields.
import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import {
	ActionControl,
	FACTS_MAX,
	REFERENCE_MAX,
	buildBody,
	emptyFields,
	hasProblems,
	problems,
	type Fields,
	type Subject
} from './action.ts';
import type { Decision } from './api.ts';
import { MOD_TEXT } from './sentences.ts';

const subject: Subject = { type: 'post', id: '77', name: 'the post by a' };
const filled = (over: Partial<Fields> = {}): Fields => ({
	...emptyFields('terms'),
	decision: 'remove',
	reference: 'Terms 4.2',
	facts: 'The post sells a stolen phone.',
	...over
});

describe('the fields of a decision', () => {
	it('refuse an empty rule or law', () => {
		expect(problems(filled({ reference: '' })).reference).toBe(MOD_TEXT.referenceRequired);
	});

	it('refuse a rule or law of white space only', () => {
		expect(problems(filled({ reference: ' \n\t ' })).reference).toBe(MOD_TEXT.referenceRequired);
	});

	it('refuse empty facts, and facts of white space only', () => {
		expect(problems(filled({ facts: '' })).facts).toBe(MOD_TEXT.factsRequired);
		expect(problems(filled({ facts: '   ' })).facts).toBe(MOD_TEXT.factsRequired);
	});

	it('accept both once they are written', () => {
		expect(hasProblems(problems(filled()))).toBe(false);
	});

	it('also need a decision and a ground', () => {
		const p = problems({ ...filled(), decision: '', ground: '' });
		expect(p.decision).toBe(MOD_TEXT.chooseDecision);
		expect(p.ground).toBe(MOD_TEXT.chooseGround);
	});

	it('count the limits of the server in code points, not in UTF-16 units', () => {
		const exactly = '\u{1F600}'.repeat(REFERENCE_MAX);
		expect(exactly.length).toBe(REFERENCE_MAX * 2);
		expect(problems(filled({ reference: exactly })).reference).toBeUndefined();
		expect(problems(filled({ reference: exactly + 'x' })).reference).toMatch(/at most 500/);
		expect(problems(filled({ facts: 'x'.repeat(FACTS_MAX) })).facts).toBeUndefined();
		expect(problems(filled({ facts: 'x'.repeat(FACTS_MAX + 1) })).facts).toMatch(/at most 5,000/);
	});

	it('refuse the characters the server refuses, with their place', () => {
		expect(problems(filled({ facts: 'ab‮cd' })).facts).toBe(
			'Character 3 cannot be sent. Remove it.'
		);
		expect(problems(filled({ reference: 'a\u0000' })).reference).toMatch(/Character 2/);
		// A line feed and a tab are fine in facts.
		expect(problems(filled({ facts: 'one\ntwo\tthree' })).facts).toBeUndefined();
	});
});

describe('the control of a decision', () => {
	const decisions: Decision[] = ['dismiss', 'remove', 'restrict', 'suspend_user', 'close_gone'];

	function control(act = vi.fn().mockResolvedValue({ action_id: '1', statement_id: '2' })) {
		const c = new ActionControl(subject, () => ['77'], { act });
		return { c, act };
	}

	it.each(decisions)('does not leave the form for %s without a rule or law', (decision) => {
		const { c, act } = control();
		expect(c.review(filled({ decision, reference: '' }))).toBe(false);
		expect(c.stage).toBe('form');
		expect(c.problems.reference).toBe(MOD_TEXT.referenceRequired);
		expect(act).not.toHaveBeenCalled();
	});

	it.each(decisions)('does not leave the form for %s without facts', (decision) => {
		const { c, act } = control();
		expect(c.review(filled({ decision, facts: '' }))).toBe(false);
		expect(c.problems.facts).toBe(MOD_TEXT.factsRequired);
		expect(act).not.toHaveBeenCalled();
	});

	it('sends nothing before the moderator confirmed, and sends the typed words after', async () => {
		const { c, act } = control();
		expect(c.review(filled({ decision: 'restrict' }))).toBe(true);
		expect(c.stage).toBe('preview');
		expect(act).not.toHaveBeenCalled();
		await c.proceed();
		expect(act).toHaveBeenCalledTimes(1);
		expect(act.mock.calls[0][0]).toMatchObject({
			action: 'restrict',
			reference: 'Terms 4.2',
			facts: 'The post sells a stolen phone.'
		});
		expect(c.stage).toBe('done');
	});

	it('keeps what was typed, and the form, after a refusal', async () => {
		const act = vi.fn().mockRejectedValue(new ApiFailure('rate_limited', 429, 'x', 7));
		const { c } = control(act);
		const typed = filled({ decision: 'dismiss' });
		c.review(typed);
		await c.proceed();
		expect(c.stage).toBe('form');
		expect(c.error).toBe('Too many attempts. Try again in 7 seconds.');
		// The fields belong to the form, which was not touched; the body is what was frozen.
		expect(typed.reference).toBe('Terms 4.2');
		expect(c.body?.facts).toBe('The post sells a stolen phone.');
	});

	it('builds the body from exactly the fields, with ids sorted by the caller', () => {
		const body = buildBody(subject, filled({ decision: 'remove', blockReupload: true }), [
			'77',
			'78'
		]);
		expect(body).toEqual({
			target_type: 'post',
			target_id: '77',
			action: 'remove',
			ground: 'terms',
			reference: 'Terms 4.2',
			facts: 'The post sells a stolen phone.',
			report_ids: ['77', '78'],
			block_reupload: true,
			preserve: false
		});
	});
});
