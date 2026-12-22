// Two tabs of one profile that must rejoin (DECISIONS Revision 69). The
// decision to rejoin, the ask, and the handling of the Welcome that answers it all read the saved
// state under the lock: a Welcome for an epoch the saved state already reached is a join that was
// done, never a refusal, so one rejoin gives one ask and one gap note whatever the number of tabs.
//
// The record is planted ahead of the saved MLS state (a state restored from an older copy of the
// profile, or one store lost), which is what makes a device ask to rejoin before it does anything.
// The Web Locks are a first come first served stub (tab-fakes.ts); the module is the fake one.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds, servePeer, type World } from './chat-world.ts';
import type { Chat } from './conversations.ts';
import { openTab, stubLocks, tabStore } from './tab-fakes.ts';
import { WORDS } from './words.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const rejoins = (w: World) => w.hub.requests.filter((r) => r.path.endsWith('/rejoin'));

async function plantedTabs(tabs = 2): Promise<{ w: World; id: string; all: Chat[] }> {
	stubLocks();
	const w = await chatWorld({ retryMs: [] });
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	w.bob.send(id, 'before');
	await w.chat.catchUp(id);
	const all = [w.chat];
	for (let i = 1; i < tabs; i++) all.push(await openTab(w));
	// The record says an epoch the saved state has not reached.
	await w.chat.update(id, (r) => (r.epoch += 2));
	return { w, id, all };
}

const notes = async (chat: Chat, id: string) =>
	(await chat.readLog(id, 100)).entries.filter((e) => e.text === WORDS.missing);

describe('two tabs that must rejoin', { timeout: 120_000 }, () => {
	it('make one ask and show one note, as one tab does', async () => {
		const { w, id, all } = await plantedTabs();
		w.hub.delayMs = 3;
		await Promise.all(all.map((t) => t.sync()));
		expect(rejoins(w)).toHaveLength(1);
		expect(servePeer(w, id)).toBe(1);
		await Promise.all(all.map((t) => t.sync()));
		await Promise.all(all.map((t) => t.sync()));
		for (const t of all) {
			const rec = await t.rec(id);
			expect(rec.rejoin).toBe('none');
			expect(rec.refusedRows).toEqual([]);
		}
		expect(rejoins(w)).toHaveLength(1);
		expect(await notes(w.chat, id)).toHaveLength(1);
		w.bob.send(id, 'after');
		await Promise.all(all.map((t) => t.catchUp(id)));
		const texts = (await w.chat.readLog(id, 100)).entries.map((e) => e.text);
		expect(texts.filter((t) => t === 'after')).toHaveLength(1);
		await w.chat.acknowledgeWarning(id);
		expect((await w.chat.send(id, 'mine')).state).toBe('sent');
	});

	it('three tabs asking and joining at once still make one ask and one note', async () => {
		const { w, id, all } = await plantedTabs(3);
		w.hub.delayMs = 2;
		await Promise.all(all.map((t) => t.sync()));
		servePeer(w, id);
		await Promise.all(all.map((t) => t.sync()));
		await Promise.all(all.map((t) => t.sync()));
		expect(rejoins(w)).toHaveLength(1);
		expect(await notes(w.chat, id)).toHaveLength(1);
		expect((await w.chat.rec(id)).refusedRows).toEqual([]);
	});

	it('a tab that joined an answer to the rejoin and a tab that read the record before it do not ask again', async () => {
		const { w, id, all } = await plantedTabs();
		const [a, b] = all;
		await a.sync();
		servePeer(w, id);
		// B reads the Welcome row and the record of the rejoin that is waiting, then A joins first.
		w.hub.delayMs = 3;
		await Promise.all([a.sync(), b.sync()]);
		w.clock.t += 60_000;
		await Promise.all([a.sync(), b.sync()]);
		expect(rejoins(w)).toHaveLength(1);
		expect((await b.rec(id)).refusedRows).toEqual([]);
		expect(await notes(b, id)).toHaveLength(1);
	});

	it('after a server outage the ask is retried by one tab, and the answer still gives one note', async () => {
		const { w, id, all } = await plantedTabs();
		w.hub.faults.push({
			match: /POST \/conversations\/\d+\/rejoin$/,
			times: 2,
			mode: 'status',
			status: 503
		});
		for (let t = 0; t < 120_000; t += 5_000) {
			w.clock.t += 5_000;
			await Promise.all(all.map((x) => x.sync()));
		}
		// Two asks fail, the third lands: the three asks are the cap, made by whichever tab was due.
		expect(rejoins(w)).toHaveLength(3);
		servePeer(w, id);
		await Promise.all(all.map((t) => t.sync()));
		await Promise.all(all.map((t) => t.sync()));
		expect(rejoins(w)).toHaveLength(3);
		expect(await notes(w.chat, id)).toHaveLength(1);
		for (const t of all) expect((await t.rec(id)).refusedRows).toEqual([]);
	});

	it('a tab that asks while the other is making its ask waits for it, and is not due', async () => {
		stubLocks();
		const w = await chatWorld({ retryMs: [] });
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		// Tab A is stopped at the write that counts its ask, after it read the record; tab B asks then.
		let armed = false;
		const other: { b?: Chat; ask?: Promise<void> } = {};
		const a = await openTab(
			w,
			tabStore(w.store, {
				onWrite: async (name) => {
					if (!armed || !name.startsWith('conv:')) return;
					armed = false;
					other.ask = other.b!.requestRejoin(id);
					await new Promise((r) => setTimeout(r, 150));
				}
			})
		);
		other.b = await openTab(w);
		await a.warn(id, 'refused');
		armed = true;
		await a.requestRejoin(id);
		await other.ask;
		expect(rejoins(w)).toHaveLength(1);
		expect((await a.rec(id)).asks).toBe(1);
	});
});
