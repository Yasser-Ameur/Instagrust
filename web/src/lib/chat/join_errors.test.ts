// What happens after a Welcome was joined (DECISIONS Revision 69). Only the
// module's own answer to the join marks a Welcome refused. A failure of the store or of the network
// after the join says nothing about the Welcome: it propagates, the device is not told to rejoin,
// and the work is done again later (the group is then found held, see join_twice.test.ts).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds } from './chat-world.ts';
import { MLS_STATE } from './keypackages.ts';
import { ChatStoreError } from './store.ts';
import { openTab, tabStore } from './tab-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

describe('a failure after a successful join', { timeout: 60_000 }, () => {
	it('of the store does not mark the Welcome refused, spend it or ask to rejoin', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		let saved = false;
		let once = true;
		const tab = await openTab(
			w,
			tabStore(w.store, {
				onWrite: (name) => {
					if (saved && once && name.startsWith('conv:')) {
						once = false;
						throw new ChatStoreError('quota');
					}
					if (name === MLS_STATE) saved = true;
				}
			})
		);
		await expect(tab.joinWelcomes()).rejects.toBeInstanceOf(ChatStoreError);
		const rec = await tab.rec(id);
		expect(rec.refusedRows).toEqual([]);
		expect(rec.warning).toBeNull();
		expect(rec.rejoin).toBe('none');
		expect(w.hub.welcomes).toHaveLength(1);
		expect(w.hub.requests.filter((r) => r.path.endsWith('/rejoin'))).toEqual([]);
		// The next try finds the group held and finishes the work.
		await tab.joinWelcomes();
		const after = await tab.rec(id);
		expect(after.groupId).not.toBeNull();
		expect(after.warning).toBeNull();
		expect(w.hub.welcomes).toEqual([]);
	});

	it('of the network in the catch up does not mark the Welcome refused or ask to rejoin', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		w.bob.send(id, 'after the join');
		w.hub.faults.push({ match: /GET \/conversations\/\d+\/messages/, times: 1, mode: 'lose' });
		await w.chat.joinWelcomes();
		const rec = await w.chat.rec(id);
		expect(rec.refusedRows).toEqual([]);
		expect(rec.warning).toBeNull();
		expect(rec.rejoin).toBe('none');
		expect(rec.groupId).not.toBeNull();
		expect(w.hub.requests.filter((r) => r.path.endsWith('/rejoin'))).toEqual([]);
		await w.chat.catchUp(id);
		const texts = (await w.chat.readLog(id, 50)).entries.map((e) => e.text);
		expect(texts).toContain('after the join');
	});
});
