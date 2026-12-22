// A device with no group yet whose first Welcome rows are refused is driven like one with a group:
// asks capped at 3, then stuck with Try again; a pending ask fires when its wait ends; a valid
// Welcome row always joins (DECISIONS Revision 57).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds, servePeer, type World } from './chat-world.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const rejoins = (w: World) => w.hub.count('POST', /\/rejoin$/);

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

// A request whose first two Welcome rows are refused within five seconds.
async function twoBadRows(tamper: (row: Record<string, unknown>) => void) {
	const w = await chatWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	w.hub.tamper = tamper;
	await w.chat.sync();
	servePeer(w, id);
	w.clock.t += 1_000;
	await w.chat.sync();
	return { w, id };
}

async function tenMinutes(w: World, id: string, step = 15_000): Promise<void> {
	for (let t = 0; t < 600_000; t += step) {
		w.clock.t += step;
		await w.chat.sync();
		servePeer(w, id);
	}
}

describe('a device with no group yet', { timeout: 120_000 }, () => {
	for (const [name, tamper] of HOSTILE) {
		it(`a Welcome row with ${name}: 3 asks at most, then stuck, then Try again recovers`, async () => {
			const { w, id } = await twoBadRows(tamper);
			expect((await w.chat.rec(id)).groupId).toBeNull();
			await tenMinutes(w, id);
			expect(rejoins(w)).toBeLessThanOrEqual(3);
			const rec = await w.chat.rec(id);
			expect(rec.groupId).toBeNull();
			expect(rec.stuck).toBe(true);
			// The server turns honest and the user presses Try again once.
			w.hub.tamper = null;
			await w.chat.tryAgain(id);
			servePeer(w, id);
			await w.chat.sync();
			w.bob.send(id, 'after the press');
			await w.chat.sync();
			expect(await w.chat.rec(id)).toMatchObject({ stuck: false, asks: 0, rejoin: 'none' });
			expect((await w.chat.readLog(id, 10)).entries.map((e) => e.text)).toContain(
				'after the press'
			);
		});
	}

	it('a fresh valid Welcome row joins with no press, whatever the rejoin state', async () => {
		const { w, id } = await twoBadRows((r) => (r.epoch = (r.epoch as number) + 1));
		await tenMinutes(w, id);
		expect((await w.chat.rec(id)).stuck).toBe(true);
		w.hub.tamper = null;
		w.hub.adds.push({
			conversation_id: id,
			device_id: w.hub.myDevice,
			user_id: w.hub.me,
			readd: true,
			claimed_by: null,
			until: 0
		});
		expect(servePeer(w, id)).toBe(1);
		await w.chat.sync();
		w.bob.send(id, 'no press');
		await w.chat.sync();
		expect((await w.chat.rec(id)).rejoin).toBe('none');
		expect((await w.chat.rec(id)).stuck).toBe(false);
		expect((await w.chat.readLog(id, 10)).entries.map((e) => e.text)).toContain('no press');
	});

	it('one bad row then a good one recovers with no press', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		w.hub.tamper = (r) => (r.epoch = (r.epoch as number) + 1);
		await w.chat.sync();
		w.hub.tamper = null;
		servePeer(w, id);
		await w.chat.sync();
		w.bob.send(id, 'second try');
		await w.chat.sync();
		expect((await w.chat.rec(id)).rejoin).toBe('none');
		expect((await w.chat.readLog(id, 10)).entries.map((e) => e.text)).toContain('second try');
	});

	it('a rejoin that arrives inside the wait leaves an ask that fires when the wait ends', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		w.hub.tamper = (r) => (r.epoch = (r.epoch as number) + 1);
		const timers: { ms: number; fn: () => void }[] = [];
		w.chat.later = (ms, fn) => void timers.push({ ms, fn });
		await w.chat.sync();
		servePeer(w, id);
		w.clock.t += 1_000;
		await w.chat.sync();
		expect(rejoins(w)).toBe(1);
		// No sync follows: only the pending ask can ask again, and not before the wait ends.
		expect(timers.map((t) => t.ms)).toEqual([5_000]);
		w.clock.t += 5_000;
		timers[0].fn();
		await w.chat.run(async () => {});
		expect(rejoins(w)).toBe(2);
	});

	it('the pending ask dies with the chat', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		w.hub.tamper = (r) => (r.epoch = (r.epoch as number) + 1);
		const real = vi.spyOn(globalThis, 'setTimeout');
		await w.chat.sync();
		servePeer(w, id);
		w.clock.t += 1_000;
		await w.chat.sync();
		const waits = real.mock.calls.filter((c) => c[1] === 5_000);
		expect(waits).toHaveLength(1);
		await w.chat.close();
		w.clock.t += 60_000;
		await new Promise((resolve) => setTimeout(resolve, 5_100));
		expect(rejoins(w)).toBe(1);
		real.mockRestore();
	});
});
