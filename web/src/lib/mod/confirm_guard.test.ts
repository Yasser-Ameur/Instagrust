// The last Yes of a removal or a suspension ignores taps for half a second after its dialog opens,
// the rule of the lists of the app, so a second tap meant for Continue cannot land on it.
import { describe, expect, it, vi } from 'vitest';
import { ActionControl, emptyFields, type Subject } from './action.ts';
import { QUIET_MS } from './guard.ts';

const subject: Subject = { type: 'post', id: '77', name: 'the post' };
const fields = () => ({
	...emptyFields('terms'),
	decision: 'remove' as const,
	reference: 'Rule 4',
	facts: 'It broke the rule.'
});

async function atSure() {
	const clock = { t: 10_000 };
	const act = vi.fn().mockResolvedValue({ action_id: '1', statement_id: '2' });
	const c = new ActionControl(
		subject,
		() => ['77'],
		{ act },
		() => {},
		() => {},
		() => clock.t
	);
	c.review(fields());
	await c.proceed();
	expect(c.stage).toBe('sure');
	return { c, act, clock };
}

describe('the final Yes', () => {
	it('ignores a tap at once and for half a second after its dialog opens', async () => {
		const { c, act, clock } = await atSure();
		await c.confirm();
		clock.t += QUIET_MS - 1;
		await c.confirm();
		expect(act).not.toHaveBeenCalled();
		expect(c.stage).toBe('sure');
		expect(c.confirmHoldMs()).toBeGreaterThan(0);
	});

	it('sends once the half second has passed', async () => {
		const { c, act, clock } = await atSure();
		clock.t += QUIET_MS;
		await c.confirm();
		expect(act).toHaveBeenCalledTimes(1);
		expect(c.stage).toBe('done');
		expect(c.confirmHoldMs()).toBe(0);
	});

	it('starts the half second again when the dialog is opened again', async () => {
		const { c, act, clock } = await atSure();
		clock.t += QUIET_MS;
		c.back();
		c.review(fields());
		await c.proceed();
		await c.confirm();
		expect(act).not.toHaveBeenCalled();
	});
});
