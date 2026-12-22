// The server's settled answers: a group restart that meets a 409 is asked once more,
// a third claim of a pending add (409) is final until the next sync, nothing is committed before
// accept, and a conversation that answers 404 on every route is shown as gone without a loop.
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, CARA, chatWorld, closeWorlds } from './chat-world.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

describe('settled server shapes', { timeout: 60_000 }, () => {
	async function stuckGroup() {
		const w = await chatWorld();
		w.hub.addPeer(CARA, 'Cara');
		const { id } = await w.chat.start([BOB, CARA], { [BOB]: 'Bob', [CARA]: 'Cara' });
		return { w, id };
	}
	const reopens = (w: Awaited<ReturnType<typeof chatWorld>>) => w.hub.count('POST', /\/reopen$/);

	it('asks the group restart once more after a 409, and not a third time', async () => {
		const { w, id } = await stuckGroup();
		w.hub.faults.push({
			match: /POST \/conversations\/\d+\/reopen/,
			times: 1,
			mode: 'status',
			status: 409
		});
		await expect(w.chat.restartGroup(id)).resolves.toBeUndefined();
		expect(reopens(w)).toBe(2);
		w.hub.faults.push({
			match: /POST \/conversations\/\d+\/reopen/,
			times: 5,
			mode: 'status',
			status: 409
		});
		await expect(w.chat.restartGroup(id)).rejects.toMatchObject({ status: 409 });
		expect(reopens(w)).toBe(4);
	});

	it('takes a 409 on the claim of a pending add as final: no retry, the next sync tries again', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		const waits: number[] = [];
		w.chat.later = (ms) => void waits.push(ms);
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		w.hub.faults.push({
			match: /POST \/conversations\/\d+\/pending-adds\/\d+\/claim/,
			times: 99,
			mode: 'status',
			status: 409
		});
		await w.chat.pendingAdds();
		expect(w.hub.count('POST', /pending-adds\/\d+\/claim$/)).toBe(1);
		expect(waits).toEqual([]);
		await w.chat.sync();
		expect(w.hub.count('POST', /pending-adds\/\d+\/claim$/)).toBe(2);
		expect(w.hub.count('POST', /\/rejoin$/)).toBe(0);
	});

	it('commits nothing before accept: a pending add of a requested conversation is left alone', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		await w.chat.pendingAdds();
		await w.chat.sync();
		expect(w.hub.count('POST', /pending-adds\/\d+\/claim$/)).toBe(0);
		expect(w.hub.count('POST', /\/messages$/)).toBe(0);
		expect((await w.chat.thread(id)).view?.my_state).toBe('requested');
	});

	it('shows a conversation that answers 404 on every route as gone, with no loop', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		const acks = w.hub.count('POST', /\/ack$/);
		const posts = w.hub.count('POST', /\/messages$/);
		w.hub.convs.delete(id);
		for (let i = 0; i < 5; i++) {
			w.clock.t += 60_000;
			await w.chat.sync();
		}
		expect(w.hub.count('POST', /\/rejoin$/)).toBe(0);
		expect(w.hub.count('POST', /\/messages$/)).toBe(posts);
		expect(w.hub.count('POST', /\/ack$/)).toBe(acks);
		const t = await w.chat.thread(id);
		expect(t.view).toBeNull();
		expect(t.rec.closed).toBeNull();
		const page = readFileSync(
			new URL('../../routes/(app)/chat/[id]/Thread.svelte', import.meta.url),
			'utf8'
		);
		expect(page).toMatch(/if \(!t\.view && !t\.offline && !t\.rec\.closed\) \{\s*missing = true/);
	});
});
