// DESIGN 4.10.9, Revision 77: both screens show the same six digits before
// the other device sends anything, and a substituted code, a second pending device or another
// identity key gives different digits.
import { createHash } from 'node:crypto';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from '#lib/identity/fake-indexeddb.ts';
import { ALICE, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { registerDevice } from './device.ts';
import {
	LinkError,
	acceptDigits,
	createLinkOffer,
	inspectLinkCode,
	readReveal,
	receiveLink,
	sayHello,
	sendLink
} from './history.ts';
import { linkWorld, type LinkWorld } from './link-fakes.ts';
import { linkDigits } from './link_sas.ts';
import { openStore } from './store.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const frame = (x: Uint8Array | string): Buffer => {
	const b = typeof x === 'string' ? Buffer.from(x) : Buffer.from(x);
	return Buffer.concat([Buffer.from([b.length >> 8, b.length & 255]), b]);
};

describe('the digits', () => {
	it('are the first four bytes of the framed hash, modulo a million, in two groups of three', async () => {
		const input = {
			aKey: new Uint8Array(32).fill(1),
			bKey: new Uint8Array(32).fill(2),
			linkKey: new Uint8Array(32).fill(3),
			origin: 'https://app.test',
			expiresAt: 1_700_000_600_000,
			identityKey: new Uint8Array(32).fill(4),
			identitySeq: 7,
			nonceA: new Uint8Array(16).fill(5),
			nonceB: new Uint8Array(16).fill(6)
		};
		const expiry = Buffer.alloc(8);
		expiry.writeBigUInt64BE(BigInt(input.expiresAt));
		const seq = Buffer.alloc(4);
		seq.writeUInt32BE(input.identitySeq);
		const hash = createHash('sha256')
			.update(
				Buffer.concat([
					frame('sn link sas v1'),
					frame(input.aKey),
					frame(input.bKey),
					frame(input.linkKey),
					frame(input.origin),
					expiry,
					frame(input.identityKey),
					seq,
					frame(input.nonceA),
					frame(input.nonceB)
				])
			)
			.digest();
		const six = String(hash.readUInt32BE(0) % 1_000_000).padStart(6, '0');
		expect(await linkDigits(input)).toBe(`${six.slice(0, 3)} ${six.slice(3)}`);
		// Every input counts.
		const base = await linkDigits(input);
		const changed = [
			{ ...input, aKey: new Uint8Array(32).fill(9) },
			{ ...input, bKey: new Uint8Array(32).fill(9) },
			{ ...input, linkKey: new Uint8Array(32).fill(9) },
			{ ...input, origin: 'https://other.test' },
			{ ...input, expiresAt: input.expiresAt + 1 },
			{ ...input, identityKey: new Uint8Array(32).fill(9) },
			{ ...input, identitySeq: 8 },
			{ ...input, nonceA: new Uint8Array(16).fill(9) },
			{ ...input, nonceB: new Uint8Array(16).fill(9) }
		];
		for (const c of changed) expect(await linkDigits(c)).not.toBe(base);
	});
});

async function browsers() {
	const w = await linkWorld();
	const io = { userId: ALICE, module: w.module, origin: w.origin, sleep: async () => {} };
	const b = await w.onB(async () => {
		const store = await openStore(ALICE);
		const device = await registerDevice(store, { ...io, name: 'Phone B' });
		const offer = await createLinkOffer(store, io);
		return { store, device, offer };
	});
	return { w, io, ...b };
}
type Two = Awaited<ReturnType<typeof browsers>>;

// B looks once: it finds the hello, shows its digits and reveals, or waits.
function lookB(t: Two) {
	return t.w.onB(async () => {
		const chatB = await Chat.open({
			userId: ALICE,
			store: t.store,
			module: t.w.module,
			sleep: async () => {}
		});
		try {
			return await receiveLink(t.store, chatB, t.offer, t.io);
		} finally {
			await chatB.close();
		}
	});
}

const writes = (w: LinkWorld) =>
	[...w.server.requests, ...w.link.seen]
		.filter((r) => !['GET', 'HEAD'].includes(r.method))
		.map((r) => `${r.method} ${r.url}`);

