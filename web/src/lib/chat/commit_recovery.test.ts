// What a device does with a commit it received, when the page dies, a write fails or the state
// cannot be saved (DECISIONS Revision 69). A received commit saves the MLS
// state first and the epoch and place after it, so a death between the two leaves the state ahead
// of the place; the commit comes again and the device knows it has applied it. A device never
// encrypts at an epoch older than the one its own record says it has seen.
//
// These tests run on the fake sn-mls module (chat-fakes.ts): it has the contract of the real one
// (the error prefixes, a commit refused at another epoch, a read key gone) and not its cryptography.
// The wasm module that the other chat tests load is the stream and archive part only, so a death
// and redelivery run on the real MlsClient is left (DESIGN 4.10.7).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds, servePeer, type World } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { MLS_STATE } from './keypackages.ts';
import { ChatStoreError } from './store.ts';
import { openTab, tabStore } from './tab-fakes.ts';
import { ChatError, chatSentence } from './warnings.ts';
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

const commit = (w: World, id: string) => w.bob.commit(id, (c, g) => c.self_update(g));
const texts = async (chat: Chat, id: string) =>
	(await chat.readLog(id, 50)).entries.map((e) => e.text);

// The writes of one tab, in order; the nth (from 1) throws `die` before it lands, as a page that is
// gone does.
function dying(w: World, dieAt: number, die: () => Error = () => new ChatError('closed')) {
	const names: string[] = [];
	const store = tabStore(w.store, {
		onWrite: (name) => {
			names.push(name);
			if (names.length === dieAt) throw die();
		}
	});
	return { store, names };
}

// How many writes a catch up over one commit makes.
async function writesOfACommit(): Promise<number> {
	const { w, id } = await receiver();
	commit(w, id);
	const probe = dying(w, Infinity);
	const tab = await openTab(w, probe.store);
	await tab.catchUp(id);
	await tab.close();
	const n = probe.names.length;
	await closeWorlds();
	return n;
}

describe('a received commit', { timeout: 120_000 }, () => {
	it('saves the MLS state before the epoch and the place', async () => {
		const { w, id } = await receiver();
		commit(w, id);
		const conv = w.hub.conv(id);
		let atState: { epoch: number; lastSeq: number } | null = null;
		const tab = await openTab(
			w,
			tabStore(w.store, {
				onWrite: async (name) => {
					if (name === MLS_STATE) {
						const r = await w.chat.rec(id);
						atState = { epoch: r.epoch, lastSeq: r.lastSeq };
					}
				}
			})
		);
		const before = await tab.rec(id);
		await tab.catchUp(id);
		// Nothing of the commit is in the record when the state is saved.
		expect(atState).toEqual({ epoch: before.epoch, lastSeq: before.lastSeq });
		expect((await tab.rec(id)).epoch).toBe(conv.epoch);
	});

	it('is applied once whichever write the page dies at, with no warning and no rejoin', async () => {
		const writes = await writesOfACommit();
		expect(writes).toBeGreaterThanOrEqual(2);
		for (let k = 1; k <= writes; k++) {
			const { w, id } = await receiver();
			commit(w, id);
			const dead = dying(w, k);
			const first = await openTab(w, dead.store);
			await expect(first.catchUp(id), `death at write ${k}`).rejects.toMatchObject({
				kind: 'closed'
			});
			// The peer writes again before this device is back.
			w.bob.send(id, 'after the commit');
			const page = await openTab(w);
			await page.catchUp(id);
			const shown = await texts(page, id);
			const rec = await page.rec(id);
			expect(
				shown.filter((t) => t === 'after the commit'),
				`write ${k}`
			).toHaveLength(1);
			expect(shown, `write ${k}`).not.toContain(WORDS.unreadable);
			expect(rec.rejoin, `write ${k}`).toBe('none');
			expect(rec.warning, `write ${k}`).toBeNull();
			expect(rec.epoch, `write ${k}`).toBe(w.hub.conv(id).epoch);
		}
	});

	it('comes again after the state was saved: it is recognised as applied, with no rejoin', async () => {
		const { w, id } = await receiver();
		commit(w, id);
		const conv = w.hub.conv(id);
		const first = await openTab(w);
		await first.catchUp(id);
		// The record is put back as a page that died after saving the state would have left it.
		const lastSeq = (await w.chat.rec(id)).lastSeq - 1;
		const epoch = (await w.chat.rec(id)).epoch - 1;
		await first.update(id, (r) => {
			r.lastSeq = lastSeq;
			r.epoch = epoch;
		});
		const page = await openTab(w);
		await page.catchUp(id);
		const rec = await page.rec(id);
		expect(rec.rejoin).toBe('none');
		expect(rec.warning).toBeNull();
		expect(rec.epoch).toBe(conv.epoch);
		expect(rec.lastSeq).toBe(conv.messages.at(-1)!.seq);
	});

	it('is not applied when the save of the state is lost five times: nothing of it is in the record', async () => {
		const { w, id } = await receiver();
		commit(w, id);
		const before = await w.chat.rec(id);
		const tab = await openTab(w, tabStore(w.store, { putIfFails: (n) => n === MLS_STATE }));
		await expect(tab.catchUp(id)).rejects.toMatchObject({ kind: 'busy' });
		const rec = await tab.rec(id);
		expect({ epoch: rec.epoch, lastSeq: rec.lastSeq }).toEqual({
			epoch: before.epoch,
			lastSeq: before.lastSeq
		});
	});

	it('is read again, not refused, after a failed write of the store', async () => {
		const { w, id } = await receiver();
		commit(w, id);
		let once = true;
		const tab = await openTab(
			w,
			tabStore(w.store, {
				onWrite: (name) => {
					if (name.startsWith('conv') && once) {
						once = false;
						throw new ChatStoreError('quota');
					}
				}
			})
		);
		await expect(tab.catchUp(id)).rejects.toBeInstanceOf(ChatStoreError);
		const rec = await tab.rec(id);
		expect(rec.warning).toBeNull();
		expect(rec.rejoin).toBe('none');
		await tab.catchUp(id);
		const after = await tab.rec(id);
		expect(after.epoch).toBe(w.hub.conv(id).epoch);
		expect(after.warning).toBeNull();
	});
});

