// Two tabs of one browser on one chat store (DECISIONS Revision 69). The
// tabs take one Web Lock around every change of the MLS state and around the read of the place, so
// they cannot interleave; where the browser has no Web Locks the commit is still recognised as
// applied and a log page is still written only over the version read. A tab is paused at each of
// its writes in turn while the other runs.
//
// These tests run on the fake sn-mls module (chat-fakes.ts); the Web Locks are a first come first
// served stub (tab-fakes.ts), not a browser's.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, chatWorld, closeWorlds, type World } from './chat-world.ts';
import type { Chat } from './conversations.ts';
import { openTab, noLocks, settleTabs, stubLocks, tabStore } from './tab-fakes.ts';
import { WORDS } from './words.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function receiver(): Promise<{ w: World; id: string }> {
	const w = await chatWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	return { w, id };
}

const texts = async (chat: Chat, id: string) =>
	(await chat.readLog(id, 50)).entries.map((e) => e.text);

// Tab A handles what the peer sent; at its kth write (from 1) tab B starts the same catch up and
// is given time to run before A goes on. Returns the number of writes A made.
async function race(
	k: number,
	peer: (w: World, id: string) => void
): Promise<{ w: World; id: string; a: Chat; b: Chat; writes: number }> {
	const { w, id } = await receiver();
	peer(w, id);
	let count = 0;
	let started: Promise<void> | null = null;
	const other: { b?: Chat } = {};
	const a = await openTab(
		w,
		tabStore(w.store, {
			onWrite: async () => {
				count += 1;
				if (count === k && other.b) {
					started = other.b.catchUp(id);
					started.catch(() => {});
					await settleTabs();
				}
			}
		})
	);
	const b = await openTab(w);
	other.b = b;
	await a.catchUp(id);
	if (started) await started;
	return { w, id, a, b, writes: count };
}

const commitThenMessage = (w: World, id: string) => {
	w.bob.commit(id, (c, g) => c.self_update(g));
	w.bob.send(id, 'after the commit');
};

describe('two tabs handling a commit and then a message', { timeout: 240_000 }, () => {
	it('lose no message, mark none unreadable and ask to rejoin nowhere, paused at every write', async () => {
		stubLocks();
		const probe = await race(Infinity, commitThenMessage);
		const writes = probe.writes;
		await closeWorlds();
		expect(writes).toBeGreaterThanOrEqual(4);
		for (let k = 1; k <= writes; k++) {
			const { w, id, a } = await race(k, commitThenMessage);
			await a.catchUp(id);
			const shown = await texts(a, id);
			const rec = await a.rec(id);
			expect(
				shown.filter((t) => t === 'after the commit'),
				`pause at write ${k}`
			).toHaveLength(1);
			expect(shown, `pause at write ${k}`).not.toContain(WORDS.unreadable);
			expect(rec.rejoin, `pause at write ${k}`).toBe('none');
			expect(rec.warning, `pause at write ${k}`).toBeNull();
			expect(rec.epoch, `pause at write ${k}`).toBe(w.hub.conv(id).epoch);
			await closeWorlds();
		}
	});

	it('lose no message either where the browser has no Web Locks', async () => {
		noLocks();
		const probe = await race(Infinity, commitThenMessage);
		const writes = probe.writes;
		await closeWorlds();
		for (let k = 1; k <= writes; k++) {
			const { w, id, a } = await race(k, commitThenMessage);
			await a.catchUp(id);
			const shown = await texts(a, id);
			const rec = await a.rec(id);
			expect(
				shown.filter((t) => t === 'after the commit'),
				`pause at write ${k}`
			).toHaveLength(1);
			expect(shown, `pause at write ${k}`).not.toContain(WORDS.unreadable);
			expect(rec.rejoin, `pause at write ${k}`).toBe('none');
			expect(rec.epoch, `pause at write ${k}`).toBe(w.hub.conv(id).epoch);
			await closeWorlds();
		}
	});

	it('take the lock named for the user around each change of the state', async () => {
		const seen = stubLocks();
		const { w, id } = await receiver();
		commitThenMessage(w, id);
		const tab = await openTab(w);
		await tab.catchUp(id);
		expect(seen.held.length).toBeGreaterThan(0);
		expect(new Set(seen.held).size).toBe(1);
		expect(seen.held[0]).toContain(ALICE);
	});
});

describe('two tabs appending to one log page', { timeout: 60_000 }, () => {
	it('lose neither entry', async () => {
		const { w, id } = await receiver();
		// Each tab reads the page before either writes it.
		let reads = 0;
		let open!: () => void;
		const both = new Promise<void>((r) => (open = r));
		const held = async (name: string) => {
			if (!name.startsWith('log:') || reads >= 2) return;
			reads += 1;
			if (reads === 2) open();
			await both;
		};
		const a = await openTab(w, tabStore(w.store, { onRead: held }));
		const b = await openTab(w, tabStore(w.store, { onRead: held }));
		const entry = (n: number) => ({
			seq: 0,
			id: `own${n}`.padEnd(32, '0'),
			user: null,
			ts: n,
			own: true,
			kind: 'text' as const,
			text: `entry ${n}`
		});
		await Promise.all([a.appendLog(id, [entry(1)]), b.appendLog(id, [entry(2)])]);
		const shown = await texts(a, id);
		expect(shown).toContain('entry 1');
		expect(shown).toContain('entry 2');
	});
});
