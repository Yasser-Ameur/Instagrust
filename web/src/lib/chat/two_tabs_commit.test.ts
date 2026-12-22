// Two tabs of one profile that both make a commit of their own at the same moment (DECISIONS
// Revision 69). A commit is made, sent and merged as one step under the
// lock of the MLS state, so the other tab waits, reads the state the first left, and finds the
// work done; a 409 means another tab or device won, and the device reads and decides again, at
// most a few times, and never asks to rejoin for it.
//
// The Web Locks are a first come first served stub (tab-fakes.ts). The module is the fake one
// (chat-fakes.ts), so these tests state the order of the steps, not what the real MLS client does.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds, type World } from './chat-world.ts';
import type { Chat } from './conversations.ts';
import { MLS_STATE } from './keypackages.ts';
import { openTab, settleTabs, stubLocks, tabStore } from './tab-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const DEVICE = '9200000000000001';

async function group(): Promise<{ w: World; id: string; a: Chat; b: Chat }> {
	stubLocks();
	const w = await chatWorld({ retryMs: [] });
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	const b = await openTab(w);
	// A request takes time, as on a network: one tab's commit is under way while the other goes on.
	w.hub.delayMs = 3;
	return { w, id, a: w.chat, b };
}

const rejoins = (w: World) => w.hub.requests.filter((r) => r.path.endsWith('/rejoin'));
const commitPosts = (w: World, id: string) =>
	w.hub.requests.filter(
		(r) =>
			r.method === 'POST' &&
			r.path === `/conversations/${id}/messages` &&
			(r.body as { declared: unknown }).declared !== null
	);

async function expectWhole(w: World, id: string, ...tabs: Chat[]) {
	for (const t of tabs) {
		const rec = await t.rec(id);
		expect(rec.rejoin).toBe('none');
		expect(rec.warning).toBeNull();
		expect(rec.pendingCommit).toBeNull();
		expect(rec.epoch).toBe(w.hub.conv(id).epoch);
	}
	expect(rejoins(w)).toHaveLength(0);
}

describe('two tabs that both commit', { timeout: 120_000 }, () => {
	it('a removal both tabs find pending is committed once, with no rejoin', async () => {
		const { w, id, a, b } = await group();
		w.hub.certifyPeerDevice(w.bob, DEVICE);
		await a.pendingAdds();
		w.hub.revokeDevice(DEVICE);
		const before = commitPosts(w, id).length;
		await Promise.all([a.removals(id, [DEVICE]), b.removals(id, [DEVICE])]);
		expect(w.hub.conv(id).removals).toEqual([]);
		expect(commitPosts(w, id).length - before).toBe(1);
		await expectWhole(w, id, a, b);
	});

	it('removals and adds one after the other, both tabs racing each round, leave both whole', async () => {
		const { w, id, a, b } = await group();
		for (let k = 0; k < 3; k++) {
			const device = `92000000000001${String(k).padStart(2, '0')}`;
			w.hub.certifyPeerDevice(w.bob, device);
			await Promise.all([a.sync(), b.sync()]);
			expect(w.hub.conv(id).devices.map((d) => d.device_id)).toContain(device);
			w.hub.revokeDevice(device);
			await Promise.all([a.sync(), b.sync()]);
			expect(w.hub.conv(id).removals).toEqual([]);
			expect(w.hub.conv(id).devices.map((d) => d.device_id)).not.toContain(device);
			const sent = await Promise.all([a.send(id, `a${k}`), b.send(id, `b${k}`)]);
			expect(sent.map((s) => s.state)).toEqual(['sent', 'sent']);
		}
		await expectWhole(w, id, a, b);
		const shown = (await a.readLog(id, 50)).entries.map((e) => e.text);
		for (let k = 0; k < 3; k++) {
			expect(shown.filter((t) => t === `a${k}`)).toHaveLength(1);
			expect(shown.filter((t) => t === `b${k}`)).toHaveLength(1);
		}
	});

	it("a tab that builds its commit while the other tab has built and not yet recorded its own does not take the other's commit for itself", async () => {
		stubLocks();
		const w = await chatWorld({ retryMs: [] });
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		w.hub.certifyPeerDevice(w.bob, DEVICE);
		await w.chat.pendingAdds();
		// Tab A is stopped at its first write of the conversation's record after its state was
		// saved with the commit it built: the commit exists in the state and is not yet in the record.
		let armed = false;
		let stateSaved = false;
		let paused = false;
		const other: { b?: Chat; run?: Promise<unknown> } = {};
		const a = await openTab(
			w,
			tabStore(w.store, {
				onWrite: async (name) => {
					if (!armed) return;
					if (name === MLS_STATE) stateSaved = true;
					else if (stateSaved && !paused && name.startsWith('conv:')) {
						paused = true;
						other.run = other.b!.removals(id, [DEVICE]).catch(() => {});
						// A waits until B has saved the state once (as a tab that builds does), or a while.
						await Promise.race([bSaved, new Promise((r) => setTimeout(r, 1500))]);
						await settleTabs();
					}
				}
			})
		);
		let saved!: () => void;
		const bSaved = new Promise<void>((r) => (saved = r));
		let listen = false;
		const b = await openTab(
			w,
			tabStore(w.store, { onWrite: (name) => void (listen && name === MLS_STATE && saved()) })
		);
		other.b = b;
		await a.catchUp(id);
		await b.catchUp(id);
		w.hub.revokeDevice(DEVICE);
		listen = true;
		armed = true;
		await a.removals(id, [DEVICE]);
		await other.run;
		expect(paused).toBe(true);
		await a.sync();
		await b.sync();
		expect(w.hub.conv(id).removals).toEqual([]);
		await expectWhole(w, id, a, b);
		expect((await a.send(id, 'after')).state).toBe('sent');
		expect((await b.send(id, 'after too')).state).toBe('sent');
		await expectWhole(w, id, a, b);
	});
});
