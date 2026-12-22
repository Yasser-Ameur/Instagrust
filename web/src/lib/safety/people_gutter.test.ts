// The lists of blocked and muted accounts keep the side gutter of the privacy screen, so no text
// touches the edge of a phone. The tests run without a DOM, so the style is read as text.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const read = (path: string): string => readFileSync(new URL(path, import.meta.url), 'utf8');

describe('the lists of blocked and muted accounts', () => {
	const list = read('../components/PeopleList.svelte');
	const privacy = read('../auth/forms.css');

	it('pad their section with the same gutter as the privacy screen', () => {
		expect(privacy).toMatch(/\.auth \{[^}]*padding: var\(--space-5\) var\(--gutter\)/);
		expect(list).toMatch(/\n\tsection \{[^}]*padding: var\(--space-5\) var\(--gutter\)/);
	});

	it('keep the line length of the privacy screen', () => {
		expect(list).toMatch(/\n\tsection \{[^}]*max-inline-size: 28rem/);
	});
});
