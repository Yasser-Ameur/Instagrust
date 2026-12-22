// What the group screens stand on: adding people to a group, removing one, leaving it, and the
// admin passing to the member who joined first. Each runs the chat library against the fake hub,
// whose group routes follow DESIGN 4.4.3 and 4.10.6 (add, remove by the admin only, leave with
// pending removals and succession, the 64 member cap).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { BOB, CARA, chatWorld, closeWorlds } from './chat-world.ts';

const DAVE = '7310000000000004';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function group() {
	const w = await chatWorld();
	w.hub.addPeer(CARA, 'Cara');
	w.hub.addPeer(DAVE, 'Dave');
	const { id } = await w.chat.start([BOB, CARA], { [BOB]: 'Bob', [CARA]: 'Cara' });
	const conv = w.hub.conv(id);
	for (const u of [BOB, CARA]) conv.members.set(u, 'accepted');
	return { w, id, conv };
}

describe('adding to a group', { timeout: 60_000 }, () => {
	it('adds a fourth person who receives only what follows the add', async () => {
		const { w, id, conv } = await group();
		await w.chat.send(id, 'before');
		const beforeSeq = conv.next_seq - 1;
		await w.chat.addMembers(id, [DAVE]);
		expect(conv.members.has(DAVE)).toBe(true);
		const leaf = conv.devices.find((d) => d.user_id === DAVE)!;
		expect(leaf.added_at_seq).toBeGreaterThan(beforeSeq);
		const seen = conv.messages.filter((e) => e.seq >= leaf.added_at_seq);
		expect(seen.every((e) => e.seq > beforeSeq)).toBe(true);
		await expect(w.chat.send(id, 'after')).resolves.toMatchObject({ state: 'sent' });
	});

	it('is refused by the server above 64 members, and says so as a conflict', async () => {
		const { w, id, conv } = await group();
		for (let i = 0; i < 61; i++) conv.members.set(`72${String(i).padStart(14, '0')}`, 'accepted');
		const failure = await w.chat.addMembers(id, [DAVE]).catch((e: unknown) => e);
		expect(failure).toBeInstanceOf(ApiFailure);
		expect((failure as ApiFailure).status).toBe(409);
		expect(conv.members.has(DAVE)).toBe(false);
	});
});

describe('removing from a group', { timeout: 60_000 }, () => {
	it('lets the admin remove a member, whose leaf goes in the commit that follows', async () => {
		const { w, id, conv } = await group();
		const epoch = conv.epoch;
		await w.chat.removeMember(id, BOB);
		expect(conv.members.get(BOB)).toBe('removed');
		expect(conv.devices.some((d) => d.user_id === BOB)).toBe(false);
		expect(conv.removals).toEqual([]);
		expect(conv.epoch).toBe(epoch + 1);
		// The removed device is no leaf any more, so the server takes nothing it sends.
		const bob = w.hub.peers.get(BOB)!;
		const sent = w.hub.post(BOB, bob.deviceId, id, {
			device_id: bob.deviceId,
			client_msg_id: 'x',
			mls_message: ''
		});
		expect(sent.status).toBe(404);
		await expect(w.chat.send(id, 'after')).resolves.toMatchObject({ state: 'sent' });
	});

	it('refuses a member who is not the admin', async () => {
		const { w, id, conv } = await group();
		conv.admin = BOB;
		const failure = await w.chat.removeMember(id, CARA).catch((e: unknown) => e);
		expect((failure as ApiFailure).status).toBe(403);
		expect(conv.members.get(CARA)).toBe('accepted');
	});
});

describe('leaving a group', { timeout: 60_000 }, () => {
	it('closes the chat here, leaves this device to be removed, and passes the admin on', async () => {
		const { w, id, conv } = await group();
		const mine = w.hub.myDevice;
		await w.chat.leave(id);
		expect((await w.chat.rec(id)).closed).toBe('left');
		expect(conv.members.get(w.hub.me)).toBe('left');
		expect(conv.removals).toContain(mine);
		expect(conv.admin).toBe(BOB);
	});

	it('leaves the admin alone when a member who is not the admin leaves', async () => {
		const { w, id, conv } = await group();
		conv.admin = BOB;
		await w.chat.leave(id);
		expect(conv.admin).toBe(BOB);
	});
});

describe('what a thread remembers of the people in it', { timeout: 60_000 }, () => {
	it('keeps the last known name of each member, also once the server stops listing them', async () => {
		const { w, id, conv } = await group();
		await w.chat.thread(id);
		expect((await w.chat.rec(id)).known).toMatchObject({ [BOB]: 'Bob', [CARA]: 'Cara' });
		// Cara is hidden (her account is being deleted): the server leaves her out of the list.
		conv.members.delete(CARA);
		const t = await w.chat.thread(id);
		expect(t.view?.members.some((m) => m.user.id === CARA)).toBe(false);
		expect(t.rec.known?.[CARA]).toBe('Cara');
	});

	it('does not look up a name it holds, and never asks for a member the server hides', async () => {
		const { w, id, conv } = await group();
		await w.chat.thread(id);
		conv.members.delete(CARA);
		const asked: string[] = [];
		const fetched = globalThis.fetch;
		vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
			asked.push(String(input instanceof Request ? input.url : input));
			return fetched(input, init);
		});
		await w.chat.thread(id);
		expect(asked.filter((u) => u.includes(CARA) || u.includes('/users/'))).toEqual([]);
	});

	it('notes the time a member was first seen gone, once', async () => {
		const { w, id, conv } = await group();
		await w.chat.thread(id);
		expect((await w.chat.rec(id)).goneAt?.[CARA]).toBeUndefined();
		conv.members.set(CARA, 'left');
		await w.chat.thread(id);
		const first = (await w.chat.rec(id)).goneAt?.[CARA];
		expect(first).toBeGreaterThan(0);
		await w.chat.thread(id);
		expect((await w.chat.rec(id)).goneAt?.[CARA]).toBe(first);
		// Added again: the note goes, and a later departure is a new one.
		conv.members.set(CARA, 'accepted');
		await w.chat.thread(id);
		expect((await w.chat.rec(id)).goneAt?.[CARA]).toBeUndefined();
	});
});

describe('the list of conversations', { timeout: 60_000 }, () => {
	it('gives a group the names of its other members for its badge, and says it is not direct', async () => {
		const { w } = await group();
		const [item] = await w.chat.list();
		expect(item.isDirect).toBe(false);
		expect(item.others).toEqual(['Bob', 'Cara']);
	});

	it('marks a group unread when a member sent after what this device acknowledged', async () => {
		const { w, id, conv } = await group();
		conv.next_seq += 1;
		const [item] = await w.chat.list();
		expect(item.unread).toBe(true);
		conv.acked.set(w.hub.myDevice, conv.next_seq - 1);
		expect((await w.chat.list())[0].unread).toBe(false);
		expect(id).toBe(item.id);
	});
});
