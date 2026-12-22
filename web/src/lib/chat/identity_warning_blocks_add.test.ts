// A contact whose identity key was reset, or changed in a way nothing explains, is not added to,
// and gets no first message, until the user confirms (R37, THREAT-MODEL 7.1). A rotation the old
// key signed is a notice that waits for the user too. The words say which of the two happened.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, CARA, chatWorld, closeWorlds } from './chat-world.ts';
import { contactSentence, rotatedSentence } from './warnings.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function talking() {
	const w = await chatWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	return { w, id };
}

const claims = (w: Awaited<ReturnType<typeof chatWorld>>) =>
	w.hub.requests.filter((r) => r.method === 'POST' && r.path.includes('/pending-adds/')).length;

describe('an identity change blocks adding the contact', { timeout: 40_000 }, () => {
	it('does not add the new device of a contact whose identity was reset, until confirmed', async () => {
		const { w, id } = await talking();
		w.bob.reset();
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		await w.chat.pendingAdds();
		expect(claims(w)).toBe(0);
		expect(w.hub.conv(id).devices.map((d) => d.device_id)).not.toContain('9200000000000001');
		const changes = await w.chat.contactChanges();
		expect(changes[BOB].kind).toBe('reset');
		await w.chat.confirmContact(BOB);
		expect(await w.chat.contactChanges()).toEqual({});
		await w.chat.pendingAdds();
		expect(w.hub.conv(id).devices.map((d) => d.device_id)).toContain('9200000000000001');
	});

	it('holds an unexplained change the same way', async () => {
		const { w } = await talking();
		w.bob.reset();
		w.bob.resetAt = null;
		const gate = await w.chat.gate([BOB]);
		expect(gate.blocked).toEqual([{ userId: BOB, reason: 'unexplained' }]);
	});

	it('refuses to start a conversation with that contact and claims nothing', async () => {
		const { w } = await talking();
		const cara = w.hub.addPeer(CARA, 'Cara');
		await w.chat.gate([CARA]);
		cara.reset();
		const before = w.hub.count('POST', /key-packages\/claim/);
		await expect(w.chat.start([CARA], { [CARA]: 'Cara' })).rejects.toMatchObject({
			kind: 'blocked',
			users: [CARA]
		});
		expect(w.hub.count('POST', /key-packages\/claim/)).toBe(before);
	});

	it('holds the first message to that contact until confirmed, then sends it', async () => {
		const { w, id } = await talking();
		w.bob.reset();
		await expect(w.chat.send(id, 'hello')).rejects.toMatchObject({ kind: 'blocked', users: [BOB] });
		expect(w.hub.conv(id).messages.filter((m) => m.content_type === 'application')).toHaveLength(0);
		await w.chat.confirmContact(BOB);
		await expect(w.chat.send(id, 'hello')).resolves.toMatchObject({ state: 'sent' });
	});

	it('does not confirm a key other than the one the warning was raised for', async () => {
		const { w } = await talking();
		w.bob.reset();
		await w.chat.gate([BOB]);
		w.bob.reset();
		await expect(w.chat.confirmContact(BOB)).rejects.toMatchObject({ kind: 'warning' });
		expect((await w.chat.contactChanges())[BOB]).toBeDefined();
	});

	it('says a rotation was a rotation, with the owner sentence, and keeps it until it is acknowledged', async () => {
		const { w } = await talking();
		w.bob.rotate();
		const gate = await w.chat.gate([BOB]);
		expect(gate.blocked).toEqual([{ userId: BOB, reason: 'rotated' }]);
		expect((await w.chat.contactChanges())[BOB].kind).toBe('rotated');
		expect(rotatedSentence('Bob')).toBe(
			"Bob's security key changed. Their previous key approved the change. If you were not expecting it, compare security codes with Bob before sharing anything private."
		);
		await w.chat.confirmContact(BOB);
		expect((await w.chat.gate([BOB])).blocked).toEqual([]);
	});

	it('words a reset and an unexplained change apart from a rotation', () => {
		expect(contactSentence('reset', 'Bob')).toMatch(/reset/);
		expect(contactSentence('reset', 'Bob')).not.toMatch(/previous key approved/);
		expect(contactSentence('unexplained', 'Bob')).toMatch(/nothing could confirm/);
	});
});
