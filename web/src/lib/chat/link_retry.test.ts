// DESIGN 4.10.9, Revision 77: an
// ordinary retry of the comparison does not strand the link. A reads a comparison that ended (B made
// a new code, the row expired, another window replaced it) as one plain sentence, B drops a hello
// that was made for another code or that was replaced after it latched, B's reveal names the hello
// it answers, A's "Choose another code" gives its hello back, and B keeps a history only from the
// device whose hello it compared.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { registerDevice } from './device.ts';
import {
	LinkError,
	createLinkOffer,
	inspectLinkCode,
	readReveal,
	receiveLink,
	releaseHello,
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
	const io = { userId: ALICE, module: w.module, origin: w.origin, sleep: async () => {} };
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
	const target = async () => inspectLinkCode(w.chat, b.offer.code, io);
	return { w, io, b, look, target };
}

const kindOf = (p: Promise<unknown>) => p.catch((e: unknown) => (e as LinkError).kind);

describe('A reads the end of a comparison', { timeout: 60_000 }, () => {
	it('as one sentence when B made a new code before it revealed', async () => {
		const t = await setup();
		const target = await t.target();
		await sayHello(t.w.chat, target, t.io);
		await t.w.onB(async () => createLinkOffer(t.b.store, t.io));
		const e = await readReveal(t.w.chat, target, t.io).catch((x: unknown) => x);
		expect(e).toBeInstanceOf(LinkError);
		expect((e as LinkError).kind).toBe('ended');
		expect((e as LinkError).message).toBe(
			'This comparison ended, because the other device made a new code or another window of this app started one. Nothing was sent. Scan the code the other device shows now.'
		);
	});

	it('when another window replaced its hello', async () => {
		const t = await setup();
		const target = await t.target();
		await sayHello(t.w.chat, target, t.io);
		const row = t.w.link.hellos.get(t.b.device.deviceId)!;
		row.nonceA = toBase64(new Uint8Array(16).fill(9));
		expect(await kindOf(readReveal(t.w.chat, target, t.io))).toBe('ended');
	});

	it('also after it showed the digits, so it never keeps a code that is gone', async () => {
		const t = await setup();
		const target = await t.target();
		await sayHello(t.w.chat, target, t.io);
		await t.look();
		expect(await readReveal(t.w.chat, target, t.io)).toBe(t.b.offer.digits);
		await t.w.onB(async () => createLinkOffer(t.b.store, t.io));
		expect(await kindOf(readReveal(t.w.chat, target, t.io))).toBe('ended');
	});
});

describe('B drops what is not its comparison', { timeout: 60_000 }, () => {
	it('deletes a hello made for another code, so the one who made it is told', async () => {
		const t = await setup();
		const id = t.b.device.deviceId;
		t.w.link.hellos.set(id, {
			source: t.w.chat.deviceId,
			nonceA: toBase64(new Uint8Array(16).fill(1)),
			c: toBase64(new Uint8Array(16).fill(2)),
			nonceB: null
		});
		await t.look();
		expect(t.w.link.hellos.has(id)).toBe(false);
		expect(t.b.offer.hello).toBeNull();
	});

	it('shows a new code when the same device replaced the hello it latched', async () => {
		const t = await setup();
		const target = await t.target();
		await sayHello(t.w.chat, target, t.io);
		await t.look();
		expect(t.b.offer.digits).not.toBeNull();
		// A second window of A says hello again: the row now holds another value of A. The window
		// has a page of its own, so it does not know the first one used this code.
		vi.resetModules();
		const second = await import('./history.ts');
		await second.sayHello(t.w.chat, await t.target(), t.io);
		const e = await t.look().catch((x: unknown) => x);
		expect(e).toBeInstanceOf(LinkError);
		expect((e as LinkError).kind).toBe('stopped');
		expect(t.b.offer.digits).toBeNull();
		expect(t.b.offer.hello).toBeNull();
	});

	it('names the hello it answers in its reveal', async () => {
		const t = await setup();
		await sayHello(t.w.chat, await t.target(), t.io);
		await t.look();
		const put = t.w.link.seen.find((r) => r.method === 'PUT' && r.url.endsWith('/link-reveal'))!;
		const sent = JSON.parse(put.text) as { nonce_a: string; nonce_b: string };
		expect(sent.nonce_a).toBe(t.w.link.hellos.get(t.b.device.deviceId)!.nonceA);
		expect(sent.nonce_b).toBe(toBase64(t.b.offer.nonceB));
	});

	it('refuses a history from another device than the one whose hello it compared', async () => {
		const t = await setup();
		await sayHello(t.w.chat, await t.target(), t.io);
		await t.look();
		expect(t.b.offer.hello).not.toBeNull();
		t.b.offer.hello!.sourceId = '999999';
		const goneActive = t.w.server.devices.find((d) => d.id === t.b.device.deviceId)!;
		goneActive.state = 'active';
		t.w.link.blobs.set('x.bin', new Uint8Array(8));
		t.w.link.history.set(t.b.device.deviceId, { source: t.w.chat.deviceId, blob: 'x.bin' });
		expect(await kindOf(t.look())).toBe('stale');
	});
});

describe('A chooses another code', { timeout: 60_000 }, () => {
	it('gives its hello back, so any number of honest tries never use up the device', async () => {
		const t = await setup();
		// Each try is for the code B shows then: a code gets one hello.
		for (let i = 0; i < 8; i++) {
			t.b.offer = await t.w.onB(async () => createLinkOffer(t.b.store, t.io));
			const target = await t.target();
			await sayHello(t.w.chat, target, t.io);
			await releaseHello(target);
			expect(t.w.link.hellos.has(t.b.device.deviceId)).toBe(false);
		}
		expect(t.w.link.helloCounts.get(t.b.device.deviceId)).toBe(0);
		t.b.offer = await t.w.onB(async () => createLinkOffer(t.b.store, t.io));
		await sayHello(t.w.chat, await t.target(), t.io);
	});

	it('is best effort: a server that does not answer does not stop the person', async () => {
		const t = await setup();
		const target = await t.target();
		await sayHello(t.w.chat, target, t.io);
		t.w.link.before = () => {
			throw new TypeError('network down');
		};
		await expect(releaseHello(target)).resolves.toBeUndefined();
	});

	it('keeps a hello counted when it ended by B or by a stop: only A gives one back', async () => {
		const t = await setup();
		const target = await t.target();
		await sayHello(t.w.chat, target, t.io);
		await t.w.onB(async () => createLinkOffer(t.b.store, t.io));
		expect(t.w.link.helloCounts.get(t.b.device.deviceId)).toBe(1);
	});
});
