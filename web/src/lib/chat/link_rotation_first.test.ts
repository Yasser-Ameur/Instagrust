// DESIGN 4.10.9, Revision 77: when a removed device
// made the chat key due for a change, A rotates it BEFORE it says hello, so the digits and the
// identity B will keep are the new ones. The old order compared first and rotated after, and B
// refused the archive as stale, so the link could never finish.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { identitySeed } from '#lib/identity/store.ts';
import { ALICE, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { registerDevice, rotateWhenDue } from './device.ts';
import { createLinkOffer, inspectLinkCode, receiveLink, sayHello, sendLink } from './history.ts';
import { agreeWith } from './link-agree.ts';
import { linkWorld } from './link-fakes.ts';
import { openStore } from './store.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

describe('a link when the chat key must change first', { timeout: 60_000 }, () => {
	it('says no hello until the key was changed, then B opens the archive', async () => {
		const w = await linkWorld();
		const io = { userId: ALICE, module: w.module, origin: w.origin, sleep: async () => {} };
		const b = await w.onB(async () => {
			const store = await openStore(ALICE);
			const device = await registerDevice(store, { ...io, name: 'Phone B' });
			return { store, device, offer: await createLinkOffer(store, io) };
		});
		// A device that was removed, which is what makes the rotation due.
		const gone = w.server.seedDevice(10 * 86_400_000);
		w.server.devices.find((d) => d.id === gone.id)!.state = 'revoked';
		w.server.rotationDue = true;

		const target = await inspectLinkCode(w.chat, b.offer.code, io);
		const hellos = () =>
			w.link.seen.filter((r) => r.method === 'PUT' && r.url.endsWith('/link-hello')).length;
		// The comparison is not started while the key is due to change: nothing leaves.
		await expect(sayHello(w.chat, target, io)).rejects.toMatchObject({ kind: 'rotation_due' });
		expect(hellos()).toBe(0);

		// A rotates (the step up and the kit are the page's), then the comparison runs.
		w.server.base.escrow = null;
		await expect(
			rotateWhenDue(w.store, {
				userId: ALICE,
				module: w.module,
				stepUp: async () => ({ password: 'pw' }),
				showKit: async () => true
			})
		).resolves.toBe('rotated');
		await agreeWith({ w, offer: b.offer, io, store: b.store }, target);
		await sendLink(w.chat, target, { ...io, password: 'pw' });

		// B receives the archive and opens it: the identity it compared is the one the seed has.
		const out = await w.onB(async () => {
			const chatB = await Chat.open({
				userId: ALICE,
				store: b.store,
				module: w.module,
				sleep: async () => {}
			});
			try {
				return await receiveLink(b.store, chatB, b.offer, io);
			} finally {
				await chatB.close();
			}
		});
		expect(out).toMatchObject({ state: 'done' });
		await w.onB(async () => expect(await identitySeed(ALICE)).not.toBeNull());
	});
});
