// A request that gets no answer never holds the lock of the MLS state for good (DECISIONS Revision
// 69). A request made while the lock is held ends after a time limit and is
// a failure that can be retried; a tab that closes does not wait for the lock of another.
//
// Tab B reads a message the hub mangled, which makes it fetch that message again while it holds
// the lock; that second fetch is the one that stalls. The limit is `lockRequestMs` (30 s by
// default), set short here. Web Locks are a first come first served stub (tab-fakes.ts).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { chatWorld, closeWorlds, ALICE, type World } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { stubLocks } from './tab-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const later = (ms: number) => new Promise<'late'>((r) => setTimeout(() => r('late'), ms));

async function stalledTab(lockRequestMs?: number) {
	const locks = stubLocks();
	const w = await chatWorld({ retryMs: [] });
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	w.bob.send(id, 'read by the stalled tab');
	const b = await Chat.open({
		userId: ALICE,
		store: w.store,
		module: w.module,
		now: () => w.clock.t,
		sleep: async () => {},
		retryMs: [],
		lockRequestMs
	});
	// The page of messages is mangled once; the second fetch of that message never answers.
	w.hub.mangleOnce = true;
	w.hub.faults.push({ match: /GET .*messages\?.*limit=1$/, times: 1, mode: 'stall' });
	const reading = b.catchUp(id).then(
		() => null,
		(e: unknown) => e
	);
	await vi.waitFor(() => expect(w.hub.stalled).toHaveLength(1));
	return { w, id, b, reading, locks };
}

const finish = async (w: World, b: Chat) => {
	w.hub.release();
	await b.close();
};

describe('a request that stalls while a tab holds the lock', { timeout: 60_000 }, () => {
	it('ends after the limit, as a failure to retry, and the other tab can send and read', async () => {
		const { w, id, b, reading } = await stalledTab(300);
		try {
			const sent = await Promise.race([w.chat.send(id, 'sent meanwhile'), later(5_000)]);
			expect(sent).toMatchObject({ state: 'sent' });
			const failure = await reading;
			expect(failure).toBeInstanceOf(ApiFailure);
			expect((failure as ApiFailure).status).toBe(0);
			// The stalled tab did not refuse the conversation for it.
			const rec = await b.rec(id);
			expect(rec.warning).toBeNull();
			expect(rec.rejoin).toBe('none');
			await w.chat.catchUp(id);
			const shown = (await w.chat.readLog(id, 50)).entries.map((e) => e.text);
			expect(shown).toContain('sent meanwhile');
		} finally {
			await finish(w, b);
		}
	});

	it('does not keep a tab that closes waiting for the lock', async () => {
		const { w, id, b, locks } = await stalledTab();
		try {
			const waiting = w.chat.send(id, 'waits for the lock').then(
				() => null,
				() => null
			);
			await vi.waitFor(() => expect(locks.waiting()).toBe(1));
			const closed = await Promise.race([
				w.chat.close().then(() => 'closed' as const),
				later(1_500)
			]);
			expect(closed).toBe('closed');
			await waiting;
		} finally {
			await finish(w, b);
		}
	});

	it('shows a message typed meanwhile as pending at once, and sends it when the lock frees', async () => {
		const { w, id, b, reading } = await stalledTab();
		try {
			// This tab already has a read waiting for the lock when the user sends.
			const read = w.chat.catchUp(id).catch(() => {});
			await vi.waitFor(() => expect(w.hub.stalled).toHaveLength(1));
			const sending = w.chat.send(id, 'typed meanwhile');
			await vi.waitFor(
				async () => {
					const rec = await w.chat.rec(id);
					expect(rec.outbox.map((e) => [e.text, e.state])).toEqual([['typed meanwhile', 'new']]);
				},
				{ timeout: 1_000 }
			);
			w.hub.release();
			await reading;
			await read;
			expect(await sending).toMatchObject({ state: 'sent' });
			expect((await w.chat.rec(id)).outbox).toEqual([]);
		} finally {
			await finish(w, b);
		}
	});
});
