// The lock of the MLS state is never held across a retry sleep or across more than one request try
// (DECISIONS Revision 69). A commit POST that hangs ends after one request
// limit; the tab lets the lock go, and the next try starts from the saved state, after the tabs
// that were waiting. So the longest one tab keeps another waiting is one request limit.
//
// The limit is `lockRequestMs` (30 s by default), set to 1 s here, so "within 31 s" reads as
// "within a little over one limit"; three tries under the lock would take three limits.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { stubLocks } from './tab-fakes.ts';
import { ALICE } from './chat-world.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const LIMIT = 1_000;
const DEVICE = '9200000000000001';

describe('a commit POST that hangs', { timeout: 60_000 }, () => {
	it('keeps another tab waiting for one request limit, not for every try', async () => {
		stubLocks();
		const w = await chatWorld({ retryMs: [] });
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		w.hub.certifyPeerDevice(w.bob, DEVICE);
		const sleeps: number[] = [];
		const open = (sleep: (ms: number) => Promise<void>) =>
			Chat.open({
				userId: ALICE,
				store: w.store,
				module: w.module,
				now: () => w.clock.t,
				sleep,
				retryMs: [],
				lockRequestMs: LIMIT
			});
		const a = await open(async (ms) => void sleeps.push(ms));
		const b = await open(async () => {});
		await a.catchUp(id);
		await b.catchUp(id);
		// Every commit POST hangs until its request limit ends it; a message goes through.
		const inner = globalThis.fetch;
		let commitTries = 0;
		vi.stubGlobal('fetch', (url: string, init?: RequestInit) => {
			const body = typeof init?.body === 'string' ? JSON.parse(init.body) : null;
			if (init?.method === 'POST' && body?.declared) {
				commitTries += 1;
				return new Promise<Response>((_, reject) =>
					init.signal?.addEventListener('abort', () => reject(new DOMException('x', 'AbortError')))
				);
			}
			return inner(url, init);
		});
		const adding = a.pendingAdds().catch(() => {});
		await vi.waitFor(() => expect(commitTries).toBe(1));
		const began = Date.now();
		const sent = await b.send(id, 'typed while the commit hangs');
		const waited = Date.now() - began;
		expect(sent.state).toBe('sent');
		expect(waited).toBeLessThan(LIMIT * 2);
		// The other tab's message went out between the first try and the second.
		expect(commitTries).toBeLessThanOrEqual(2);
		await adding;
		// The tries go on one at a time, three in all, with the waits between them outside the lock.
		expect(commitTries).toBe(3);
		expect(sleeps).toEqual([1_000, 2_000]);
		await b.close();
	});
});
