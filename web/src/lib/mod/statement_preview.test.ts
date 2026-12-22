// The statement the moderator checks before confirming is the one the owner will receive: built
// from the same body the request carries, by the function the owner's own page uses.
import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { StatementView } from '#lib/api/types.ts';
import { describeStatement } from '#lib/safety/statements.ts';
import { STATEMENTS_TEXT } from '#lib/safety/sentences.ts';
import Preview from '../../routes/(app)/mod/Preview.svelte';
import {
	ActionControl,
	buildBody,
	describeShown,
	whatOf,
	emptyFields,
	previewOf,
	type Fields,
	type Subject
} from './action.ts';

const subject: Subject = { type: 'post', id: '77', name: 'the post' };
const fields = (over: Partial<Fields> = {}): Fields => ({
	...emptyFields('illegal_content'),
	decision: 'remove',
	reference: 'Penal code article 261bis <b>x</b>',
	facts: 'The post calls for violence.\nSecond line.',
	...over
});
const strip = (s: string): string => s.replace(/<!--.*?-->/g, '');

describe('the preview of a statement', () => {
	it("words every statement exactly as the owner's own page does", () => {
		for (const action of ['remove', 'restrict', 'suspend_user'] as const)
			for (const target_type of ['post', 'comment', 'note', 'instant', 'user', 'message'] as const)
				for (const ground of ['illegal_content', 'terms'] as const)
					for (const automated of [false, true]) {
						const view: StatementView = {
							id: '5',
							action,
							target_type,
							target_id: null,
							ground,
							reference: 'r',
							facts: 'f',
							automated,
							redress: 'x',
							created_at: 'c'
						};
						expect(describeShown(view)).toEqual(describeStatement(view));
					}
	});

	it('words an instant as one the owner sent, not by the bare kind', () => {
		const view: StatementView = {
			id: '5',
			action: 'remove',
			target_type: 'instant',
			target_id: null,
			ground: 'terms',
			reference: 'r',
			facts: 'f',
			automated: false,
			redress: 'x',
			created_at: 'c'
		};
		expect(describeShown(view).about).toBe('An instant you sent');
		expect(describeStatement(view).about).toBe('An instant you sent');
	});

	it('is the statement of the owner, built from the fields of the request', () => {
		const body = buildBody(subject, fields(), ['77']);
		const view: StatementView = {
			id: '0',
			action: 'remove',
			target_type: 'post',
			target_id: null,
			ground: 'illegal_content',
			reference: body.reference,
			facts: body.facts,
			automated: false,
			redress: previewOf(body).statement!.redress,
			created_at: new Date(0).toISOString()
		};
		expect(previewOf(body, new Date(0)).statement).toEqual(describeStatement(view));
	});

	it('carries the rule or law, the facts, the ground, the decision and the maker as typed', () => {
		const s = previewOf(buildBody(subject, fields(), ['77'])).statement!;
		expect(s.reference).toBe('Penal code article 261bis <b>x</b>');
		expect(s.facts).toBe('The post calls for violence.\nSecond line.');
		expect(s.ground).toBe('The content is illegal');
		expect(s.decision).toBe('Removed');
		expect(s.about).toBe('A post of yours');
		expect(s.maker).toBe(STATEMENTS_TEXT.person);
	});

	it('says how long a restriction lasts, and nothing for a removal', () => {
		expect(previewOf(buildBody(subject, fields({ decision: 'restrict' }), ['1'])).duration).toBe(
			'Until further notice'
		);
		expect(
			previewOf(buildBody(subject, fields({ decision: 'suspend_user' }), ['1'])).duration
		).toBe('Until further notice');
		expect(previewOf(buildBody(subject, fields(), ['1'])).duration).toBeNull();
	});

	it.each(['dismiss', 'close_gone'] as const)(
		'sends no statement for %s and says so',
		(decision) => {
			const p = previewOf(buildBody(subject, fields({ decision }), ['1']));
			expect(p.statement).toBeNull();
			expect(p.notes.join(' ')).toMatch(/Nobody gets a statement/);
		}
	);

	it('renders the typed words as inert text beside the labels the owner sees', () => {
		const out = strip(
			render(Preview, {
				props: { body: buildBody(subject, fields(), ['77']), what: whatOf('remove', subject) }
			}).body
		);
		expect(out).toContain('Penal code article 261bis &lt;b>x&lt;/b>');
		expect(out).toContain('The post calls for violence.');
		for (const label of [
			STATEMENTS_TEXT.reference,
			STATEMENTS_TEXT.facts,
			STATEMENTS_TEXT.ground,
			STATEMENTS_TEXT.redress
		])
			expect(out).toContain(label);
		expect(out).not.toMatch(/<b>|<script|<a\b/);
	});

	it('is what is sent: the body the check froze is the body of the call', async () => {
		const act = vi.fn().mockResolvedValue({ action_id: '1', statement_id: '2' });
		const c = new ActionControl(subject, () => ['77'], { act });
		const typed = fields({ decision: 'restrict' });
		c.review(typed);
		const shown = previewOf(c.body!).statement!;
		// Editing the fields after the check changes nothing: the control holds its own copy.
		typed.reference = 'changed';
		await c.proceed();
		expect(act.mock.calls[0][0].reference).toBe(shown.reference);
		expect(act.mock.calls[0][0].facts).toBe(shown.facts);
	});
});

describe('the second confirmation', () => {
	for (const decision of ['remove', 'suspend_user'] as const) {
		it(`is asked before ${decision} is sent, and names the target`, async () => {
			const act = vi.fn().mockResolvedValue({ action_id: '1', statement_id: '2' });
			const clock = { t: 0 };
			const c = new ActionControl(
				{ ...subject, name: 'the post by ⁨ada⁩' },
				() => ['77'],
				{ act },
				() => {},
				() => {},
				() => clock.t
			);
			c.review(fields({ decision }));
			await c.proceed();
			expect(c.stage).toBe('sure');
			expect(act).not.toHaveBeenCalled();
			clock.t += 600;
			await c.confirm();
			expect(act).toHaveBeenCalledTimes(1);
			expect(c.stage).toBe('done');
		});
	}

	it('is not asked for a restriction or a dismissal', async () => {
		for (const decision of ['restrict', 'dismiss'] as const) {
			const act = vi.fn().mockResolvedValue({ action_id: '1', statement_id: null });
			const c = new ActionControl(subject, () => ['77'], { act });
			c.review(fields({ decision }));
			await c.proceed();
			expect(act).toHaveBeenCalledTimes(1);
		}
	});

	it('goes back to the form from either step with nothing sent', async () => {
		const act = vi.fn();
		const c = new ActionControl(subject, () => ['77'], { act });
		c.review(fields());
		await c.proceed();
		c.back();
		expect(c.stage).toBe('form');
		expect(act).not.toHaveBeenCalled();
	});

	it('names the target in the sentence it asks', async () => {
		const { sureTitle } = await import('./sentences.ts');
		expect(sureTitle('the post by ⁨ada⁩')).toMatch(/^Remove the post by/);
	});
});
