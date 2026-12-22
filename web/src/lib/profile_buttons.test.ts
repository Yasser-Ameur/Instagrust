import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The profile's row of buttons, read from the page source.

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const profile = read('../routes/(app)/u/[username]/+page.svelte');

describe('the profile buttons', () => {
	it('offers Message only when chat is served and the viewer has a device', () => {
		expect(profile).toMatch(/const chatOn = \$derived\(offerMessage\(served, devices\)\);/);
		expect(profile).toMatch(/\{#if chatOn\}[\s\S]*?\/chat\/new\?to=\$\{encodeURIComponent/);
		expect(profile).not.toMatch(/keptMeta\(\)\?\.chat_enabled === true/);
	});

	it('draws Follow and Message as two columns of one width, 6 px apart, on a phone', () => {
		expect(profile).toMatch(
			/\.actions \{\s*display: grid;\s*grid-auto-flow: column;\s*grid-auto-columns: minmax\(0, 1fr\);/
		);
		expect(profile).toMatch(/\.actions \{\s*grid-area: actions;\s*gap: 6px;/);
		// A later rule of the row does not set a gap of its own over the 6 px.
		expect(profile.match(/\n\t\.actions \{[^}]*\bgap:/g)).toHaveLength(1);
		expect(profile).not.toMatch(/\.actions > \.btn \{\s*flex: 1 1 0;/);
	});

	it('shows the confirmation of Share profile as text, not only to assistive technology', () => {
		expect(profile).toMatch(/<span class="said" role="status">\{said\}<\/span>/);
		expect(profile).toMatch(/\.said \{\s*position: fixed;/);
		expect(profile).not.toMatch(/\.said \{\s*position: absolute;\s*inline-size: 1px;/);
	});
});
