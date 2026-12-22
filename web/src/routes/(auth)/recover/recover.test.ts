// Recovery with a code: the body the server reads, the signed in user it answers, and the words of
// each refusal.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { me, setMe } from '#lib/auth/session.svelte.ts';
import { recover, validateRecover } from './recover.ts';
import { recoverMessage } from '../passkey/messages.ts';

afterEach(() => {
	vi.unstubAllGlobals();
	setMe(null);
});

describe('recovery', () => {
	it('checks the code length and the password rule before sending', () => {
		expect(validateRecover({ username: '', code: 'abcd', password: 'short' })).toEqual({
			username: 'Enter your username.',
			code: 'A recovery code has 12 characters.',
			password:
				'Too short. Use 12 to 128 characters. Letters outside the basic Latin alphabet and emoji count as more than one.'
		});
		expect(
			validateRecover({ username: 'ada', code: ' ABCD-EFGH-JKMN ', password: 'x'.repeat(12) })
		).toEqual({});
	});

	it('posts the username, the code and the new password, and signs the user in', async () => {
		const sent: unknown[] = [];
		const user = { user: { id: '9', username: 'ada' } };
		vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
			sent.push([url, JSON.parse(String(init.body))]);
			return new Response(JSON.stringify({ me: user }), {
				status: 200,
				headers: { 'Content-Type': 'application/json' }
			});
		});
		await recover({ username: ' ada ', code: 'abcd-efgh-jkmn', password: 'x'.repeat(12) });
		expect(sent).toEqual([
			[
				'/api/v1/auth/recover',
				{ username: 'ada', recovery_code: 'abcd-efgh-jkmn', new_password: 'x'.repeat(12) }
			]
		]);
		expect(me.value).toEqual(user);
	});

	it('uses one sentence for a wrong name, a wrong code and a used code', () => {
		expect(recoverMessage(new ApiFailure('invalid_credentials', 401, 'x'))).toBe(
			'Wrong username or recovery code, or the code was used already.'
		);
		expect(recoverMessage(new ApiFailure('forbidden', 403, 'x'))).toBe(
			'You cannot sign in with this account right now.'
		);
	});
});
