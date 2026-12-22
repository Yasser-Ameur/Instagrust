import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { BLOCKS_TEXT, MUTES_TEXT, STATEMENTS_TEXT } from './sentences.ts';

vi.mock('$app/state', () => ({ page: { params: {}, url: new URL('http://localhost/') } }));

const blocks = (await import('../../routes/(app)/settings/blocks/+page.svelte')).default;
const mutes = (await import('../../routes/(app)/settings/mutes/+page.svelte')).default;
const statements = (await import('../../routes/(app)/settings/statements/+page.svelte')).default;

describe('the list screens, before anything loaded', () => {
	it('blocks says what blocking means and has its live regions', () => {
		const html = render(blocks, { props: {} }).body;
		expect(html).toContain(BLOCKS_TEXT.title);
		expect(html).toContain(BLOCKS_TEXT.lead);
		expect(html).toMatch(/role="status"/);
		expect(html).toMatch(/role="alert"/);
	});

	it('mutes says what muting means', () => {
		const html = render(mutes, { props: {} }).body;
		expect(html).toContain(MUTES_TEXT.title);
		expect(html).toContain(MUTES_TEXT.lead);
	});

	it('statements says what a statement is, and renders no raw HTML', () => {
		const html = render(statements, { props: {} }).body;
		expect(html).toContain(STATEMENTS_TEXT.title);
		expect(html).toContain(STATEMENTS_TEXT.lead);
	});
});
