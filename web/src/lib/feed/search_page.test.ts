// The search page's script runs top to bottom and the store answers a subscription at once, so
// everything its callback reads must be declared before the subscription. In the browser a read
// too early rejected the callback's promise ("Cannot access before initialization"); the server
// render does not show it, so the order is checked in the source.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const source = readFileSync(
	fileURLToPath(new URL('../../routes/(app)/search/+page.svelte', import.meta.url)),
	'utf8'
);

describe('search page', () => {
	it('declares what the subscription reads before subscribing', () => {
		const at = source.indexOf('search.subscribe(');
		const body = source.slice(at, source.indexOf('});', at));
		const late = ['results', 'statusLine', 'box', 'value'].filter(
			(name) => new RegExp(`\\b${name}\\b`).test(body) && source.indexOf(`let ${name}`) > at
		);
		expect(late).toEqual([]);
	});
});
