// The queue page holds a list of rows with a tap rule: what keeps a row from moving under a finger,
// read as text, since the tests run without a DOM. The behaviour is in queue_hold_still.test.ts.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

describe('the queue page', () => {
	const source = readFileSync(new URL('./Queue.svelte', import.meta.url), 'utf8');
	const row = readFileSync(new URL('./Row.svelte', import.meta.url), 'utf8');

	it('is wired in the page: aria-disabled, a tap that does nothing, a keyed list, room for the sentence', () => {
		expect(row).toMatch(/aria-disabled=\{locked \? 'true' : undefined\}/);
		expect(source).toMatch(/if \(queue\.locked\(\)\) event\.preventDefault\(\)/);
		expect(source).toMatch(/\{#each items as row \(row\.item\.report\.id\)\}/);
		expect(source).toMatch(/\.notice \{[^}]*min-block-size: var\(--touch\)/);
		expect(source).not.toMatch(/\.slot/);
		expect(source).not.toMatch(/rows = rows\.filter|items\.filter\(/);
	});
});