describe('a received message', { timeout: 60_000 }, () => {
	it('is not logged as unreadable and the place does not move when the store fails', async () => {
		const { w, id } = await receiver();
		w.bob.send(id, 'while the disk is full');
		const before = await w.chat.rec(id);
		let once = true;
		const tab = await openTab(
			w,
			tabStore(w.store, {
				onWrite: (name) => {
					if (name.startsWith('log:') && once) {
						once = false;
						throw new ChatStoreError('quota');
					}
				}
			})
		);
		await expect(tab.catchUp(id)).rejects.toBeInstanceOf(ChatStoreError);
		expect(await texts(tab, id)).not.toContain(WORDS.unreadable);
		expect((await tab.rec(id)).lastSeq).toBe(before.lastSeq);
		await tab.catchUp(id);
		const shown = await texts(tab, id);
		expect(shown.filter((t) => t === 'while the disk is full')).toHaveLength(1);
		expect(shown).not.toContain(WORDS.unreadable);
	});

	it('is not logged as unreadable when the store fails after the state was read', async () => {
		const { w, id } = await receiver();
		w.bob.send(id, 'the record write fails');
		let once = true;
		const tab = await openTab(
			w,
			tabStore(w.store, {
				onWrite: (name) => {
					if (name.startsWith('conv') && once) {
						once = false;
						throw new ChatStoreError('unavailable');
					}
				}
			})
		);
		await expect(tab.catchUp(id)).rejects.toBeInstanceOf(ChatStoreError);
		expect(await texts(tab, id)).not.toContain(WORDS.unreadable);
		// Read again once the store works: the message is there exactly once.
		await tab.catchUp(id);
		const shown = await texts(tab, id);
		expect(shown.filter((t) => t === 'the record write fails')).toHaveLength(1);
		expect(shown).not.toContain(WORDS.unreadable);
	});

	it('says what is wrong with the storage when the store fails', () => {
		expect(chatSentence(new ChatStoreError('quota'))).toBe(WORDS.storage);
	});
});

describe('a device whose record is ahead of its state', { timeout: 60_000 }, () => {
	// The record says the epoch after a commit; the state is still at the one before it.
	async function ahead(): Promise<{ w: World; id: string; tab: Chat; sent: () => number }> {
		const { w, id } = await receiver();
		const tab = await openTab(w);
		const rec = await tab.rec(id);
		await tab.update(id, (r) => (r.epoch = rec.epoch + 1));
		return { w, id, tab, sent: () => w.hub.conv(id).messages.length };
	}

	it('sends nothing, and asks to rejoin', async () => {
		const { id, tab, sent } = await ahead();
		const before = sent();
		await expect(tab.send(id, 'at the old epoch')).rejects.toBeInstanceOf(ChatError);
		expect(sent()).toBe(before);
		const rec = await tab.rec(id);
		expect(rec.warning).not.toBeNull();
		expect(rec.rejoin).not.toBe('none');
	});

	it('is told so by the next sync, before anything is sent', async () => {
		const { id, tab } = await ahead();
		await tab.sync();
		const rec = await tab.rec(id);
		expect(rec.warning).not.toBeNull();
		expect(rec.rejoin).not.toBe('none');
	});

	it('never sends at an epoch older than its record, whichever write of a commit it died at', async () => {
		const writes = await writesOfACommit();
		for (let k = 1; k <= writes; k++) {
			const { w, id } = await receiver();
			commit(w, id);
			const first = await openTab(w, dying(w, k).store);
			await expect(first.catchUp(id), `death at write ${k}`).rejects.toMatchObject({
				kind: 'closed'
			});
			const page = await openTab(w);
			const seen = (await page.rec(id)).epoch;
			const before = w.hub.conv(id).messages.length;
			await page.send(id, 'first thing after the reload').then(
				() => null,
				() => null
			);
			// What reached the server: nothing of this device at an epoch below its own record.
			const mine = w.hub
				.conv(id)
				.messages.slice(before)
				.filter((m) => m.sender_device_id === w.hub.myDevice);
			for (const m of mine)
				expect(
					m.epoch,
					`write ${k}: sent at ${m.epoch}, the record said ${seen}`
				).toBeGreaterThanOrEqual(seen);
			// The device is in step again, by catching up or by the rejoin its refusal asked for, and
			// then a send lands at the epoch the group is at.
			await page.sync();
			servePeer(w, id);
			await page.sync();
			const later = await page.send(id, 'once in step');
			expect(later.state, `write ${k}`).toBe('sent');
			const env = w.hub.conv(id).messages.find((m) => m.seq === (later as { seq: number }).seq)!;
			expect(env.epoch, `write ${k}`).toBe(w.hub.conv(id).epoch);
		}
	});
});
