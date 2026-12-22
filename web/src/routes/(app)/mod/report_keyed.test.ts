// The report page can never show one report under another's address: a client side move from one
// report address to another mounts it again.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const read = (file: string): string => readFileSync(new URL(file, import.meta.url), 'utf8');

describe('a client side move from one report address to another', () => {
	it('mounts the whole page again, keyed by the report in the address', () => {
		const page = read('./report/[id]/+page.svelte');
		expect(page).toMatch(/import \{ page \} from '\$app\/state'/);
		expect(page).toMatch(/\{#key page\.params\.id\}[\s\S]*<Report \/>[\s\S]*\{\/key\}/);
	});

	it('keys the decision form by the report as well', () => {
		expect(read('./Report.svelte')).toMatch(/\{#key r\.id\}\s*<DecisionForm/);
	});

	it('drops the answer of a read that no longer matches its address', () => {
		const source = read('./Report.svelte');
		expect(source).toMatch(/const wanted = id;/);
		expect(source).toMatch(/if \(wanted !== id\) return;/);
	});
});
