// The order of what a receiving page writes for a message (DECISIONS Revision 69, W3). The module
// deletes a message's key as it reads it, so the state that no longer holds it must be saved last:
// the log entry and the place are written first, and the window in which a used key still sits in
// the saved state is as short as the module's interface lets it be, one log write and one write of
// the conversation's record. A page that dies at any write must leave the next page able to read
// the message once, never to show it as unreadable. A received commit is the other way round
// (commit_recovery.test.ts).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Chat } from './conversations.ts';
import { ALICE, chatWorld, closeWorlds, type World } from './chat-world.ts';
import { MLS_STATE } from './keypackages.ts';
import type { ChatModule } from './mls.ts';
import { ChatError } from './warnings.ts';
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

const nextPage = (w: World): Promise<Chat> =>
	Chat.open({
		userId: ALICE,
		store: w.store,
		module: w.module,
		now: () => w.clock.t,
		sleep: async () => {},
		retryMs: []
	});

const texts = async (chat: Chat, id: string) =>
	(await chat.readLog(id, 50)).entries.map((e) => e.text);

// Every write of the store, in order; `dieAt` makes the nth one (from 1) fail before it lands, as
// a page that is gone does. `onState` runs just before the MLS state is written.
function watch(w: World, dieAt = Infinity, onState?: () => Promise<void>) {
	const names: string[] = [];
	const put = w.store.put.bind(w.store);
	const putIf = w.store.putIf.bind(w.store);
	const gate = async (name: string) => {
		names.push(name);
		if (names.length === dieAt) throw new ChatError('closed');
		if (name === MLS_STATE) await onState?.();
	};
	w.store.put = async (name, bytes) => {
		await gate(name);
		return put(name, bytes);
	};
	w.store.putIf = async (name, bytes, version) => {
		await gate(name);
		return putIf(name, bytes, version);
	};
	return names;
}

const kind = (name: string) => name.replace(/:.*/, '');

describe('a message', { timeout: 60_000 }, () => {
	it('is written with its place, in two writes, before the state that no longer holds its key', async () => {
		const { w, id } = await receiver();
		w.bob.send(id, 'order of writes');
		const seq = w.hub.conv(id).messages.at(-1)!.seq;
		let seen: { lastSeq: number; shown: string[] } | null = null;
		const names = watch(w, Infinity, async () => {
			seen = { lastSeq: (await w.chat.rec(id)).lastSeq, shown: await texts(w.chat, id) };
		});
		await w.chat.catchUp(id);
		expect(seen).toEqual({ lastSeq: seq, shown: ['order of writes'] });
		const first = names.findIndex((n) => n === MLS_STATE);
		expect(names.slice(0, first).map(kind)).toEqual(['log', 'conv']);
	});

	it('is read exactly once whichever write the page dies at', { timeout: 120_000 }, async () => {
		const probe = await receiver();
		probe.w.bob.send(probe.id, 'x');
		const count = watch(probe.w);
		await probe.w.chat.catchUp(probe.id);
		const writes = count.length;
		await closeWorlds();
		expect(writes).toBeGreaterThanOrEqual(3);
		for (let k = 1; k <= writes; k++) {
			const { w, id } = await receiver();
			w.bob.send(id, 'sent while the page was going away');
			watch(w, k);
			await expect(w.chat.catchUp(id), `death at write ${k}`).rejects.toMatchObject({
				kind: 'closed'
			});
			const page = await nextPage(w);
			try {
				await page.catchUp(id);
				const shown = await texts(page, id);
				expect(
					shown.filter((t) => t === 'sent while the page was going away'),
					`write ${k}`
				).toHaveLength(1);
				expect(shown).not.toContain(WORDS.unreadable);
			} finally {
				await page.close();
			}
			await closeWorlds();
		}
	});
});

describe('the state of a received message', { timeout: 60_000 }, () => {
	it('is serialised before the log entry is written, so only the save is left after the settle step', async () => {
		const trace: string[] = [];
		const w = await chatWorld({
			wrapModule: (base) => async () => {
				const mod = await base();
				const wrap = (c: ReturnType<ChatModule['MlsClient']['load']>) =>
					new Proxy(c, {
						get(target, prop, receiver) {
							const v = Reflect.get(target, prop, receiver);
							if (prop === 'save')
								return () => {
									trace.push('serialise');
									return (v as () => Uint8Array).call(target);
								};
							return typeof v === 'function' ? v.bind(target) : v;
						}
					});
				return {
					...mod,
					MlsClient: {
						create: (k, u, d) => wrap(mod.MlsClient.create(k, u, d)),
						load: (s) => wrap(mod.MlsClient.load(s))
					}
				};
			}
		});
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		w.bob.send(id, 'serialised first');
		trace.length = 0;
		const put = w.store.put.bind(w.store);
		const putIf = w.store.putIf.bind(w.store);
		w.store.put = async (name, bytes) => (trace.push(kind(name)), put(name, bytes));
		w.store.putIf = async (name, bytes, v) => (trace.push(kind(name)), putIf(name, bytes, v));
		await w.chat.catchUp(id);
		expect(trace.indexOf('serialise')).toBeGreaterThanOrEqual(0);
		expect(trace.indexOf('serialise')).toBeLessThan(trace.indexOf('log'));
		expect(trace.indexOf('log')).toBeLessThan(trace.indexOf(kind(MLS_STATE)));
	});
});
