// Checkboxes and radio buttons are drawn from the design tokens, so no engine shows a white box in
// dark mode (WebKit paints its own unchecked control white whatever the color scheme says).
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const css = readFileSync(new URL('../app.css', import.meta.url), 'utf8');

function rule(selector: string): string {
	const at = css.indexOf(selector);
	expect(at, selector).toBeGreaterThan(-1);
	return css.slice(at, css.indexOf('}', at));
}

describe('native controls follow the theme', () => {
	it('draws a checkbox and a radio button itself, from the tokens', () => {
		const base = rule("input[type='checkbox'],");
		expect(base).toContain('appearance: none');
		expect(base).toContain('var(--surface)');
		expect(base).toContain('var(--text-muted)');
	});

	it('fills a checked control with the accent', () => {
		expect(rule("input[type='checkbox']:checked,")).toContain('var(--accent)');
	});

	it('keeps the focus ring on the control', () => {
		expect(css).toMatch(/input\[type='checkbox'\]:focus-visible/);
	});
});
