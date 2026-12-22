// An own commit is sent, and merged on the 201. When another member's commit won the epoch (a 409
// epoch_conflict), the pending commit is cleared, the device processes the winner and builds again
// (DECISIONS Revision 54, duty 3). A merge that answers State means the commit lost as well.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, chatWorld, closeWorlds } from './chat-world.ts';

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

const commitPosts = (w: Awaited<ReturnType<typeof chatWorld>>, id: string) =>
	w.hub.requests.filter(
		(r) =>
			r.method === 'POST' &&
			r.path === `/conversations/${id}/messages` &&
			(r.body as { declared: unknown }).declared !== null
	);

describe('own commit', { timeout: 40_000 }, () => {
	it('merges on the 201 and records the new epoch', async () => {
		const { w, id } = await member();
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		await w.chat.pendingAdds();
		expect((await w.chat.rec(id)).epoch).toBe(2);
		expect((await w.chat.rec(id)).pendingCommit).toBeNull();
		const members = await w.chat.peek(
			(c) => JSON.parse(c.members(w.hub.conv(id).group_id)) as unknown[]
		);
		expect(members).toHaveLength(3);
	});

	it('on a lost race clears, takes the winner, builds again and lands', async () => {
		const { w, id } = await member();
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		// Bob commits first, at the epoch Alice built for.
		w.bob.catchUp(id);
		w.hub.beforeCommit = () => {
			const won = w.bob.commit(id, (c, g) => c.self_update(g));
			expect(won.status).toBe(201);
		};
		await w.chat.pendingAdds();
		const posts = commitPosts(w, id);
		// Bob's, then Alice's refused, then Alice's again.
		expect(w.hub.conv(id).epoch).toBe(3);
		expect(w.hub.conv(id).devices.map((d) => d.device_id)).toContain('9200000000000001');
		expect(
			posts.filter((p) => (p.body as { device_id: string }).device_id === w.hub.myDevice)
		).toHaveLength(2);
		const rec = await w.chat.rec(id);
		expect(rec.pendingCommit).toBeNull();
		expect(rec.warning).toBeNull();
		expect(rec.epoch).toBe(3);
	});

	it('a commit whose answer was lost is sent again with the same bytes, and merges when it had landed', async () => {
		const { w, id } = await member();
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		w.hub.faults.push({ match: /POST \/conversations\/\d+\/messages/, times: 1, mode: 'drop' });
		await w.chat.pendingAdds();
		const mine = commitPosts(w, id).map(
			(p) => p.body as { client_msg_id: string; mls_message: string }
		);
		expect(mine).toHaveLength(2);
		expect(mine[1].client_msg_id).toBe(mine[0].client_msg_id);
		expect(mine[1].mls_message).toBe(mine[0].mls_message);
		expect(
			w.hub
				.conv(id)
				.messages.filter(
					(m) => m.content_type === 'commit' && m.sender_device_id === w.hub.myDevice
				)
		).toHaveLength(1);
		expect((await w.chat.rec(id)).epoch).toBe(2);
	});

	it('a commit refused for good is dropped and does not stay pending', async () => {
		const { w, id } = await member();
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		// The claim is stolen: the server answers 403 to the commit.
		w.hub.beforeCommit = () => {
			const add = w.hub.adds.find((a) => a.device_id === '9200000000000001')!;
			add.claimed_by = w.bob.deviceId;
		};
		await w.chat.pendingAdds();
		const rec = await w.chat.rec(id);
		expect(rec.pendingCommit).toBeNull();
		expect(w.hub.conv(id).devices.map((d) => d.device_id)).not.toContain('9200000000000001');
		void BOB;
	});
});
