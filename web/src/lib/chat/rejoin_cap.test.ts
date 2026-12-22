// A refused Welcome, or a server that answers a gap on every fetch, never makes the device ask to
// rejoin without end: three automatic asks per group, a wait between them, one ask per refusal,
// and a refused Welcome row is never handled twice (DECISIONS Revision 57).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, chatWorld, closeWorlds, servePeer, type World } from './chat-world.ts';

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
const rejoins = (w: World) => w.hub.count('POST', /\/rejoin$/);

// Runs ten minutes of fake time in steps of `step` ms: the device syncs, the peer answers.
async function tenMinutes(w: World, id: string, step = 15_000): Promise<number> {
	let claims = 0;
	for (let t = 0; t < 600_000; t += step) {
		w.clock.t += step;
		await w.chat.sync();
		claims += servePeer(w, id);
	}
	return claims;
}

const HOSTILE: [string, (row: Record<string, unknown>) => void][] = [
	['epoch plus one', (r) => (r.epoch = (r.epoch as number) + 1)],
	['epoch minus one', (r) => (r.epoch = (r.epoch as number) - 1)],
	['an extra device in the roster', (r) => (r.roster = [...(r.roster as string[]), '9999'])],
	['this device missing from the roster', (r) => (r.roster = (r.roster as string[]).slice(1))],
	['another device in added', (r) => (r.added = ['9999'])],
	['another group id', (r) => (r.group_id = Buffer.from('another').toString('base64'))],
	['a dropped epoch', (r) => delete r.epoch],
	['a dropped roster', (r) => delete r.roster],
	['a dropped added', (r) => delete r.added],
	['a dropped group id', (r) => delete r.group_id]
];

describe('the rejoin asks are capped', { timeout: 120_000 }, () => {
	for (const [name, tamper] of HOSTILE) {
		it(`a Welcome row with ${name}: at most 3 asks and 3 claims in ten minutes`, async () => {
			const { w, id } = await member();
			w.hub.tamper = tamper;
			await w.chat.refuse(id, 'refused');
			let claims = servePeer(w, id);
			claims += await tenMinutes(w, id);
			expect(rejoins(w)).toBeLessThanOrEqual(3);
			expect(claims).toBeLessThanOrEqual(3);
			const rec = await w.chat.rec(id);
			expect(rec.stuck).toBe(true);
		});
	}

	it('a server that answers a gap on every fetch: at most 3 asks and 3 claims in ten minutes', async () => {
		const { w, id } = await member();
		w.hub.gap = { from: 2, to: 3 };
		const claims = await tenMinutes(w, id);
		expect(rejoins(w)).toBeLessThanOrEqual(3);
		expect(claims).toBeLessThanOrEqual(3);
		expect((await w.chat.rec(id)).stuck).toBe(true);
	});

	it('one refusal makes one rejoin request', async () => {
		const { w, id } = await member();
		w.hub.tamper = (r) => (r.epoch = (r.epoch as number) + 1);
		await w.chat.refuse(id, 'refused');
		servePeer(w, id);
		w.hub.requests.length = 0;
		w.clock.t += 10_000;
		await w.chat.sync();
		expect((await w.chat.rec(id)).warning?.kind).toBe('refused');
		expect(rejoins(w)).toBe(1);
	});

	it('the second ask waits 5 seconds and the third 30 seconds', async () => {
		const { w, id } = await member();
		await w.chat.refuse(id, 'refused');
		expect(rejoins(w)).toBe(1);
		await w.chat.sync();
		w.clock.t += 4_999;
		await w.chat.sync();
		expect(rejoins(w)).toBe(1);
		w.clock.t += 1;
		await w.chat.sync();
		expect(rejoins(w)).toBe(2);
		w.clock.t += 29_999;
		await w.chat.sync();
		expect(rejoins(w)).toBe(2);
		w.clock.t += 1;
		await w.chat.sync();
		expect(rejoins(w)).toBe(3);
		w.clock.t += 3_600_000;
		await w.chat.sync();
		await w.chat.refuse(id, 'refused');
		expect(rejoins(w)).toBe(3);
		expect((await w.chat.rec(id)).stuck).toBe(true);
	});

	it('a Welcome row the module refused is not processed a second time', async () => {
		const { w, id } = await member();
		w.hub.tamper = (r) => (r.epoch = (r.epoch as number) + 1);
		await w.chat.refuse(id, 'refused');
		servePeer(w, id);
		const kept = { ...w.hub.welcomes[0] };
		expect(kept.id).toBeDefined();
		w.clock.t += 60_000;
		await w.chat.sync();
		expect(w.hub.welcomes.some((x) => x.id === kept.id)).toBe(false);
		// The server lists the same row again, as one that never took the delete would.
		w.hub.welcomes.push({ ...kept });
		w.hub.requests.length = 0;
		w.clock.t += 600_000;
		await w.chat.joinWelcomes();
		expect(rejoins(w)).toBe(0);
		expect(w.hub.requests.filter((r) => /\/users\/\d+\/devices$/.test(r.path))).toHaveLength(0);
		expect(w.hub.welcomes.some((x) => x.id === kept.id)).toBe(false);
	});

	it('when stuck, one Try again is one more ask, and a successful join clears it', async () => {
		const { w, id } = await member();
		await w.chat.refuse(id, 'refused');
		for (let i = 0; i < 2; i++) {
			w.clock.t += 60_000;
			await w.chat.sync();
		}
		expect((await w.chat.rec(id)).stuck).toBe(true);
		expect(rejoins(w)).toBe(3);
		await w.chat.tryAgain(id);
		expect(rejoins(w)).toBe(4);
		w.clock.t += 600_000;
		await w.chat.sync();
		expect(rejoins(w)).toBe(4);
		expect(servePeer(w, id)).toBeGreaterThan(0);
		await w.chat.sync();
		const rec = await w.chat.rec(id);
		expect(rec).toMatchObject({ stuck: false, asks: 0, rejoin: 'none' });
		void BOB;
	});
});
