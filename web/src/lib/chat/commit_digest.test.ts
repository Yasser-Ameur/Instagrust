// "Already applied" never rests on a field the server writes (DECISIONS Revision 69). A commit that comes again is recognised by its digest, kept in the list of commits this
// device applied, which is saved in the same write as the MLS state. The epoch in the envelope is
// the server's word: a genuine commit with a lower or missing epoch is processed, not skipped.
//
// These tests run on the fake sn-mls module (chat-fakes.ts).
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Envelope } from '#lib/api/types.ts';
import { chatWorld, closeWorlds, type World } from './chat-world.ts';
import type { Chat } from './conversations.ts';
import { MLS_STATE } from './keypackages.ts';
import { ChatError } from './warnings.ts';
import { openTab, stubLocks, tabStore } from './tab-fakes.ts';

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
const lie = (w: World, epoch: unknown) =>
	(w.hub.tamperEnvelope = (e: Envelope) =>
		e.content_type === 'commit' ? ({ ...e, epoch } as Envelope) : e);

describe('a genuine commit whose envelope epoch is not the true one', { timeout: 60_000 }, () => {
	for (const [name, epoch] of [
		['lowered', 0],
		['null', null],
		['missing', undefined]
	] as const) {
		it(`is processed when the epoch is ${name}: the device moves to the new epoch`, async () => {
			const { w, id } = await receiver();
			commit(w, id);
			w.bob.send(id, 'after the commit');
			lie(w, epoch);
			await w.chat.catchUp(id);
			const rec = await w.chat.rec(id);
			expect(rec.epoch).toBe(w.hub.conv(id).epoch);
			expect(rec.rejoin).toBe('none');
			expect(rec.warning).toBeNull();
			expect(await texts(w.chat, id)).toContain('after the commit');
		});
	}

	it('is recognised as applied by its digest when it comes again, whatever the envelope says', async () => {
		const { w, id } = await receiver();
		commit(w, id);
		await w.chat.catchUp(id);
		const done = await w.chat.rec(id);
		// The record is put back as a page that died after saving the state would have left it.
		await w.chat.update(id, (r) => {
			r.lastSeq = done.lastSeq - 1;
			r.epoch = done.epoch - 1;
		});
		lie(w, 9999);
		await w.chat.catchUp(id);
		const rec = await w.chat.rec(id);
		expect(rec.rejoin).toBe('none');
		expect(rec.warning).toBeNull();
		expect(rec.epoch).toBe(done.epoch);
		expect(rec.lastSeq).toBe(done.lastSeq);
	});

	it('is recognised after a death between the save of the state and the record, with a false epoch', async () => {
		const { w, id } = await receiver();
		commit(w, id);
		let saved = false;
		const dead = await openTab(
			w,
			tabStore(w.store, {
				onWrite: (name) => {
					if (saved && name.startsWith('conv:')) throw new ChatError('closed');
					if (name === MLS_STATE) saved = true;
				}
			})
		);
		await expect(dead.catchUp(id)).rejects.toMatchObject({ kind: 'closed' });
		expect(saved).toBe(true);
		lie(w, 9999);
		const page = await openTab(w);
		await page.catchUp(id);
		const rec = await page.rec(id);
		expect(rec.rejoin).toBe('none');
		expect(rec.warning).toBeNull();
		expect(rec.epoch).toBe(w.hub.conv(id).epoch);
	});

	it('is taken the same by two tabs that handle it at once', async () => {
		stubLocks();
		const { w, id } = await receiver();
		commit(w, id);
		w.bob.send(id, 'after the commit');
		lie(w, 0);
		const other = await openTab(w);
		await Promise.all([w.chat.catchUp(id), other.catchUp(id)]);
		for (const tab of [w.chat, other]) {
			const rec = await tab.rec(id);
			expect(rec.epoch).toBe(w.hub.conv(id).epoch);
			expect(rec.rejoin).toBe('none');
			expect(rec.warning).toBeNull();
		}
		expect((await texts(w.chat, id)).filter((t) => t === 'after the commit')).toHaveLength(1);
	});
});

describe('a state saved before the list of applied commits existed', { timeout: 60_000 }, () => {
	// The old value is the module's state alone; the new one holds more in front of or around it.
	const dec = new TextDecoder();
	const enc = new TextEncoder();
	const asOld = (bytes: Uint8Array): Uint8Array =>
		enc.encode(dec.decode(bytes).slice(dec.decode(bytes).indexOf('{"user"')));

	it('loads as an empty list and goes on, with no data lost', async () => {
		const { w, id } = await receiver();
		w.bob.send(id, 'before');
		await w.chat.catchUp(id);
		const held = (await w.store.get(MLS_STATE))!;
		await w.store.put(MLS_STATE, asOld(held));
		commit(w, id);
		w.bob.send(id, 'after the commit');
		const page = await openTab(w);
		await page.catchUp(id);
		const rec = await page.rec(id);
		expect(rec.epoch).toBe(w.hub.conv(id).epoch);
		expect(rec.warning).toBeNull();
		expect(await texts(page, id)).toEqual(expect.arrayContaining(['before', 'after the commit']));
	});
});
