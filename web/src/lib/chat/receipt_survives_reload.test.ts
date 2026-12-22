// A message is read once: the module deletes its key as it decrypts (forward secrecy), so a second
// read of the same message fails. When a page goes away (a reload, a tab closed) between the
// module's read and the write of what it read, the next page fetches the message again from the
// saved position and can no longer read it: the message is lost and shown as undecryptable. This
// was the 2 in 4 flaky demo run: the demo opened the receiver's page again in the same
// moments a live message was being read. The plaintext and the position are therefore written
// before the module's state is, so a page that dies in between leaves a message the next page can
// still read.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Chat } from './conversations.ts';
import { ALICE, chatWorld, closeWorlds } from './chat-world.ts';
import { ChatError } from './warnings.ts';
import { WORDS } from './words.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function receiver() {
	const w = await chatWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	return { w, id };
}

// The next page of the same browser: a new Chat over the same store.
async function nextPage(w: Awaited<ReturnType<typeof chatWorld>>): Promise<Chat> {
	return Chat.open({
		userId: ALICE,
		store: w.store,
		module: w.module,
		now: () => w.clock.t,
		sleep: async () => {},
		retryMs: []
	});
}

const texts = async (chat: Chat, id: string) =>
	(await chat.readLog(id, 50)).entries.map((e) => e.text);

describe('a message read just before the page went away', { timeout: 40_000 }, () => {
	it('is read by the next page, which fetches it again from the saved position', async () => {
		const { w, id } = await receiver();
		w.bob.send(id, 'sent while the page was going away');
		// The page dies as it writes what it read: the first write of a log page never lands.
		const putIf = w.store.putIf.bind(w.store);
		let dead = true;
		w.store.putIf = async (name, bytes, version) => {
			if (dead && name.startsWith('log:')) {
				dead = false;
				throw new ChatError('closed');
			}
			return putIf(name, bytes, version);
		};
		await expect(w.chat.catchUp(id)).rejects.toMatchObject({ kind: 'closed' });
		const page = await nextPage(w);
		try {
			await page.catchUp(id);
			const shown = await texts(page, id);
			expect(shown).toContain('sent while the page was going away');
			expect(shown).not.toContain(WORDS.unreadable);
			expect((await page.rec(id)).lastSeq).toBe(w.hub.conv(id).messages.at(-1)!.seq);
		} finally {
			await page.close();
		}
	});

	it('is read once when two pages of the same store read it at the same time', async () => {
		const { w, id } = await receiver();
		w.bob.send(id, 'read by two pages');
		const page = await nextPage(w);
		try {
			await Promise.all([w.chat.catchUp(id), page.catchUp(id)]);
			const shown = await texts(w.chat, id);
			expect(shown.filter((t) => t === 'read by two pages')).toHaveLength(1);
			expect(shown).not.toContain(WORDS.unreadable);
		} finally {
			await page.close();
		}
	});
});
