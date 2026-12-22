// Touch targets of the moderators' forms keep 8 px between them. Layout is not run here, so this
// holds the style that makes the gap; the browser run measures the numbers.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

describe.each(['DecisionForm.svelte', 'MapTarget.svelte'])('the choices of %s', (file) => {
	it('have a margin of 8 px above and below, so two of them are never closer', () => {
		const source = readFileSync(new URL(`./${file}`, import.meta.url), 'utf8');
		const rule = /\.choice \{([^}]*)\}/.exec(source)?.[1] ?? '';
		expect(rule).toMatch(/margin-block: var\(--space-2\)/);
		expect(rule).toMatch(/min-block-size: var\(--touch\)/);
	});
});
