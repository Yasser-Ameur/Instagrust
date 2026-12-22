// A removal that is still pending refuses application messages (409 removal_pending). The sender
// commits the removal and sends again: under the same client_msg_id, but encrypted anew in the
// new epoch, so the removed device cannot read it (DESIGN 4.10.4 step 4, 4.10.6).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds } from './chat-world.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function withSecondDevice() {
	const w = await chatWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	// Bob links a second device; Alice's device commits the add.
	w.hub.certifyPeerDevice(w.bob, '9200000000000001');
	await w.chat.pendingAdds();
	expect(w.hub.conv(id).devices.map((d) => d.device_id)).toContain('9200000000000001');
	return { w, id };
}

describe('removal then resend', { timeout: 40_000 }, () => {
	it('commits the removal, then sends the same message again in the new epoch', async () => {
		const { w, id } = await withSecondDevice();
		w.hub.revokeDevice('9200000000000001');
		const before = w.hub.conv(id).epoch;
		const out = await w.chat.send(id, 'after the revocation');
		expect(out.state).toBe('sent');
		const conv = w.hub.conv(id);
		expect(conv.devices.map((d) => d.device_id)).not.toContain('9200000000000001');
		expect(conv.removals).toEqual([]);
		expect(conv.epoch).toBe(before + 1);
		const posts = w.hub.requests.filter(
			(r) => r.method === 'POST' && r.path === `/conversations/${id}/messages`
		);
		const apps = posts.slice(-3);
		const [first, commit, second] = apps.map((r) => r.body as Record<string, unknown>);
		expect(commit.declared).toEqual({ adds: [], removes: ['9200000000000001'] });
		expect(second.client_msg_id).toBe(first.client_msg_id);
		expect(second.mls_message).not.toBe(first.mls_message);
		const sent = conv.messages.filter(
			(m) => m.content_type === 'application' && m.sender_device_id === w.hub.myDevice
		);
		expect(sent).toHaveLength(1);
		expect(sent[0].epoch).toBe(before + 1);
		expect((await w.chat.readLog(id, 5)).entries.map((e) => e.text)).toEqual([
			'after the revocation'
		]);
	});

	it('commits a removal the socket announced, without waiting for a send', async () => {
		const { w, id } = await withSecondDevice();
		w.hub.revokeDevice('9200000000000001');
		await w.chat.removals(id, ['9200000000000001']);
		expect(w.hub.conv(id).removals).toEqual([]);
	});

	it('leaves a removal alone when another member device committed it first', async () => {
		const { w, id } = await withSecondDevice();
		w.hub.revokeDevice('9200000000000001');
		w.bob.catchUp(id);
		w.bob.commit(id, (c, g) =>
			c.remove_devices(g, JSON.stringify([{ user_id: w.bob.user, device_id: '9200000000000001' }]))
		);
		await expect(w.chat.removals(id, ['9200000000000001'])).resolves.toBe(false);
		expect(w.hub.conv(id).removals).toEqual([]);
	});
});
