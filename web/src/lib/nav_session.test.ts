import { describe, expect, it } from 'vitest';
import { nav } from './nav.ts';
import { visibleNav } from './nav-filter.ts';

const hrefs = (role: Parameters<typeof visibleNav>[1]) => visibleNav(nav, role).map((i) => i.href);

describe('nav and the session', () => {
	it('offers sign in and sign up without a session, and no sign out', () => {
		expect(hrefs(null)).toEqual(expect.arrayContaining(['/', '/login', '/signup']));
		expect(hrefs(null)).not.toContain('/logout');
	});

	// Sign out lives on the user's own profile page, not in the navigation.
	it('offers neither sign in, sign up nor sign out with a session', () => {
		for (const role of ['user', 'moderator', 'admin'] as const) {
			expect(hrefs(role)).not.toContain('/logout');
			expect(hrefs(role)).not.toContain('/login');
			expect(hrefs(role)).not.toContain('/signup');
		}
	});

	it('keeps an entry with no session rule for everyone', () => {
		expect(visibleNav([{ href: '/a', label: 'A' }], null)).toHaveLength(1);
		expect(visibleNav([{ href: '/a', label: 'A' }], 'user')).toHaveLength(1);
	});
});
