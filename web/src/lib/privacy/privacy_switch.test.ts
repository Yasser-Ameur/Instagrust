import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { PRIVACY_TEXT } from '#lib/safety/sentences.ts';
import { changeHideNotes, changePrivate, privateWords, switchLocked } from './private.ts';
import { requestsApi } from './requests.ts';

describe('the words of the switch', () => {
	it('say plainly what a private account changes, including that followers stay', () => {
		expect(privateWords(true)).toBe(
			'Only people you approve can see your posts. New followers need your approval. People who already follow you stay and keep seeing your posts.'
		);
		expect(privateWords(true)).toContain('already follow you stay');
	});

	it('say what a public account changes, including the waiting requests', () => {
		expect(privateWords(false)).toBe(
			'Anyone can see your posts and follow you at once. Follow requests that are waiting stay in your list until you approve or deny them.'
		);
	});

	it('use no dash as punctuation', () => {
		for (const text of Object.values(PRIVACY_TEXT).flatMap((v) =>
			typeof v === 'string' ? [v] : Object.values(v)
		))
			expect(text, text).not.toMatch(/\s[-–—]\s|[–—]/);
	});
});

describe('who may use the switch', () => {
	it('is locked for an account under 18 and open for an adult', () => {
		expect(switchLocked(true)).toBe(true);
		expect(switchLocked(false)).toBe(false);
		expect(PRIVACY_TEXT.minor).toBe('Accounts under 18 are private, so this stays on.');
	});
});

describe('changing the setting', () => {
	it('patches the setting alone, as the server reads it, and says what happened', async () => {
		const update = vi.fn().mockResolvedValue({});
		const result = await changePrivate(true, update);
		expect(update).toHaveBeenCalledWith({ settings: { is_private: true } });
		expect(result).toEqual({ ok: true, words: PRIVACY_TEXT.savedOn });
		expect(await changePrivate(false, update)).toEqual({ ok: true, words: PRIVACY_TEXT.savedOff });
		expect(update).toHaveBeenLastCalledWith({ settings: { is_private: false } });
	});

	it('names a refusal, the wait of a 429 included', async () => {
		const limited = await changePrivate(
			true,
			vi.fn().mockRejectedValue(new ApiFailure('rate_limited', 429, 'x', 60))
		);
		expect(limited).toEqual({ ok: false, words: 'Too many attempts. Try again in 1 minute.' });
		const refused = await changePrivate(
			true,
			vi.fn().mockRejectedValue(new ApiFailure('validation_failed', 422, 'x'))
		);
		expect(refused).toEqual({
			ok: false,
			words: 'Some details were not accepted. Check them and try again.'
		});
		const out = await changePrivate(
			false,
			vi.fn().mockRejectedValue(new ApiFailure('unauthenticated', 401, 'x'))
		);
		expect(out).toEqual({ ok: false, words: 'You are signed out. Sign in again.' });
	});
});

describe('the routes of the follow requests', () => {
	it('list, approve and deny as the server defines them', async () => {
		const calls: string[] = [];
		vi.stubGlobal('fetch', (url: string, init: RequestInit) => {
			calls.push(`${init.method} ${url} ${init.body ?? ''}`);
			return Promise.resolve(
				init.method === 'GET'
					? new Response(JSON.stringify({ items: [], next_cursor: null }), { status: 200 })
					: new Response(null, { status: 204 })
			);
		});
		await requestsApi.list(null);
		await requestsApi.list('44');
		await requestsApi.approve('7');
		await requestsApi.deny('7');
		vi.unstubAllGlobals();
		expect(calls).toEqual([
			'GET /api/v1/me/follow-requests ',
			'GET /api/v1/me/follow-requests?cursor=44 ',
			'POST /api/v1/me/follow-requests/7/approve {}',
			'DELETE /api/v1/me/follow-requests/7 '
		]);
	});
});

describe('the Hide notes switch', () => {
	it('saves settings.hide_notes and says what happened', async () => {
		const update = vi.fn().mockResolvedValue({});
		await expect(changeHideNotes(true, update)).resolves.toEqual({
			ok: true,
			words: PRIVACY_TEXT.notesHidden
		});
		expect(update).toHaveBeenCalledWith({ settings: { hide_notes: true } });
		await expect(changeHideNotes(false, update)).resolves.toMatchObject({
			words: PRIVACY_TEXT.notesShown
		});
	});

	it('says plainly when a save fails', async () => {
		const update = vi.fn().mockRejectedValue(new ApiFailure('internal', 500, 'x'));
		const result = await changeHideNotes(true, update);
		expect(result.ok).toBe(false);
		expect(result.words).not.toBe('');
	});
});
