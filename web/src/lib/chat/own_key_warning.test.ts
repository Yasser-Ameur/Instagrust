// The warning about the own key belongs to the user it was raised for: a value raised for one
// user is never shown to another, whether or not any layout ran in between, and a sign out
// clears it.
import { describe, expect, it, vi } from 'vitest';
import { clearKeyWarning, keyWarning, setKeyWarning } from './own_key.svelte.ts';
import { me, setMe, signOut } from '#lib/auth/session.svelte.ts';

describe('the own key warning', () => {
	it('is not shown to a second user when no layout effect ran in between', () => {
		clearKeyWarning();
		setKeyWarning('1', true);
		expect(keyWarning('1')).toBe(true);
		expect(keyWarning('2')).toBe(false);
		expect(keyWarning(null)).toBe(false);
	});

	it('stays visible to the same user across any number of reads', () => {
		clearKeyWarning();
		setKeyWarning('1', true);
		for (let i = 0; i < 3; i++) expect(keyWarning('1')).toBe(true);
	});

	it('clears when the upkeep finds the pinned key again', () => {
		clearKeyWarning();
		setKeyWarning('1', true);
		setKeyWarning('1', false);
		expect(keyWarning('1')).toBe(false);
	});

	it('is cleared by a sign out', async () => {
		clearKeyWarning();
		setKeyWarning('1', true);
		setMe({ user: { id: '1' } } as never);
		vi.stubGlobal('fetch', async () => new Response(null, { status: 204 }));
		await signOut();
		vi.unstubAllGlobals();
		expect(me.value).toBeNull();
		expect(keyWarning('1')).toBe(false);
	});
});
