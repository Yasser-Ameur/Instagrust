// Guards found missing by mutation testing: join takes the group id and epoch from the listed
// row (M01, M02), the server acknowledges only what the device saved (M11, M12), and an older
// Welcome never joins (M25). The input retries (M08, M29) and untrusted (M30) are in
// process_kinds.test.ts.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds, intercept, type Call } from './chat-world.ts';
import { clientState } from './chat-fakes.ts';
import { MLS_STATE } from './keypackages.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

type Ratchet = { state: { high: Record<string, number> } };
const ratchet = (c: unknown) => {
	const s = (c as Ratchet).state;
	s.high.ratchet = (s.high.ratchet ?? 0) + 1;
};

describe('mutant guards', { timeout: 60_000 }, () => {
	it('joins with the group id and epoch of the listed row, not those of the conversation view', async () => {
		const joins: Call[] = [];
		const w = await chatWorld({
			wrapModule: intercept((c) => {
				if (c.name === 'join') joins.push(c);
			})
		});
		const id = w.hub.peerStartsDirect(w.bob);
		const row = { ...w.hub.welcomes[0] };
		const conv = w.hub.conv(id);
		// The view now says something else; only the row is the server's word for the Welcome.
		conv.group_id = Buffer.from('a view that moved on').toString('base64');
		conv.epoch += 7;
		await w.chat.joinWelcomes();
		expect(joins).toHaveLength(1);
		expect(joins[0].args[1]).toBe(row.group_id);
		expect(joins[0].args[2]).toBe(String(row.epoch));
		expect(joins[0].args[1]).not.toBe(conv.group_id);
		expect(joins[0].args[2]).not.toBe(String(conv.epoch));
	});

	it('never joins an older Welcome of a conversation: the newest joins, the older is spent', async () => {
		const joins: Call[] = [];
		const w = await chatWorld({
			wrapModule: intercept((c) => {
				if (c.name === 'join') joins.push(c);
			})
		});
		const id = w.hub.peerStartsDirect(w.bob);
		const newest = w.hub.welcomes[0];
		const older = {
			...newest,
			id: '9001',
			commit_seq: newest.commit_seq - 1,
			welcome: Buffer.from('an older welcome').toString('base64')
		};
		w.hub.welcomes.unshift(older);
		await w.chat.joinWelcomes();
		expect(joins).toHaveLength(1);
		expect(joins[0].args[0]).toBe(newest.welcome);
		expect((await w.chat.rec(id)).groupId).toBe(newest.group_id);
		expect(w.hub.welcomes.some((x) => x.id === '9001')).toBe(false);
	});

	async function ackWatch() {
		const w = await chatWorld({ wrapModule: intercept(() => {}, ratchet) });
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		const seen: { saved: number; lastSeq: number; seq: number }[] = [];
		const inner = globalThis.fetch;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			if (init?.method === 'POST' && /\/ack$/.test(input)) {
				const bytes = await w.store.get(MLS_STATE);
				seen.push({
					saved: clientState(bytes!).high?.ratchet ?? 0,
					lastSeq: (await w.chat.rec(id)).lastSeq,
					seq: JSON.parse(init.body as string).seq
				});
			}
			return inner(input, init);
		});
		return { w, id, seen };
	}

	it('acknowledges a message only after the state its processing changed is saved', async () => {
		const { w, id, seen } = await ackWatch();
		w.bob.send(id, 'one');
		w.bob.send(id, 'two');
		await w.chat.catchUp(id);
		expect(seen).toHaveLength(1);
		expect(seen[0].saved).toBeGreaterThanOrEqual(2);
		expect(seen[0].lastSeq).toBeGreaterThanOrEqual(seen[0].seq);
	});

	it('saves the state after processing a pushed application message, and acknowledges after', async () => {
		const { w, id, seen } = await ackWatch();
		w.bob.send(id, 'pushed');
		const conv = w.hub.conv(id);
		await w.chat.push(conv.messages.at(-1)!);
		expect(seen).toHaveLength(1);
		expect(seen[0].saved).toBeGreaterThanOrEqual(1);
		expect(seen[0].lastSeq).toBeGreaterThanOrEqual(seen[0].seq);
		const bytes = await w.store.get(MLS_STATE);
		expect(clientState(bytes!).high?.ratchet).toBeGreaterThanOrEqual(1);
	});
});
