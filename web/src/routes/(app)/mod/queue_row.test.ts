// A row of the queue is the same size before and after it settles: nothing under a finger moves.
// The tests run without layout, so they hold what makes the size the same: the settled note has its
// line in every row (an element that is there empty before, with its height set), no other line
// appears or goes when a row settles, and the style gives that line its height.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import Row from './Row.svelte';
import type { Row as RowData } from '#lib/mod/queue.ts';
import type { ModItem } from '#lib/mod/api.ts';

const item = (over: Partial<ModItem> = {}): ModItem => ({
	report: {
		id: '5',
		source: 'user_report',
		category: 'terms_spam',
		explanation: '',
		target_type: 'post',
		target_id: '9',
		target_url: null,
		message: null,
		created_at: '2026-12-01T10:00:00Z'
	},
	target: null,
	open_reports_on_target: 1,
	decided_by: 'moderator',
	no_eligible_decider: false,
	...over
});
const html = (settled: boolean, over: Partial<ModItem> = {}): string =>
	render(Row, {
		props: {
			row: { item: item(over), settled } as RowData,
			now: Date.parse('2026-12-01T12:00:00Z'),
			locked: false,
			tap: () => {}
		}
	}).body.replace(/<!--.*?-->/g, '');
// The elements of a row, in order, whatever their words.
const shape = (s: string): string[] =>
	[...s.matchAll(/<(\w+)([^>]*)>/g)].map(
		(m) => `${m[1]}${/class="([^"]*)"/.exec(m[2])?.[1] ?? ''}`
	);

describe('a row of the queue when it settles', () => {
	it.each([
		['an ordinary row', {}],
		['a row an admin decides', { decided_by: 'admin' as const }],
		['a row nobody can decide', { no_eligible_decider: true }],
		['a row of both kinds', { decided_by: 'admin' as const, no_eligible_decider: true }]
	])('keeps every element of %s, so its lines do not change', (_n, over) => {
		const before = html(false, over);
		const after = html(true, over);
		const a = shape(before).map((s) => s.replace(/ ?settled/, ''));
		expect(shape(after).map((s) => s.replace(/ ?settled/, ''))).toEqual(a);
		expect(after).toContain('Already decided');
		expect(before).not.toContain('Already decided');
	});

	it('has the line of the note in a row that has not settled', () => {
		expect(html(false)).toMatch(/<span class="flag note[^"]*">\s*<\/span>/);
	});

	it('sets the height of that line in the style', () => {
		const source = readFileSync(new URL('./Row.svelte', import.meta.url), 'utf8');
		expect(source).toMatch(/\.note \{[^}]*min-block-size: 1\.5em/);
	});
});
