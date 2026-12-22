// The echo of this device's own commit after a page died between the merge of the commit (the state
// is saved) and the write of the record that clears it as pending (DECISIONS Revision 69). The new page finds the commit still pending, sends it again under the same
// client_msg_id (the server answers a repeat with the first result), finds nothing left to merge and
// lets it go; the echo then brings the record to the state's epoch. No warning, no rejoin, and the
// commit is on the server once.
//
// These tests run on the fake sn-mls module (chat-fakes.ts).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds } from './chat-world.ts';
import { MLS_STATE } from './keypackages.ts';
import { openTab, tabStore } from './tab-fakes.ts';
import { ChatError } from './warnings.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

describe(
	'the echo of an own commit after a death between the merge and the record',
	{ timeout: 60_000 },
	() => {
		it('is handled with no warning, no rejoin and the commit once on the server', async () => {
			const w = await chatWorld();
			const id = w.hub.peerStartsDirect(w.bob);
			await w.chat.sync();
			await w.chat.accept(id);
			w.hub.certifyPeerDevice(w.bob, '9200000000000001');
			// The page dies at the first record write after the state saved by the merge.
			const posted = () =>
				w.hub.requests.some(
					(r) =>
						r.method === 'POST' &&
						/\/messages$/.test(r.path) &&
						(r.body as { declared: unknown }).declared
				);
			let merged = false;
			const dead = await openTab(
				w,
				tabStore(w.store, {
					onWrite: (name) => {
						if (merged && name.startsWith('conv:')) throw new ChatError('closed');
						if (name === MLS_STATE && posted()) merged = true;
					}
				})
			);
			await expect(dead.pendingAdds()).rejects.toMatchObject({ kind: 'closed' });
			expect(merged).toBe(true);
			expect((await w.chat.rec(id)).pendingCommit).not.toBeNull();
			const page = await openTab(w);
			await page.sync();
			await page.sync();
			const rec = await page.rec(id);
			expect(rec.pendingCommit).toBeNull();
			expect(rec.warning).toBeNull();
			expect(rec.rejoin).toBe('none');
			expect(rec.epoch).toBe(w.hub.conv(id).epoch);
			const own = w.hub
				.conv(id)
				.messages.filter(
					(m) => m.content_type === 'commit' && m.sender_device_id === w.hub.myDevice
				);
			expect(own).toHaveLength(1);
		});
	}
);
