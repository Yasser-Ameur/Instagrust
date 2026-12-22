import { describe, expect, it } from 'vitest';
import { nav } from './nav.ts';
import { shellState } from './nav-filter.ts';

describe('the shell of an account pending deletion', () => {
	it('shows no entry at all, signed in or signed out, so nothing else is reachable', () => {
		const viewer = { role: 'user' as const, username: 'ada' };
		expect(shellState(nav, viewer, false, '/', { chat: true }, true)).toEqual({
			signedIn: false,
			entries: []
		});
	});

	it('is the signed in shell while the account is not pending', () => {
		const viewer = { role: 'user' as const, username: 'ada' };
		const shell = shellState(nav, viewer, false, '/', { chat: true }, false);
		expect(shell.signedIn).toBe(true);
		expect(shell.entries.length).toBeGreaterThan(4);
	});
});
