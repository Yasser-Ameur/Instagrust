import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { Page, StatementView } from '#lib/api/types.ts';
import { STATEMENTS_TEXT } from './sentences.ts';
import { StatementsControl, describeStatement, statementsApi } from './statements.ts';

const view = (over: Partial<StatementView> = {}): StatementView => ({
	id: '5',
	action: 'remove',
	target_type: 'post',
	target_id: '9',
	ground: 'terms',
	reference: 'Terms, section 4',
	facts: 'The post was spam.',
	automated: false,
	redress: 'Reply to this statement within six months.',
	created_at: '2026-06-01T10:00:00Z',
	...over
});

describe('one statement of reasons', () => {
	it('shows its decision, ground, facts and the way to object, as the server wrote them', () => {
		const d = describeStatement(view());
		expect(d.decision).toBe('Removed');
		expect(d.about).toBe('A post of yours');
		expect(d.ground).toBe('The content breaks the terms');
		expect(d.reference).toBe('Terms, section 4');
		expect(d.facts).toBe('The post was spam.');
		expect(d.redress).toBe('Reply to this statement within six months.');
		expect(d.maker).toBe(STATEMENTS_TEXT.person);
	});

	it('says software made it when it was automated', () => {
		expect(describeStatement(view({ automated: true })).maker).toBe(STATEMENTS_TEXT.software);
	});

	it('words each kind of decision, target and ground', () => {
		expect(describeStatement(view({ action: 'restrict' })).decision).toBe('Restricted');
		expect(describeStatement(view({ action: 'suspend_user' })).decision).toBe('Account suspended');
		expect(describeStatement(view({ target_type: 'user' })).about).toBe('Your account');
		expect(describeStatement(view({ target_type: 'comment' })).about).toBe('A comment of yours');
		expect(describeStatement(view({ target_type: 'message' })).about).toBe('A message of yours');
		expect(describeStatement(view({ ground: 'illegal_content' })).ground).toBe(
			'The content is illegal'
		);
	});

	it('keeps the server words for a value it does not know, as text', () => {
		const odd = describeStatement(view({ action: 'shadow' as never, ground: 'x' as never }));
		expect(odd.decision).toBe('shadow');
		expect(odd.ground).toBe('x');
	});

	it('leaves a markup in the facts as plain characters for the page to show as text', () => {
		expect(describeStatement(view({ facts: '<b>x</b>' })).facts).toBe('<b>x</b>');
	});
});

describe('the list of statements', () => {
	const page = (ids: string[], next: string | null = null): Page<StatementView> => ({
		items: ids.map((id) => view({ id })),
		next_cursor: next
	});

	it('asks for the first page, then the next with the cursor, and drops repeats', async () => {
		const list = vi
			.fn()
			.mockResolvedValueOnce(page(['3', '2'], '2'))
			.mockResolvedValueOnce(page(['2', '1']));
		const c = new StatementsControl({ list }, vi.fn());
		await Promise.all([c.load(), c.load()]);
		await c.load();
		expect(list.mock.calls).toEqual([[null], ['2']]);
		expect(c.items.map((i) => i.id)).toEqual(['3', '2', '1']);
		expect(c.more).toBe(false);
	});

	it('says what went wrong and loads again on request', async () => {
		const list = vi
			.fn()
			.mockRejectedValueOnce(new ApiFailure('rate_limited', 429, 'x', 45))
			.mockResolvedValueOnce(page(['1']));
		const c = new StatementsControl({ list }, vi.fn());
		await c.load();
		expect(c.error).toBe('Too many attempts. Try again in 45 seconds.');
		await c.load();
		expect(c.error).toBe('');
		expect(c.items).toHaveLength(1);
	});

	it('asks the route the server defines', async () => {
		const seen: string[] = [];
		vi.stubGlobal('fetch', (url: string) => {
			seen.push(url);
			return Promise.resolve(
				new Response(JSON.stringify({ items: [], next_cursor: null }), { status: 200 })
			);
		});
		await statementsApi.list(null);
		await statementsApi.list('12');
		vi.unstubAllGlobals();
		expect(seen).toEqual(['/api/v1/me/statements', '/api/v1/me/statements?cursor=12']);
	});
});
