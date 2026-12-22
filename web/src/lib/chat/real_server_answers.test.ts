// The bodies the real snd answered to the web client in a demo run, read by
// the client's own error reader: each keeps its status, code, message, Retry-After and extra, and
// the chat's sentence for it is the one the screens show. The stand-ins of the earlier tracks
// answered in shapes written from the design; these are the server's own words.
import { describe, expect, it } from 'vitest';
import { failureFrom } from '#lib/api/client.ts';
import { chatSentence } from './warnings.ts';
import { WORDS } from './words.ts';

const answer = (status: number, body: string, headers: Record<string, string> = {}) =>
	failureFrom(
		new Response(body, { status, headers: { 'Content-Type': 'application/json', ...headers } })
	);

describe('what the real server answers', () => {
	it('answers a claim it refuses with one 404, whatever the reason', async () => {
		const e = await answer(404, '{"error":{"code":"not_found","message":"no such user"}}');
		expect(e).toMatchObject({ status: 404, code: 'not_found', message: 'no such user' });
		expect(chatSentence(e)).toBe(WORDS.cannotMessage);
	});

	it('answers a conversation the caller is not in with the not found of an unknown one', async () => {
		const e = await answer(404, '{"error":{"code":"not_found","message":"no such conversation"}}');
		expect(e).toMatchObject({ status: 404, code: 'not_found' });
	});

	it('refuses a write whose origin is wrong with 403 forbidden', async () => {
		const e = await answer(
			403,
			'{"error":{"code":"forbidden","message":"the request\'s origin is not allowed"}}'
		);
		expect(e).toMatchObject({ status: 403, code: 'forbidden' });
	});

	it('refuses bytes that are not an MLS message with 422 validation_failed', async () => {
		const e = await answer(
			422,
			'{"error":{"code":"validation_failed","message":"not an MLS group message"}}'
		);
		expect(e).toMatchObject({ status: 422, code: 'validation_failed' });
		expect(chatSentence(e)).toBe(WORDS.generic);
	});

	it('answers a send past the burst with 429, Retry-After and the rule in extra', async () => {
		const e = await answer(
			429,
			'{"error":{"code":"rate_limited","extra":{"limit":"rate"},"message":"too many requests"}}',
			{ 'Retry-After': '120' }
		);
		expect(e).toMatchObject({
			status: 429,
			code: 'rate_limited',
			retryAfter: 120,
			extra: { limit: 'rate' }
		});
		// The wait is the server's own, in words.
		expect(chatSentence(e)).toBe('You are doing that too often. Try again in 2 minutes.');
	});

	it('names no wait when a 429 comes without Retry-After', async () => {
		const e = await answer(
			429,
			'{"error":{"code":"rate_limited","message":"too many requests"}}',
			{}
		);
		expect(chatSentence(e)).toBe('You are doing that too often. Try again later.');
	});
});
