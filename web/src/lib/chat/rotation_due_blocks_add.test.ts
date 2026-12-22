// While a user's directory shows rotation_due, no member adds any device of that user (DESIGN
// 4.10.2): not a new conversation, not a member, not a pending add. Nothing is claimed for them,
// so no key package is spent; the add goes ahead once the rotation has landed.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, CARA, chatWorld, closeWorlds } from './chat-world.ts';
import { chatSentence } from './warnings.ts';
import { WORDS } from './words.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const claimed = (w: Awaited<ReturnType<typeof chatWorld>>) =>
	w.hub.count('POST', /key-packages\/claim/);

describe('rotation due blocks the add', { timeout: 40_000 }, () => {
	it('does not start a conversation with a user whose key is being rotated, and claims nothing', async () => {
		const w = await chatWorld();
		w.bob.rotationDue = true;
		await expect(w.chat.start([BOB], { [BOB]: 'Bob' })).rejects.toMatchObject({
			kind: 'blocked',
			users: [BOB],
			reasons: ['rotation_due']
		});
		expect(claimed(w)).toBe(0);
		expect(w.hub.convs.size).toBe(0);
		w.bob.rotationDue = false;
		await expect(w.chat.start([BOB], { [BOB]: 'Bob' })).resolves.toMatchObject({ reopened: false });
	});

	it('does not add a member whose key is being rotated', async () => {
		const w = await chatWorld();
		const cara = w.hub.addPeer(CARA, 'Cara');
		const { id } = await w.chat.start([BOB], { [BOB]: 'Bob' });
		cara.rotationDue = true;
		const before = claimed(w);
		const posts = () => w.hub.count('POST', /\/members$/);
		await expect(w.chat.addMembers(id, [CARA])).rejects.toMatchObject({ kind: 'blocked' });
		expect(posts()).toBe(0);
		expect(claimed(w)).toBe(before);
	});

	it('leaves the pending add of such a user unclaimed until the rotation lands', async () => {
		const w = await chatWorld();
		const { id } = await w.chat.start([BOB], { [BOB]: 'Bob' });
		w.bob.rotationDue = true;
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		await w.chat.pendingAdds();
		expect(w.hub.count('POST', /pending-adds\/\d+\/claim$/)).toBe(0);
		expect(w.hub.conv(id).devices.map((d) => d.device_id)).not.toContain('9200000000000001');
		w.bob.rotationDue = false;
		await w.chat.pendingAdds();
		expect(w.hub.conv(id).devices.map((d) => d.device_id)).toContain('9200000000000001');
	});

	it('shows the rotation sentence, not the generic one, for a user whose key is being rotated', async () => {
		const w = await chatWorld();
		w.bob.rotationDue = true;
		const failure = await w.chat.start([BOB], { [BOB]: 'Bob' }).catch((e: unknown) => e);
		expect(chatSentence(failure)).toBe(WORDS.rotationDue);
		expect(chatSentence(failure)).not.toBe(WORDS.generic);
	});

	// The real server answers a claim with 404 `no such user` for a target that is unknown, blocked,
	// a minor, or one a sender younger than a day does not follow both ways, with the same body
	// whatever the reason (DESIGN 4.10.8, T61). The directory had listed devices a moment before,
	// so the answer is not "no device": it is the refusal sentence.
	it('says the user cannot be messaged when the claim is refused after the directory listed devices', async () => {
		const w = await chatWorld();
		w.hub.denied.add(BOB);
		const failure = await w.chat.start([BOB], { [BOB]: 'Bob' }).catch((e: unknown) => e);
		expect(failure).toMatchObject({ kind: 'denied' });
		expect(chatSentence(failure)).toBe(WORDS.cannotMessage);
		expect(chatSentence(failure)).not.toBe(WORDS.noDevice);
	});
});
