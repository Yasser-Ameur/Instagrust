import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { quoteLine } from './notes.ts';
import { sendReply } from './reply.ts';

// A reply to a note quotes the note, and the quote is part of the message that is sealed: the
// server, which never reads a message, must learn neither the note's text nor the reply from
// anything else the browser sends. The fake transport below records every request the page could
// make; the fake chat records the one plaintext handed to the seal.
const QUOTE = 'Out for a run, back at six';
const TYPED = 'Nice, which route?';

type Seen = { url: string; method: string; headers: string; body: string };

function recordRequests(): Seen[] {
	const seen: Seen[] = [];
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: unknown, init?: RequestInit) => {
			seen.push({
				url: String(input),
				method: init?.method ?? 'GET',
				headers: JSON.stringify(init?.headers ?? {}),
				body: typeof init?.body === 'string' ? init.body : String(init?.body ?? '')
			});
			return new Response('{}', { status: 200 });
		})
	);
	return seen;
}

afterEach(() => vi.unstubAllGlobals());

describe('the reply to a note', () => {
	it('hands the quote and the reply to the seal as one message, and sends nothing else', async () => {
		const seen = recordRequests();
		const sealed: { id: string; text: string }[] = [];
		const chat = {
			send: async (id: string, text: string) => {
				sealed.push({ id, text });
				return { state: 'sent' as const };
			}
		};
		const out = await sendReply(chat, '42', QUOTE, TYPED);
		expect(out.state).toBe('sent');
		expect(sealed).toEqual([{ id: '42', text: `${quoteLine(QUOTE)}\n${TYPED}` }]);
		for (const r of seen) {
			for (const part of [r.url, r.headers, r.body]) {
				expect(part).not.toContain(QUOTE);
				expect(part).not.toContain(TYPED);
				expect(part).not.toContain(encodeURIComponent(QUOTE));
				expect(part).not.toContain(encodeURIComponent(TYPED));
			}
		}
	});

	it('sends the typed text alone when there is no quote', async () => {
		const sealed: string[] = [];
		const chat = {
			send: async (_id: string, text: string) => {
				sealed.push(text);
				return { state: 'sent' as const };
			}
		};
		await sendReply(chat, '42', '', TYPED);
		expect(sealed).toEqual([TYPED]);
	});
});

// The thread screen is the only place a quote is held. Its source may show the quote, clear it,
// take it from the hand off and give it to `sendReply`; it may not put it anywhere else.
describe('the thread screen', () => {
	const source = readFileSync(
		new URL('../../routes/(app)/chat/[id]/Thread.svelte', import.meta.url),
		'utf8'
	);
	const lines = source.split('\n').filter((l) => !/^\s*(\/\/|\*|<!--)/.test(l));

	it('uses the quote only to show it, clear it and seal it with the message', () => {
		const allowed = [
			/^\s*let replyQuote = \$state\(''\);/,
			/if \(!direct \|\| replyQuote\) return;/,
			/^\s*replyQuote = quote;/,
			/^\s*replyQuote = '';/,
			/\{#if replyQuote\}/,
			/\{quoteLine\(replyQuote\)\}/,
			/sendReply\(openChat\(userId\), id, replyQuote, typed\)/
		];
		const stray = lines.filter((l) => /replyQuote/.test(l) && !allowed.some((a) => a.test(l)));
		expect(stray).toEqual([]);
		expect(
			lines.some((l) => /sendReply\(openChat\(userId\), id, replyQuote, typed\)/.test(l))
		).toBe(true);
	});

	it('makes no request of its own with the text of a message', () => {
		const calls = lines.filter((l) => /\bfetch\(|\bapi\(|\bapi<|sendBeacon|XMLHttpRequest/.test(l));
		expect(calls).toEqual([]);
	});
});
