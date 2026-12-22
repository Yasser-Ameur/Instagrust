import { afterEach, describe, expect, it, vi } from 'vitest';

afterEach(() => vi.unstubAllGlobals());

const answer = (status: number, body: unknown) =>
	vi.fn(async () => new Response(JSON.stringify(body), { status }));

describe('what the chat socket learns about the session', () => {
	it('an account pending deletion is told apart from a good session', async () => {
		vi.stubGlobal('fetch', answer(200, { pending_deletion_at: '2027-01-19T12:00:00Z' }));
		const { sessionState } = await import('./runtime.ts');
		expect(await sessionState()).toBe('pending_deletion');
	});

	it('a good session is ok and an ended one is signed out', async () => {
		const { sessionState } = await import('./runtime.ts');
		vi.stubGlobal('fetch', answer(200, { pending_deletion_at: null }));
		expect(await sessionState()).toBe('ok');
		vi.stubGlobal('fetch', answer(401, { error: { code: 'unauthenticated', message: 'x' } }));
		expect(await sessionState()).toBe('signed_out');
	});
});