describe('both screens', { timeout: 40_000 }, () => {
	it('show the same digits, and A sends nothing but its hello before it is told they match', async () => {
		const t = await browsers();
		expect(await lookB(t)).toMatchObject({ state: 'waiting' });
		expect(t.offer.digits).toBeNull();
		const before = writes(t.w).length;
		const target = await inspectLinkCode(t.w.chat, t.offer.code, t.io);
		expect(await readReveal(t.w.chat, target, t.io)).toBeNull();
		await sayHello(t.w.chat, target, t.io);
		expect(await readReveal(t.w.chat, target, t.io)).toBeNull();
		await lookB(t);
		expect(t.offer.digits).toMatch(/^\d{3} \d{3}$/);
		const mine = await readReveal(t.w.chat, target, t.io);
		expect(mine).toBe(t.offer.digits);
		// Only the hello and the reveal went out.
		expect(writes(t.w).slice(before)).toEqual([
			`PUT /api/v1/devices/${t.device.deviceId}/link-hello`,
			`PUT /api/v1/devices/${t.device.deviceId}/link-reveal`
		]);
		// Not yet told: nothing is sent, and the refusal is the one sentence of that.
		await expect(sendLink(t.w.chat, target, { ...t.io, password: 'pw' })).rejects.toMatchObject({
			kind: 'not_compared'
		});
		expect(writes(t.w).length).toBe(before + 2);
		acceptDigits(target);
		await sendLink(t.w.chat, target, { ...t.io, password: 'pw' });
		expect(await lookB(t)).toMatchObject({ state: 'done' });
	});

	it('are shown on B before B reveals its value', async () => {
		const t = await browsers();
		const target = await inspectLinkCode(t.w.chat, t.offer.code, t.io);
		await sayHello(t.w.chat, target, t.io);
		let seen: string | null | undefined;
		t.w.link.before = (method, path) => {
			if (method === 'PUT' && path.endsWith('/link-reveal')) seen = t.offer.digits;
		};
		await lookB(t);
		expect(seen).toMatch(/^\d{3} \d{3}$/);
	});

	it('refuse to accept before there are digits', async () => {
		const t = await browsers();
		const target = await inspectLinkCode(t.w.chat, t.offer.code, t.io);
		expect(() => acceptDigits(target)).toThrow(LinkError);
	});

	it('keep the first hello: a second one never gives B a second chance to reveal', async () => {
		const t = await browsers();
		const target = await inspectLinkCode(t.w.chat, t.offer.code, t.io);
		await sayHello(t.w.chat, target, t.io);
		await lookB(t);
		// A server that serves another hello after the reveal (the real one lets only the source do
		// it, and B then makes a new code): B does not compute or reveal for it.
		const row = t.w.link.hellos.get(t.device.deviceId)!;
		t.w.link.hellos.set(t.device.deviceId, {
			...row,
			nonceA: Buffer.alloc(16, 7).toString('base64'),
			nonceB: null
		});
		const reveals = () => t.w.link.seen.filter((r) => r.url.endsWith('/link-reveal')).length;
		const count = reveals();
		await expect(lookB(t)).rejects.toMatchObject({ kind: 'stopped' });
		expect(t.offer.digits).toBeNull();
		expect(reveals()).toBe(count);
	});

	it('differ when the server serves B another identity key', async () => {
		const t = await browsers();
		const target = await inspectLinkCode(t.w.chat, t.offer.code, t.io);
		await sayHello(t.w.chat, target, t.io);
		const escrow = t.w.server.base.escrow as { body: { identity_key: string } };
		const real = escrow.body.identity_key;
		escrow.body.identity_key = Buffer.alloc(32, 9).toString('base64');
		await lookB(t);
		escrow.body.identity_key = real;
		const mine = await readReveal(t.w.chat, target, t.io);
		expect(mine).toMatch(/^\d{3} \d{3}$/);
		expect(mine).not.toBe(t.offer.digits);
	});
});

describe('a second pending device', { timeout: 40_000 }, () => {
	async function second(t: Two) {
		const idb2 = new FakeIndexedDB();
		let session: string | null = null;
		const run = async <T>(work: () => Promise<T>): Promise<T> => {
			const keep = t.w.server.sessionDevice;
			vi.stubGlobal('indexedDB', idb2);
			t.w.server.sessionDevice = session;
			try {
				return await work();
			} finally {
				session = t.w.server.sessionDevice;
				t.w.server.sessionDevice = keep;
				vi.stubGlobal('indexedDB', t.w.idbA);
			}
		};
		const made = await run(async () => {
			const store = await openStore(ALICE);
			const device = await registerDevice(store, { ...t.io, name: 'Phone B' });
			return { store, device, offer: await createLinkOffer(store, t.io) };
		});
		const look = () =>
			run(async () => {
				const chat = await Chat.open({
					userId: ALICE,
					store: made.store,
					module: t.w.module,
					sleep: async () => {}
				});
				try {
					return await receiveLink(made.store, chat, made.offer, t.io);
				} finally {
					await chat.close();
				}
			});
		return { ...made, look };
	}

	it('shows A other digits than the real B shows, whichever way the server relays', async () => {
		const t = await browsers();
		const b2 = await second(t);
		// A scans the code of the second device, which looks the same: same name.
		const target = await inspectLinkCode(t.w.chat, b2.offer.code, t.io);
		expect(target.deviceId).toBe(b2.device.deviceId);
		await sayHello(t.w.chat, target, t.io);
		// The server also gives A's hello to the real B.
		t.w.link.hellos.set(t.device.deviceId, {
			...t.w.link.hellos.get(b2.device.deviceId)!,
			c: (JSON.parse(t.offer.code) as { c: string }).c,
			nonceB: null
		});
		await b2.look();
		await lookB(t);
		// The real B's reveal, handed to A in place of the second device's, is refused.
		const row2 = t.w.link.hellos.get(b2.device.deviceId)!;
		const genuine = row2.nonceB;
		row2.nonceB = t.w.link.hellos.get(t.device.deviceId)!.nonceB;
		await expect(readReveal(t.w.chat, target, t.io)).rejects.toMatchObject({
			kind: 'bad_reveal'
		});
		row2.nonceB = genuine;
		const shownToA = await readReveal(t.w.chat, target, t.io);
		expect(shownToA).toMatch(/^\d{3} \d{3}$/);
		expect(t.offer.digits).toMatch(/^\d{3} \d{3}$/);
		expect(shownToA).not.toBe(t.offer.digits);
	});
});
