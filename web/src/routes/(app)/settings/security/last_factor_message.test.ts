// Removing the only passkey of a user without a password is refused by the server with 409
// (DECISIONS Revision 26: the last sign in factor). The page says why and what to do first.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';

const { removePasskey } = await import('./security.ts');
const { securityMessage, LAST_FACTOR } = await import('./messages.ts');

afterEach(() => vi.unstubAllGlobals());

function answer(status: number, code: string, extra?: Record<string, unknown>) {
	return new Response(JSON.stringify({ error: { code, message: code, extra } }), {
		status,
		headers: { 'Content-Type': 'application/json' }
	});
}

describe('removing the last sign in factor', () => {
	it('sends the step up password with the removal, to the credential id path', async () => {
		const sent: { url: string; method: string; body: unknown }[] = [];
		vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
			sent.push({ url, method: String(init.method), body: JSON.parse(String(init.body)) });
			return new Response(null, { status: 204 });
		});
		await removePasskey('a-b_c', 'correct horse battery');
		expect(sent).toEqual([
			{
				url: '/api/v1/me/passkeys/a-b_c',
				method: 'DELETE',
				body: { password: 'correct horse battery' }
			}
		]);
	});

	it('says the passkey is the only way to sign in on a 409', async () => {
		vi.stubGlobal('fetch', async () => answer(409, 'conflict'));
		const failure = await removePasskey('a-b_c', null).catch((e: unknown) => e);
		expect(failure).toBeInstanceOf(ApiFailure);
		expect(securityMessage('remove', failure)).toBe(LAST_FACTOR);
		expect(LAST_FACTOR).toMatch(/only way to sign in/);
		expect(LAST_FACTOR).toMatch(/password|another passkey/);
	});

	it('keeps the 409 of other actions apart from the last factor', () => {
		const limit = new ApiFailure('conflict', 409, 'x', null, { limit: 'passkeys' });
		expect(securityMessage('add', limit)).not.toBe(LAST_FACTOR);
		expect(securityMessage('add', limit)).toMatch(/10 passkeys/);
	});
});
