// A group whose rejoins go unanswered is restarted by its admin (the server's group reopen), a new
// group id in the view makes a device forget the old group and wait for the new Welcome, an old
// application message is skipped silently, and a requested conversation sends nothing.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, CARA, chatWorld, closeWorlds } from './chat-world.ts';
import { hex } from './chat-hub-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function group() {
	const w = await chatWorld();
	w.hub.addPeer(CARA, 'Cara');
	const { id } = await w.chat.start([BOB, CARA], { [BOB]: 'Bob', [CARA]: 'Cara' });
	return { w, id };
}
const rejoins = (w: Awaited<ReturnType<typeof chatWorld>>) => w.hub.count('POST', /\/rejoin$/);

describe('group recovery', { timeout: 60_000 }, () => {
	it('calls the group stuck after three unanswered rejoins, for the admin to restart', async () => {
		const { w, id } = await group();
		await w.chat.refuse(id, 'refused');
		expect((await w.chat.rec(id)).stuck).toBe(false);
		w.clock.t += 5_000;
		await w.chat.sync();
		expect((await w.chat.rec(id)).stuck).toBe(false);
		w.clock.t += 30_000;
		await w.chat.sync();
		const rec = await w.chat.rec(id);
		expect(rec.asks).toBe(3);
		expect(rec.stuck).toBe(true);
		expect(rejoins(w)).toBe(3);
		expect((await w.chat.thread(id)).canRestart).toBe(true);
	});

	it('a member who is not the admin is only told that the admin must restart it', async () => {
		const { w, id } = await group();
		w.hub.conv(id).admin = BOB;
		expect((await w.chat.thread(id)).canRestart).toBe(false);
		const group0 = w.hub.conv(id).group_id;
		await expect(w.chat.restartGroup(id)).rejects.toMatchObject({ kind: 'denied' });
		expect(w.hub.conv(id).group_id).toBe(group0);
		expect(w.hub.count('POST', /\/reopen$/)).toBe(0);
	});

	it('restarts: same id, new group at epoch 0, the pre-claimed adds performed, Welcomes for every device', async () => {
		const { w, id } = await group();
		const old = w.hub.conv(id).group_id;
		for (let i = 0; i < 3; i++) {
			w.clock.t += 60_000;
			await w.chat.refuse(id, 'refused');
		}
		expect((await w.chat.rec(id)).stuck).toBe(true);
		w.hub.welcomes.length = 0;
		await w.chat.restartGroup(id);
		const conv = w.hub.conv(id);
		expect(conv.group_id).not.toBe(old);
		expect(w.hub.convs.size).toBe(1);
		expect(conv.epoch).toBeGreaterThan(0);
		expect(w.hub.welcomes.map((x) => x.device_id).sort()).toEqual(
			[w.bob.deviceId, w.hub.peers.get(CARA)!.deviceId].sort()
		);
		const rec = await w.chat.rec(id);
		expect(rec).toMatchObject({
			stuck: false,
			asks: 0,
			rejoin: 'none',
			warning: null,
			closed: null
		});
		expect(rec.groupId).toBe(conv.group_id);
		await expect(w.chat.send(id, 'back')).resolves.toMatchObject({ state: 'sent' });
	});

	it('forgets the old group when the view shows a new group id, waits for its Welcome, never rejoins', async () => {
		const { w, id } = await group();
		w.hub.conv(id).group_id = Buffer.from('another group').toString('base64');
		w.hub.conv(id).admin = BOB;
		await w.chat.sync();
		const rec = await w.chat.rec(id);
		expect(rec.groupId).toBeNull();
		expect(rec.rejoin).toBe('none');
		expect(rejoins(w)).toBe(0);
		await expect(w.chat.send(id, 'x')).rejects.toMatchObject({ kind: 'rejoining' });
	});
});

describe('old messages and requests', { timeout: 60_000 }, () => {
	it('skips an application message from before this device joined, silently, and acknowledges it', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		const conv = w.hub.conv(id);
		const joined = (await w.chat.rec(id)).joinEpoch;
		expect(joined).toBeGreaterThan(0);
		const old = Buffer.from(
			JSON.stringify({ k: 'app', g: conv.group_id, e: joined - 1, from: w.bob.dev, n: hex() })
		).toString('base64');
		conv.messages.push({
			conversation_id: id,
			seq: conv.next_seq,
			sender_device_id: w.bob.deviceId,
			content_type: 'application',
			epoch: joined - 1,
			mls_message: old,
			declared: null,
			created_at: new Date().toISOString()
		});
		conv.next_seq += 1;
		await w.chat.catchUp(id);
		const rec = await w.chat.rec(id);
		expect(rec.lastSeq).toBe(conv.next_seq - 1);
		expect(rec.warning).toBeNull();
		expect(rec.rejoin).toBe('none');
		expect(rejoins(w)).toBe(0);
		expect((await w.chat.readLog(id, 10)).entries).toEqual([]);
		expect(rec.acked).toBe(conv.next_seq - 1);
	});

	it('a requested conversation sends nothing: no message, no commit, no removal', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		const posts = () => w.hub.count('POST', /\/messages$/);
		const before = posts();
		await expect(w.chat.send(id, 'hello')).rejects.toMatchObject({ kind: 'not_accepted' });
		await expect(w.chat.removals(id, ['9200000000000001'])).resolves.toBe(false);
		expect(posts()).toBe(before);
		expect((await w.chat.thread(id)).view?.my_state).toBe('requested');
	});
});
