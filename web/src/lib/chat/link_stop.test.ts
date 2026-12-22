// DESIGN 4.10.9, Revision 77:
// a comparison cannot be stalled. A stops waiting for the reveal after 60 seconds and says so, a
// refused hello (too many, or a reveal already stored) ends in a sentence, B ignores a hello made
// for another code, B clears its row when it makes a new code, and B says the comparison was
// stopped when its hello went away with no certificate.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { registerDevice } from './device.ts';
import {
	LinkError,
	createLinkOffer,
	inspectLinkCode,
	lookForHello,
	readReveal,
	receiveLink,
	sayHello
} from './history.ts';
import { linkWorld } from './link-fakes.ts';
import { toBase64 } from './mls.ts';
import { openStore } from './store.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function setup() {
	const w = await linkWorld();
	let clock = 1_800_000_000_000;
	const io = {
		userId: ALICE,
		module: w.module,
		origin: w.origin,
		sleep: async () => {},
		now: () => clock
	};
	const b = await w.onB(async () => {
		const store = await openStore(ALICE);
		const device = await registerDevice(store, { ...io, name: 'Phone B' });
		return { store, device, offer: await createLinkOffer(store, io) };
	});
	const look = () =>
		w.onB(async () => {
			const chat = await Chat.open({
				userId: ALICE,
				store: b.store,
				module: w.module,
				sleep: async () => {}
			});
			try {
				return await receiveLink(b.store, chat, b.offer, io);
			} finally {
				await chat.close();
			}
		});
	return { w, io, b, look, advance: (ms: number) => (clock += ms) };
}

const writes = (w: Awaited<ReturnType<typeof linkWorld>>) =>
	w.link.seen.filter((r) => !['GET', 'HEAD'].includes(r.method)).length;

describe('a comparison that does not finish', { timeout: 60_000 }, () => {
	it('stops A after 60 seconds with one plain sentence and sends nothing more', async () => {
		const t = await setup();
		const target = await inspectLinkCode(t.w.chat, t.b.offer.code, t.io);
		await sayHello(t.w.chat, target, t.io);
		const sent = writes(t.w);
		t.advance(30_000);
		expect(await readReveal(t.w.chat, target, t.io)).toBeNull();
		t.advance(31_000);
		const e = await readReveal(t.w.chat, target, t.io).catch((x: unknown) => x);
		expect(e).toBeInstanceOf(LinkError);
		expect((e as LinkError).kind).toBe('no_answer');
		expect((e as LinkError).message).toBe(
			'The other device did not answer. Nothing was sent. Start again from the other device.'
		);
		expect(writes(t.w)).toBe(sent);
		// A reveal that comes after the stop is not shown.
		await t.look();
		expect(
			await readReveal(t.w.chat, target, t.io).catch((x: unknown) => (x as LinkError).kind)
		).toBe('no_answer');
	});

	it('tells A to remove the device when the server refuses more hellos', async () => {
		const t = await setup();
		// One hello for each code B shows, so each try follows a new code.
		for (let i = 0; i < 5; i++) {
			t.b.offer = await t.w.onB(async () => createLinkOffer(t.b.store, t.io));
			await sayHello(t.w.chat, await inspectLinkCode(t.w.chat, t.b.offer.code, t.io), t.io);
		}
		t.b.offer = await t.w.onB(async () => createLinkOffer(t.b.store, t.io));
		const target = await inspectLinkCode(t.w.chat, t.b.offer.code, t.io);
		const e = await sayHello(t.w.chat, target, t.io).catch((x: unknown) => x);
		expect((e as LinkError).kind).toBe('too_many');
		expect((e as LinkError).message).toContain('remove the new device');
	});

	it('lets the source of a stored reveal say hello again, and B then shows a new code', async () => {
		const t = await setup();
		const target = await inspectLinkCode(t.w.chat, t.b.offer.code, t.io);
		await sayHello(t.w.chat, target, t.io);
		await t.look();
		// A closed tab or a second window of A starts again: the server replaces the row. The window
		// is a page of its own, so it does not know the first one used this code.
		vi.resetModules();
		const second = await import('./history.ts');
		await second.sayHello(t.w.chat, target, t.io);
		const e = await t.look().catch((x: unknown) => x);
		expect((e as LinkError).kind).toBe('stopped');
	});

	it('has B ignore a hello made for another code, and take the first one for its own', async () => {
		const t = await setup();
		const id = t.b.device.deviceId;
		const a = t.w.chat.deviceId;
		t.w.link.hellos.set(id, {
			source: a,
			nonceA: toBase64(new Uint8Array(16).fill(1)),
			c: toBase64(new Uint8Array(16).fill(2)),
			nonceB: null
		});
		await t.look();
		expect(t.b.offer.hello).toBeNull();
		expect(t.b.offer.digits).toBeNull();
		expect(t.w.link.hellos.has(id)).toBe(false);
		const target = await inspectLinkCode(t.w.chat, t.b.offer.code, t.io);
		await sayHello(t.w.chat, target, t.io);
		await t.look();
		expect(t.b.offer.digits).toMatch(/^\d{3} \d{3}$/);
	});

	it('has B clear its row when it makes a new code', async () => {
		const t = await setup();
		const target = await inspectLinkCode(t.w.chat, t.b.offer.code, t.io);
		await sayHello(t.w.chat, target, t.io);
		await t.look();
		expect(t.w.link.hellos.get(t.b.device.deviceId)?.nonceB).not.toBeNull();
		await t.w.onB(async () => createLinkOffer(t.b.store, t.io));
		expect(t.w.link.hellos.has(t.b.device.deviceId)).toBe(false);
		// And A may say hello for the new code.
		const fresh = await t.w.onB(async () => createLinkOffer(t.b.store, t.io));
		const again = await inspectLinkCode(t.w.chat, fresh.code, t.io);
		await sayHello(t.w.chat, again, t.io);
	});

	it('says the comparison was stopped on B when its hello went away and no certificate came', async () => {
		const t = await setup();
		const target = await inspectLinkCode(t.w.chat, t.b.offer.code, t.io);
		await sayHello(t.w.chat, target, t.io);
		await t.look();
		expect(t.b.offer.digits).not.toBeNull();
		// The row expired on the server.
		t.w.link.hellos.delete(t.b.device.deviceId);
		const e = await t.look().catch((x: unknown) => x);
		expect(e).toBeInstanceOf(LinkError);
		expect((e as LinkError).kind).toBe('stopped');
		expect((e as LinkError).message).toMatch(/^The comparison was stopped\./);
		// Nothing of the old comparison is kept on B.
		await lookForHello(t.b.offer, t.io).catch(() => {});
		expect(t.b.offer.digits).toBeNull();
	});
});
