import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The signed in layout is the one place that sends an account scheduled for deletion to /pending.
// The tests run without a browser, so, like the other layout tests of this app, they read the
// layout's source. The shape asserted is the whole rule: once the session is checked and GET /me
// says a deletion is pending, the page is replaced by /pending, and in the meantime the signed in
// pages are never shown to that account.
const layout = readFileSync(
	new URL('../../routes/(app)/+layout.svelte', import.meta.url),
	'utf8'
).replace(/\s+/g, ' ');

describe('the signed in layout and an account scheduled for deletion', () => {
	it('replaces the page with /pending once the session is checked and a deletion is pending', () => {
		const effect =
			/\$effect\(\(\) => \{ if \(!checked \|\| !me\.value\?\.pending_deletion_at\) return;(?: \/\/[^{}]*?)? void goto\('\/pending', \{ replaceState: true \}\); \}\);/;
		expect(layout).toMatch(effect);
	});

	it('shows no signed in page to that account while it leaves', () => {
		const pending = layout.indexOf('{:else if me.value?.pending_deletion_at}');
		const signedIn = layout.indexOf('{:else if me.value}');
		expect(pending).toBeGreaterThan(-1);
		expect(signedIn).toBeGreaterThan(pending);
		const between = layout.slice(pending, signedIn);
		expect(between).not.toContain('@render children()');
	});

	it('runs no chat upkeep for it', () => {
		expect(layout).toContain(
			'const id = checked && !me.value?.pending_deletion_at ? (me.value?.user.id ?? null) : null;'
		);
	});
});
