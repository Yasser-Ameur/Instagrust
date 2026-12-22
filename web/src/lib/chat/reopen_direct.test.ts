// A direct conversation keeps its id for ever (ADR-51): after one side left, starting it again, or
// pressing "start again" in its closed screen, reopens the same id with a new MLS group at epoch 0
// and a sequence that goes on; it never makes a second conversation (DESIGN 4.10.6).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, chatWorld, closeWorlds } from './chat-world.ts';
import { ChatError } from './warnings.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function started() {
	const w = await chatWorld();
	const { id } = await w.chat.start([BOB], { [BOB]: 'Bob' });
	return { w, id };
}

describe('reopen a direct conversation', { timeout: 40_000 }, () => {
	it('starts a conversation: one group, one commit adding the other user, a Welcome for Bob', async () => {
		const { w, id } = await started();
		const conv = w.hub.conv(id);
		expect(conv.epoch).toBe(1);
		expect(w.hub.welcomes.map((x) => x.device_id)).toEqual([w.bob.deviceId]);
		expect((await w.chat.rec(id)).groupId).toBe(conv.group_id);
	});

	it('reopens from the 409 of a create after a leave, with the same id and a new group', async () => {
		const { w, id } = await started();
		const firstGroup = w.hub.conv(id).group_id;
		const firstSeq = w.hub.conv(id).next_seq;
		await w.chat.leave(id);
		expect((await w.chat.rec(id)).closed).toBe('left');
		const again = await w.chat.start([BOB], { [BOB]: 'Bob' });
		expect(again).toEqual({ id, reopened: true });
		expect(w.hub.convs.size).toBe(1);
		const conv = w.hub.conv(id);
		expect(conv.group_id).not.toBe(firstGroup);
		expect(conv.epoch).toBe(1);
		expect(conv.next_seq).toBeGreaterThan(firstSeq);
		const rec = await w.chat.rec(id);
		expect(rec.closed).toBeNull();
		expect(rec.groupId).toBe(conv.group_id);
		expect(w.hub.requests.some((r) => r.path === `/conversations/${id}/reopen`)).toBe(true);
	});

	it('reopens from the closed screen of a conversation the user left', async () => {
		const { w, id } = await started();
		await w.chat.leave(id);
		await expect(w.chat.reopen(id)).resolves.toEqual({ id, reopened: true });
		expect(w.hub.convs.size).toBe(1);
		expect((await w.chat.rec(id)).closed).toBeNull();
	});

	it('opens a conversation that is already open, and spends no group on it', async () => {
		const { w, id } = await started();
		const groups = w.hub.convs.size;
		await expect(w.chat.start([BOB], { [BOB]: 'Bob' })).resolves.toEqual({ id, reopened: false });
		expect(w.hub.convs.size).toBe(groups);
		expect(w.hub.requests.some((r) => r.path.endsWith('/reopen'))).toBe(false);
	});

	it('is refused when the other side declined', async () => {
		const { w, id } = await started();
		await w.chat.leave(id);
		w.hub.conv(id).members.set(BOB, 'declined');
		await expect(w.chat.start([BOB], { [BOB]: 'Bob' })).rejects.toMatchObject({ kind: 'denied' });
		await expect(w.chat.reopen(id)).rejects.toBeInstanceOf(ChatError);
	});

	it('messages flow in the reopened group', async () => {
		const { w, id } = await started();
		await w.chat.leave(id);
		await w.chat.start([BOB], { [BOB]: 'Bob' });
		const out = await w.chat.send(id, 'back again');
		expect(out.state).toBe('sent');
	});
});
