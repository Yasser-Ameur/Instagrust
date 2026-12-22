import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { walk } from '../../../test/source_files.ts';

// The privacy notice lists what this app keeps in the browser's own storage. A key the code uses
// and the notice does not name stops this test, so the list cannot fall behind the code.

const src = new URL('../../', import.meta.url);

// The keys a file gives to localStorage or sessionStorage: a literal handed straight to getItem,
// setItem or removeItem, a constant named like a key, or a function that builds one.
const DIRECT = /\b(?:getItem|setItem|removeItem)\(\s*['"`]([^'"`$]+)/g;
const CONSTANT =
	/\bconst\s+(?:KEY|[A-Z]+_KEY|RELOADED|SIGNED_IN)\b\s*(?::\s*string\s*)?=\s*['"]([^'"]+)['"]/g;
const BUILT = /\bconst\s+(?:key|introKey)\s*=\s*\([^)]*\)\s*=>\s*`([^`$]+)/g;

function keysIn(text: string): string[] {
	return [DIRECT, CONSTANT, BUILT].flatMap((re) => [...text.matchAll(re)].map((m) => m[1]));
}

const found = new Map<string, string>();
for (const file of walk(src)) {
	const rel = file.href.slice(src.href.length);
	if (rel.startsWith('content/')) continue;
	for (const key of keysIn(readFileSync(file, 'utf8'))) found.set(key.replace(/[:-]$/, ''), rel);
}

const notice = readFileSync(new URL('content/legal/privacy.md', src), 'utf8');
const [cookies] = notice.split(/^## /m).filter((part) => part.startsWith('Cookies'));
const tabOnly = /^- Kept only until the browser closes the tab:.*$/m.exec(cookies ?? '')?.[0] ?? '';

describe('what the browser stores', () => {
	it('is found in the code: the keys this test knows of are the ones it reads', () => {
		expect([...found.keys()].sort()).toEqual(
			[
				'player-reloaded',
				'ranked-intro-seen',
				'signed-in',
				'sn-export',
				'sn.link.said',
				'stories-seen',
				'story-spot'
			].sort()
		);
	});

	it.each([...found])('the notice names the key %s, which %s uses', (key) => {
		expect(cookies).toContain(`"${key}`);
	});

	it('lists the keys of the tab session storage among those kept only until the tab closes', () => {
		for (const key of ['story-spot', 'player-reloaded', 'sn.link.said']) {
			expect(tabOnly, key).toContain(`"${key}"`);
		}
	});
});
