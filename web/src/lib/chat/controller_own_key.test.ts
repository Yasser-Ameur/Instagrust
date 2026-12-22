// The chat the screens use is opened with the live own key warning: while it is set, no
// conversation is created, no member added and no key package claimed (DECISIONS Revision 57).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, BOB, CARA, chatWorld, closeWorlds } from './chat-world.ts';
import { chatState, openChat, syncChat } from './controller.svelte.ts';
import { clearKeyWarning, keyWarning, setKeyWarning } from './own_key.svelte.ts';

// The screens load the real module; Node has none, so the loader answers the stand in.
vi.mock('./mls.ts', async (original) => {
	const real = await original<typeof import('./mls.ts')>();
	const { chatFakeModule } = await import('./chat-fakes.ts');
	return { ...real, chatModule: async () => chatFakeModule() };
});

afterEach(async () => {
	await syncChat(null);
	clearKeyWarning();
	await closeWorlds();
	vi.unstubAllGlobals();
});

class QuietSocket {
	readyState = 0;
	addEventListener() {}
	removeEventListener() {}
	send() {}
	close() {}
}

async function screenWorld() {
	const w = await chatWorld();
	await w.chat.close();
	vi.stubGlobal('document', {
		visibilityState: 'hidden',
		addEventListener() {},
		removeEventListener() {}
	});
	vi.stubGlobal('location', { protocol: 'https:', host: 'example.test' });
	vi.stubGlobal('WebSocket', QuietSocket);
	// As the chat layout opens it: with the getter of the own key warning.
	await syncChat(ALICE, () => keyWarning(ALICE));
	expect(chatState.status).toBe('ready');
	return w;
}
const claims = (w: Awaited<ReturnType<typeof chatWorld>>) =>
	w.hub.count('POST', /key-packages\/claim$/);

describe('the own key warning at the controller', { timeout: 60_000 }, () => {
	it('blocks creating a conversation, with no claim, and lifts when the warning does', async () => {
		const w = await screenWorld();
		setKeyWarning(ALICE, true);
		await expect(openChat(ALICE).start([BOB], { [BOB]: 'Bob' })).rejects.toMatchObject({
			kind: 'own_key'
		});
		expect(claims(w)).toBe(0);
		expect(w.hub.count('POST', /\/conversations$/)).toBe(0);
		// Read at each call, not once when the chat opened.
		setKeyWarning(ALICE, false);
		await expect(openChat(ALICE).start([BOB], { [BOB]: 'Bob' })).resolves.toHaveProperty('id');
		expect(claims(w)).toBeGreaterThan(0);
	});

	it('blocks adding a member with no claim, and the pending add of a contact device', async () => {
		const w = await screenWorld();
		w.hub.addPeer(CARA, 'Cara');
		const { id } = await openChat(ALICE).start([BOB], { [BOB]: 'Bob' });
		const before = claims(w);
		setKeyWarning(ALICE, true);
		await expect(openChat(ALICE).addMembers(id, [CARA])).rejects.toMatchObject({
			kind: 'own_key'
		});
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		await openChat(ALICE).pendingAdds();
		expect(claims(w)).toBe(before);
		expect(w.hub.count('POST', /pending-adds\/\d+\/claim$/)).toBe(0);
	});
});
