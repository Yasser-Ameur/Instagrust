// A Welcome for a group this device already holds (DECISIONS Revision 69).
// Every tab starts joining on the socket's welcome frame, so a second tab, or the same page after a
// death between the save of the state and the write of the record, meets a Welcome the module
// would refuse as Untrusted (it never joins a group at an epoch it holds). That is "already
// joined": the record is written from the state, the row is spent and the device catches up. It
// is never a refusal, and it never asks to rejoin, which would lose the messages in between.
//
// These tests run on the fake sn-mls module (chat-fakes.ts), which answers Untrusted on a second
// join of one epoch as the real one does (crates/sn-mls/src/client.rs, `join`).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds, intercept, type World } from './chat-world.ts';
import { MLS_STATE } from './keypackages.ts';
import { ChatError } from './warnings.ts';
import { openTab, stubLocks, tabStore } from './tab-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const texts = async (w: World, tab: { readLog: World['chat']['readLog'] }, id: string) =>
	(await tab.readLog(id, 50)).entries.map((e) => e.text);

describe('two tabs receiving one Welcome', { timeout: 120_000 }, () => {
	it('join once, refuse nothing and ask to rejoin nowhere', async () => {
		stubLocks();
		const joins: string[] = [];
		const count = intercept((call) => {
			if (call.name === 'join') joins.push('join');
		});
		const w = await chatWorld({ wrapModule: count });
		const id = w.hub.peerStartsDirect(w.bob);
		w.bob.send(id, 'sent before either tab joined');
		const other = await openTab({ ...w, module: count(w.module) } as World);
		await Promise.all([w.chat.joinWelcomes(), other.joinWelcomes()]);
		// Both tabs asked the module only if the second did not see the group already held.
		expect(joins).toHaveLength(1);
		const rec = await w.chat.rec(id);
		expect(rec.refusedRows).toEqual([]);
		expect(rec.warning).toBeNull();
		expect(rec.rejoin).toBe('none');
		expect(rec.groupId).not.toBeNull();
		expect(w.hub.requests.filter((r) => r.path.endsWith('/rejoin'))).toEqual([]);
		await w.chat.catchUp(id);
		expect(await texts(w, w.chat, id)).toContain('sent before either tab joined');
		expect(w.hub.welcomes).toEqual([]);
	});
});

describe('a page that died between the save of the join and the write of the record', () => {
	it('finds the group held, writes the record from the state and reads what came meanwhile', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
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
		await expect(dead.joinWelcomes()).rejects.toMatchObject({ kind: 'closed' });
		expect(saved).toBe(true);
		expect((await w.chat.rec(id)).groupId).toBeNull();
		// The peer writes before this device is back.
		w.bob.send(id, 'while the page was gone');
		const page = await openTab(w);
		await page.joinWelcomes();
		const rec = await page.rec(id);
		expect(rec.refusedRows).toEqual([]);
		expect(rec.warning).toBeNull();
		expect(rec.rejoin).toBe('none');
		expect(rec.groupId).not.toBeNull();
		expect(rec.epoch).toBe(w.hub.conv(id).epoch);
		expect(await texts(w, page, id)).toContain('while the page was gone');
		expect(w.hub.requests.filter((r) => r.path.endsWith('/rejoin'))).toEqual([]);
		expect(w.hub.welcomes).toEqual([]);
	});
});
