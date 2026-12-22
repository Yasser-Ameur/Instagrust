import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The first paint. A signed in route renders only once every module of the route has arrived and
// run, which took 1.8 to 2.1 s at 4x CPU on Fast 4G. index.html paints the header itself, from
// the page's own stylesheet, before any script runs, and the shell replaces it as it mounts.

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const html = read('../app.html');
const shell = read('../routes/+layout.svelte');

describe('the header painted before the app boots', () => {
	it('is in app.html with the brand mark, hidden from assistive technology', () => {
		const boot = /<header class="boot" id="boot" aria-hidden="true">([\s\S]*?)<\/header>/.exec(
			html
		)?.[1];
		expect(boot, 'boot header').toBeDefined();
		expect(boot).toMatch(/<svg class="boot-mark"/);
		expect(html.indexOf('id="boot"')).toBeLessThan(html.indexOf('%sveltekit.body%'));
	});

	it('takes the header row of the real header, so its replacement moves nothing', () => {
		const style = /<style>([\s\S]*?)<\/style>/.exec(html)?.[1] ?? '';
		expect(style).toMatch(/\.boot \{[^}]*padding-block-start:\s*env\(safe-area-inset-top\)/);
		expect(style).toMatch(/\.boot \{[^}]*box-shadow:\s*0 1px 0 var\(--hairline\)/);
		// 44 px of brand and 2 px each side: the 48 px of the phone's top bar.
		expect(style).toMatch(/\.boot-inner \{[^}]*padding-block:\s*2px/);
		expect(style).toMatch(/\.boot-brand \{[^}]*min-height:\s*var\(--touch\)/);
	});

	it('is removed by the shell before its own header is inserted', () => {
		expect(shell).toMatch(/document\.getElementById\('boot'\)\?\.remove\(\)/);
	});
});
