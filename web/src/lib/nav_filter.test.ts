import { describe, expect, it } from 'vitest';
import { visibleNav } from './nav-filter.ts';

const items = [
	{ href: '/', label: 'Home' },
	{ href: '/mod', label: 'Moderation', minRole: 'moderator' as const }
];

describe('visibleNav', () => {
	it('hides a moderator entry without a session', () => {
		expect(visibleNav(items, null).map((i) => i.href)).toEqual(['/']);
	});

	it('hides a moderator entry from a user', () => {
		expect(visibleNav(items, 'user').map((i) => i.href)).toEqual(['/']);
	});

	it('shows it to moderators and admins', () => {
		expect(visibleNav(items, 'moderator').map((i) => i.href)).toEqual(['/', '/mod']);
		expect(visibleNav(items, 'admin').map((i) => i.href)).toEqual(['/', '/mod']);
	});
});
