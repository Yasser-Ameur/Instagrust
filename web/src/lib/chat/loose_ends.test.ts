// Three loose ends of the conversations: a refusal warning outlives the rejoin until the user
// acknowledges it, a message request shows no decrypted text and no composer, and a claim that
// answered 404 is tried again at 2, 10 and 30 seconds, then waits for the next sync.
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds, servePeer } from './chat-world.ts';

afterEach(async () => {
	vi.useRealTimers();
	await closeWorlds();
	vi.unstubAllGlobals();
});

describe('loose ends', { timeout: 60_000 }, () => {
	it('keeps the refusal warning after a successful rejoin, until it is acknowledged', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		await w.chat.refuse(id, 'refused');
		expect(servePeer(w, id)).toBe(1);
		await w.chat.sync();
		let rec = await w.chat.rec(id);
		expect(rec.rejoin).toBe('none');
		expect(rec.warning).toMatchObject({ kind: 'refused', acked: false });
		await w.chat.acknowledgeWarning(id);
		rec = await w.chat.rec(id);
		expect(rec.warning?.acked).toBe(true);
	});

	it('shows a requested conversation no decrypted text', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		w.bob.send(id, 'secret words');
		await w.chat.sync();
		expect((await w.chat.readLog(id, 10)).entries.map((e) => e.text)).toContain('secret words');
		const t = await w.chat.thread(id);
		expect(t.view?.my_state).toBe('requested');
		expect(t.entries).toEqual([]);
		expect(JSON.stringify(t)).not.toContain('secret words');
		await w.chat.accept(id);
		expect((await w.chat.thread(id)).entries.map((e) => e.text)).toContain('secret words');
	});

	it('draws no message list and no composer for a request on the thread screen', () => {
		const page = readFileSync(
			new URL('../../routes/(app)/chat/[id]/Thread.svelte', import.meta.url),
			'utf8'
		);
		expect(page).toMatch(/\{#each request \? \[\] : entries as m/);
		const composer = page.slice(page.indexOf("{#if blockedBy === 'request'}"));
		expect(composer.indexOf("{#if blockedBy === 'request'}")).toBe(0);
		// The branch for a request holds a sentence only; the field comes after the other branches.
		const request = composer.slice(0, composer.indexOf('{:else if'));
		expect(request).not.toMatch(/textarea|<form|type="submit"/);
	});

	it('tries a claim that answered 404 again at 2, 10 and 30 seconds, then waits for the next sync', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		// The chat's own timer, held by the test: the waits are recorded and run by hand.
		const waits: { ms: number; run: () => void }[] = [];
		w.chat.later = (ms, run) => void waits.push({ ms, run });
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		w.hub.faults.push({
			match: /POST \/conversations\/\d+\/pending-adds\/\d+\/claim/,
			times: 99,
			mode: 'status',
			status: 404
		});
		const claims = () => w.hub.count('POST', /pending-adds\/\d+\/claim$/);
		const settle = async () => {
			await w.chat.run(async () => {});
		};
		await w.chat.pendingAdds();
		expect(claims()).toBe(1);
		expect(waits.map((x) => x.ms)).toEqual([2_000]);
		waits[0].run();
		await settle();
		expect(claims()).toBe(2);
		expect(waits.map((x) => x.ms)).toEqual([2_000, 10_000]);
		waits[1].run();
		await settle();
		expect(claims()).toBe(3);
		expect(waits.map((x) => x.ms)).toEqual([2_000, 10_000, 30_000]);
		waits[2].run();
		await settle();
		expect(claims()).toBe(4);
		// No fourth wait: the next try is the next sync.
		expect(waits).toHaveLength(3);
		await w.chat.sync();
		expect(claims()).toBe(5);
		expect(waits.map((x) => x.ms).slice(3)).toEqual([2_000]);
	});
});
