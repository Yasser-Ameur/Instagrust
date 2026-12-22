// What the device does with each result of `process` (DECISIONS Revision 54, the duties of the
// web track): own, evicted, not accepted, untrusted and state on a commit, input retried at most
// three times, and a refused rejoin retried once the removals have landed.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, chatWorld, closeWorlds } from './chat-world.ts';
import { hex } from './chat-hub-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function member() {
	const w = await chatWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	return { w, id };
}

const rejoins = (w: Awaited<ReturnType<typeof chatWorld>>) => w.hub.count('POST', /\/rejoin$/);

describe('results of process', { timeout: 60_000 }, () => {
	it('own: the echo of its own commit merges a commit that is still pending, and changes nothing else', async () => {
		const { w, id } = await member();
		// A commit whose answer was lost stays pending; its echo then arrives with the next fetch.
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		w.hub.faults.push({ match: /POST \/conversations\/\d+\/messages/, times: 3, mode: 'drop' });
		await w.chat.pendingAdds();
		expect((await w.chat.rec(id)).pendingCommit).not.toBeNull();
		expect(w.hub.conv(id).devices.map((d) => d.device_id)).toContain('9200000000000001');
		await w.chat.catchUp(id);
		const rec = await w.chat.rec(id);
		expect(rec.pendingCommit).toBeNull();
		expect(rec.warning).toBeNull();
		expect(rec.epoch).toBe(2);
	});

	it('evicted: the group is gone, the closed state shows, and the device does not rejoin by itself', async () => {
		const { w, id } = await member();
		w.bob.catchUp(id);
		const answer = w.bob.commit(id, (c, g) =>
			c.remove_devices(g, JSON.stringify([{ user_id: w.hub.me, device_id: w.hub.myDevice }]))
		);
		expect(answer.status).toBe(201);
		await w.chat.catchUp(id);
		const rec = await w.chat.rec(id);
		expect(rec.closed).toBe('evicted');
		expect(rec.groupId).toBeNull();
		expect(rejoins(w)).toBe(0);
		await expect(w.chat.send(id, 'hello')).rejects.toMatchObject({ kind: 'closed_conv' });
	});

	it('not accepted: a proposal is skipped and never retried', async () => {
		const { w, id } = await member();
		const conv = w.hub.conv(id);
		const prop = Buffer.from(
			JSON.stringify({ k: 'prop', g: conv.group_id, e: conv.epoch, from: w.bob.dev, n: 'x' })
		).toString('base64');
		w.hub.post(BOB, w.bob.deviceId, id, {
			device_id: w.bob.deviceId,
			client_msg_id: hex(),
			mls_message: prop,
			declared: null,
			welcome: null
		});
		w.bob.send(id, 'after the proposal');
		w.hub.requests.length = 0;
		await w.chat.catchUp(id);
		const rec = await w.chat.rec(id);
		expect(rec.warning).toBeNull();
		expect(rec.lastSeq).toBe(conv.next_seq - 1);
		expect((await w.chat.readLog(id, 5)).entries.map((e) => e.text)).toContain(
			'after the proposal'
		);
		expect(rejoins(w)).toBe(0);
		// An application envelope that turns out to be a proposal is skipped the same way.
		const odd = Buffer.from(
			JSON.stringify({ k: 'prop', g: conv.group_id, e: conv.epoch, from: w.bob.dev, n: 'y' })
		).toString('base64');
		conv.messages.push({
			conversation_id: id,
			seq: conv.next_seq,
			sender_device_id: w.bob.deviceId,
			content_type: 'application',
			epoch: conv.epoch,
			mls_message: odd,
			declared: null,
			created_at: new Date().toISOString()
		});
		conv.next_seq += 1;
		await w.chat.catchUp(id);
		expect((await w.chat.rec(id)).lastSeq).toBe(conv.next_seq - 1);
		expect((await w.chat.rec(id)).warning).toBeNull();
	});

	it('untrusted on a commit: warns, stops sending, asks to rejoin, and takes nothing more until then', async () => {
		const { w, id } = await member();
		w.bob.catchUp(id);
		// A commit whose declared removes differ from what it removes.
		const out = JSON.parse(w.bob.client.self_update(w.hub.conv(id).group_id)) as { commit: string };
		w.hub.post(BOB, w.bob.deviceId, id, {
			device_id: w.bob.deviceId,
			client_msg_id: hex(),
			mls_message: out.commit,
			declared: { adds: [], removes: ['9999'] },
			welcome: null
		});
		w.bob.client.clear_pending_commit(w.hub.conv(id).group_id);
		await w.chat.catchUp(id);
		const rec = await w.chat.rec(id);
		expect(rec.warning).toMatchObject({ kind: 'refused', acked: false });
		expect(rec.rejoin).toBe('requested');
		expect(rejoins(w)).toBe(1);
		await expect(w.chat.send(id, 'x')).rejects.toMatchObject({ kind: 'rejoining' });
		// The rejoin is done, but the warning still waits for the user.
		await w.chat.update(id, (r) => (r.rejoin = 'none'));
		await expect(w.chat.send(id, 'x')).rejects.toMatchObject({ kind: 'warning' });
		await w.chat.acknowledgeWarning(id);
		// Past the checks of the app, the stale device is the server's to refuse.
		await expect(w.chat.send(id, 'x')).resolves.toMatchObject({ state: 'failed' });
	});

	it('state on a commit is treated the same way', async () => {
		const { w, id } = await member();
		// A commit built for another epoch than the device holds.
		const conv = w.hub.conv(id);
		w.bob.catchUp(id);
		const out = JSON.parse(w.bob.client.self_update(conv.group_id)) as { commit: string };
		const wire = JSON.parse(Buffer.from(out.commit, 'base64').toString());
		wire.e = conv.epoch + 5;
		conv.messages.push({
			conversation_id: id,
			seq: conv.next_seq,
			sender_device_id: w.bob.deviceId,
			content_type: 'commit',
			epoch: conv.epoch,
			mls_message: Buffer.from(JSON.stringify(wire)).toString('base64'),
			declared: { adds: [], removes: [] },
			created_at: new Date().toISOString()
		});
		conv.next_seq += 1;
		await w.chat.catchUp(id);
		expect((await w.chat.rec(id)).warning?.kind).toBe('refused');
		expect(rejoins(w)).toBe(1);
	});

	it('input: fetches the message again and succeeds when the second copy is whole', async () => {
		const { w, id } = await member();
		w.bob.send(id, 'whole');
		w.hub.mangleOnce = true;
		await w.chat.catchUp(id);
		expect((await w.chat.readLog(id, 5)).entries.map((e) => e.text)).toContain('whole');
		expect((await w.chat.rec(id)).warning).toBeNull();
	});

	it('input: gives up after three retries and treats the commit as state', async () => {
		const { w, id } = await member();
		w.bob.catchUp(id);
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		const add = w.hub.adds.find((a) => a.device_id === '9200000000000001')!;
		add.claimed_by = w.bob.deviceId;
		add.until = Date.now() + 60_000;
		w.bob.commit(id, (c, g) =>
			c.add_devices(
				g,
				JSON.stringify([{ user_id: BOB, device_id: '9200000000000001', key_package: 'kp' }]),
				JSON.stringify(w.hub.allDirectories()),
				JSON.stringify(w.hub.allPins()),
				BigInt(Date.now())
			)
		);
		// The directory never lists the added device, so process answers input every time.
		w.bob.devices = [w.bob.deviceId];
		w.hub.requests.length = 0;
		await w.chat.catchUp(id);
		const processed = w.hub.requests.filter((r) => r.path === `/users/${BOB}/devices`).length;
		expect(processed).toBe(4);
		expect((await w.chat.rec(id)).warning?.kind).toBe('refused');
		expect(rejoins(w)).toBe(1);
	});

	it('a refused rejoin waits for the pending removals, then asks again', async () => {
		const { w, id } = await member();
		w.hub.conv(id).removals.push('9200000000000009');
		await w.chat.refuse(id, 'refused');
		let rec = await w.chat.rec(id);
		expect(rec.rejoin).toBe('refused');
		expect(rejoins(w)).toBe(0);
		w.hub.conv(id).removals = [];
		await w.chat.sync();
		rec = await w.chat.rec(id);
		expect(rec.rejoin).toBe('requested');
		expect(rejoins(w)).toBe(1);
	});

	it('a gap in the messages asks to rejoin', async () => {
		const { w, id } = await member();
		w.hub.gap = { from: 2, to: 5 };
		await w.chat.catchUp(id);
		expect((await w.chat.rec(id)).warning?.kind).toBe('gap');
		expect(rejoins(w)).toBe(1);
	});
});
