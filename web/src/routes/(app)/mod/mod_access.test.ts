// A person who is not a moderator or an admin gets the plain "not found" page for every address of
// the section, the screens inside are never created for them, and the navigation has no entry for
// the section unless the role allows one.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { createRawSnippet } from 'svelte';
import { render } from 'svelte/server';

const session = vi.hoisted(() => ({
	me: { value: null as null | { role: string; user: { id: string } } }
}));
vi.mock('#lib/auth/session.svelte.ts', () => session);

import { visibleNav } from '#lib/nav-filter.ts';
import { nav } from '#lib/nav.ts';
import Gate from './Gate.svelte';

const children = createRawSnippet(() => ({ render: () => '<p id="inside">THE SCREEN</p>' }));
const shown = (): string => render(Gate, { props: { children } }).body.replace(/<!--.*?-->/g, '');

beforeEach(() => {
	session.me.value = null;
});

describe('the door of the section', () => {
	it.each(['user', 'banned', ''])(
		'shows a signed in %s the page of an unknown address and none of the screen',
		(role) => {
			session.me.value = { role, user: { id: '1' } };
			const out = shown();
			expect(out).toContain('Page not found');
			expect(out).toContain('There is nothing at this address.');
			expect(out).not.toContain('THE SCREEN');
		}
	);

	it.each(['moderator', 'admin'])('shows a %s the screen', (role) => {
		session.me.value = { role, user: { id: '1' } };
		const out = shown();
		expect(out).toContain('THE SCREEN');
		expect(out).not.toContain('Page not found');
	});

	it('shows nothing while no session is known, which the app layout answers', () => {
		expect(shown()).toBe('');
	});

	it('does not say the section exists', () => {
		session.me.value = { role: 'user', user: { id: '1' } };
		expect(shown()).not.toMatch(/moderat|queue|report|forbidden|audit/i);
	});

	it('guards every address of the section, and nothing else of it is reachable', () => {
		for (const file of ['+page.svelte', 'audit/+page.svelte', 'report/[id]/+page.svelte'])
			expect(readFileSync(new URL(`./${file}`, import.meta.url), 'utf8')).toMatch(
				/<Gate><\w+ \/><\/Gate>/
			);
	});
});

describe('the navigation', () => {
	const entry = { href: '/mod', label: 'Reports', minRole: 'moderator' as const };

	it('has no entry for the section that is not marked for moderators', () => {
		for (const n of nav.filter((x) => x.href.startsWith('/mod')))
			expect(n.minRole).toBe('moderator');
	});

	it('hides an entry marked for moderators from everyone else and shows it to a moderator or an admin', () => {
		expect(visibleNav([entry], 'user')).toEqual([]);
		expect(visibleNav([entry], null)).toEqual([]);
		expect(visibleNav([entry], 'moderator')).toEqual([entry]);
		expect(visibleNav([entry], 'admin')).toEqual([entry]);
	});
});

describe('a moderator demoted while a screen is open', () => {
	it('gives way to the page of an unknown address at once', async () => {
		const { revoke, resetRevoked } = await import('#lib/mod/access.ts');
		session.me.value = { role: 'moderator', user: { id: '1' } };
		revoke();
		const out = shown();
		expect(out).toContain('Page not found');
		expect(out).not.toContain('THE SCREEN');
		resetRevoked();
	});
});
