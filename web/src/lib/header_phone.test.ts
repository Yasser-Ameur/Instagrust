import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The header on a phone: it clears the notch, a signed out header fits one line at 320 px, and
// with a session it is the slim top bar, which stays over the page, with the sidebar's mark from
// 768 px.

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const shell = read('../routes/+layout.svelte');
const css = read('../app.css');
const style = /<style>([\s\S]*?)<\/style>/.exec(shell)?.[1] ?? '';
const rule = (selector: string, text = style) =>
	new RegExp(`${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{([^}]*)\\}`).exec(text)?.[1] ??
	'';

describe('the header on a phone', () => {
	it('pads the safe area insets', () => {
		expect(rule('.bar')).toMatch(/padding-block-start:\s*env\(safe-area-inset-top\)/);
		expect(rule('.inner')).toMatch(/env\(safe-area-inset-left\)/);
		expect(rule('.inner')).toMatch(/env\(safe-area-inset-right\)/);
		expect(css).toMatch(/--header:\s*calc\(env\(safe-area-inset-top\)/);
	});

	it('keeps 8 px between the signed out links', () => {
		expect(rule('nav ul')).toMatch(/gap:\s*var\(--space-2\)/);
		expect(rule('.app:not(.signed-in) nav ul')).not.toMatch(/gap:\s*0/);
	});

	it('gives a signed in phone a 48 px top bar of New post, the mark and Notifications', () => {
		expect(css).toMatch(/--topbar:\s*48px/);
		expect(style).toMatch(
			/@media \(max-width: 767\.98px\) \{[\s\S]*?\.signed-in \.inner \{[^}]*grid-template-columns: 1fr auto 1fr;[^}]*block-size: var\(--topbar\)/
		);
		// Each button is a 44 px target.
		expect(rule('.action')).toMatch(/min-inline-size:\s*var\(--touch\)/);
		expect(rule('.action')).toMatch(/min-block-size:\s*var\(--touch\)/);
	});

	it('shows the brand mark alone below 360 px signed out, a 44 px target named by the product', () => {
		expect(style).toMatch(
			/@media \(max-width: 359\.98px\) \{\s*\.app:not\(\.signed-in\) \.name \{[^}]*clip-path/
		);
		expect(rule('.brand')).toMatch(/min-width:\s*var\(--touch\)/);
		expect(shell).toContain('<span class="name">{name}</span>');
	});

	it('steps the header and the bar aside only while the on screen keyboard shows', () => {
		// A hardware keyboard on a touch screen opens none: focus alone keeps both in place, so
		// Shift+Tab still reaches them.
		expect(shell).toMatch(/<header class="bar" class:aside=\{keyboard\}/);
		expect(shell).toMatch(/class:aside=\{keyboard && !inNav\}/);
	});

	it('stays over the page on a phone, solid, and what sticks below it starts under it', () => {
		expect(rule('.bar')).toMatch(/position:\s*sticky/);
		expect(style).toMatch(
			/@media \(max-width: 767\.98px\) \{[\s\S]*?\.signed-in \.bar \{[^}]*background: var\(--bg\)/
		);
		expect(css).toMatch(/:root:has\(\.app\.signed-in\) \{[^}]*--header-stuck: var\(--header\)/);
		expect(css).toMatch(/scroll-padding-block-start:\s*calc\(var\(--header-stuck\)/);
	});

	it('leaves only the mark in a corner from 768 px, so nothing sticks at the top', () => {
		expect(css).toMatch(
			/@media \(min-width: 768px\) \{\s*:root:has\(\.app\.signed-in\) \{[^}]*--header-stuck: 0px/
		);
		expect(style).toMatch(
			/@media \(min-width: 768px\) \{[\s\S]*?\.signed-in \.bar \{[^}]*position: fixed/
		);
	});
});
