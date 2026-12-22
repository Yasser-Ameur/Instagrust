// DECISIONS Revision 67: the public key in the code is
// signed by the new device's key and checked by the other device before anything is sealed; a link
// that the server refuses for a due rotation sends nothing and goes on after the rotation with no
// new upload; the sentence of a transfer that cannot be opened agrees with the control the page
// offers; and the history record is written only from the session of the device that sends it.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { identitySeed } from '#lib/identity/store.ts';
import type { ChangeKit } from '#lib/identity/change.ts';
import { ALICE, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { DeviceError, registerDevice, rotateWhenDue, revokeDevice } from './device.ts';
import {
	LINK_SENTENCES,
	LinkError,
	createLinkOffer,
	inspectLinkCode,
	needsStartOver,
	receiveLink,
	rotationIsDue,
	sendLink,
	startOver,
	type LinkTarget
} from './history.ts';
import { agreeWith } from './link-agree.ts';
import { linkWorld, type LinkWorld } from './link-fakes.ts';
import { fromBase64, toBase64 } from './mls.ts';
import { openStore } from './store.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function twoBrowsers() {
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

type Two = Awaited<ReturnType<typeof twoBrowsers>>;

function receive(t: Two, now?: () => number) {
	return t.w.onB(async () => {
		const chatB = await Chat.open({
			userId: ALICE,
			store: t.store,
			module: t.w.module,
			sleep: async () => {}
		});
		try {
			return await receiveLink(t.store, chatB, t.offer, { ...t.io, ...(now ? { now } : {}) });
		} finally {
			await chatB.close();
		}
	});
}

// Requests that change something on the server or put bytes there.
const writes = (w: LinkWorld) =>
	[...w.server.requests, ...w.link.seen]
		.filter((r) => !['GET', 'HEAD'].includes(r.method))
		.map((r) => `${r.method} ${r.url}`);

const withCode = (code: string, over: Record<string, unknown>) =>
	JSON.stringify({ ...JSON.parse(code), ...over });

describe('the public key in the link code is signed by the new device', { timeout: 40_000 }, () => {
	it('is signed with the device key behind k, and the other device takes the code', async () => {
		const t = await twoBrowsers();
		const fields = JSON.parse(t.offer.code) as Record<string, string>;
		expect(Object.keys(fields).sort()).toEqual(['c', 'd', 'g', 'k', 'o', 'p', 'x']);
		const ok = t.w.mod.archive_verify_link_key(
			fromBase64(fields.k),
			fields.d,
			fields.o,
			BigInt(fields.x),
			fromBase64(fields.p),
			fromBase64(fields.g)
		);
		expect(ok).toBe(true);
		const target = await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io));
		expect(target.deviceId).toBe(t.device.deviceId);
		// And the whole link still works.
		await sendLink(t.w.chat, target, { ...t.io, password: 'pw' });
		expect(await receive(t)).toMatchObject({ state: 'done' });
		await t.w.onB(async () => expect(await identitySeed(ALICE)).toEqual(t.w.seed));
	});

	it('refuses a code whose public key was changed, sending nothing', async () => {
		const t = await twoBrowsers();
		const swapped = withCode(t.offer.code, {
			p: toBase64(t.w.mod.archive_new_link_keys().slice(32))
		});
		const before = writes(t.w).length;
		await expect(inspectLinkCode(t.w.chat, swapped, t.io)).rejects.toMatchObject({
			kind: 'bad_signature'
		});
		expect(writes(t.w).length).toBe(before);
		expect(t.w.link.history.size).toBe(0);
		expect(t.w.server.devices.find((d) => d.id === t.device.deviceId)!.state).toBe('pending');
	});

	it('refuses a code with the signature of another device, another origin or another key', async () => {
		const t = await twoBrowsers();
		const fields = JSON.parse(t.offer.code) as Record<string, string>;
		const sign = (
			keypair: Uint8Array,
			id: string,
			origin: string,
			p: string,
			x = Number(fields.x)
		) => toBase64(t.w.mod.archive_sign_link_key(keypair, id, origin, BigInt(x), fromBase64(p)));
		// A key pair the server does not list for the new device: an attacker who made a code of
		// their own around the real device's id and key.
		const attacker = t.w.mod.generate_signature_keypair();
		const other = t.w.mod.generate_signature_keypair();
		const before = writes(t.w).length;
		const forged: Record<string, string | number>[] = [
			{ g: sign(attacker, fields.d, fields.o, fields.p) },
			{ g: sign(other, '9', fields.o, fields.p) },
			{ g: sign(attacker, fields.d, 'https://evil.test', fields.p) },
			{ g: toBase64(new Uint8Array(64)) },
			// A signature of the same device key made for another expiry serves no other code.
			{ x: Number(fields.x) + 1 }
		];
		for (const over of forged)
			await expect(
				inspectLinkCode(t.w.chat, withCode(t.offer.code, over), t.io)
			).rejects.toMatchObject({ kind: 'bad_signature' });
		expect(writes(t.w).length).toBe(before);
		const e = await inspectLinkCode(t.w.chat, withCode(t.offer.code, forged[0]), t.io).catch(
			(x: LinkError) => x
		);
		expect((e as LinkError).message).toContain('nothing was sent');
		expect((e as LinkError).message).not.toMatch(/ [-–—] |[–—]/);
	});

	it('checks the signature again in sendLink, before it seals or certifies anything', async () => {
		const t = await twoBrowsers();
		const target: LinkTarget = await agreeWith(
			t,
			await inspectLinkCode(t.w.chat, t.offer.code, t.io)
		);
		// A caller that built the target by hand, with a public key the signature does not cover.
		const swapped: LinkTarget = {
			...target,
			publicKey: t.w.mod.archive_new_link_keys().slice(32)
		};
		const seal = vi.spyOn(t.w.mod, 'archive_seal_link_to');
		const before = writes(t.w).length;
		await expect(sendLink(t.w.chat, swapped, { ...t.io, password: 'pw' })).rejects.toMatchObject({
			kind: 'bad_signature'
		});
		expect(seal).not.toHaveBeenCalled();
		expect(writes(t.w).length).toBe(before);
		expect(swapped.certified).toBe(false);
	});

	it('refuses a signature when the server lists another key for the device', async () => {
		const t = await twoBrowsers();
		const row = t.w.server.devices.find((d) => d.id === t.device.deviceId)!;
		row.signature_key = toBase64(new Uint8Array(32).fill(1));
		await expect(inspectLinkCode(t.w.chat, t.offer.code, t.io)).rejects.toMatchObject({
			kind: 'key_mismatch'
		});
	});
});

describe('a link after "Remove this device and start over"', { timeout: 40_000 }, () => {
	it('knows a rotation is due, from the directory, before asking for the step up', async () => {
		const w = await linkWorld();
		expect(await rotationIsDue(ALICE)).toBe(false);
		w.server.rotationDue = true;
		expect(await rotationIsDue(ALICE)).toBe(true);
	});

	it('answers the rotation sentence and sends nothing: no upload, no certificate, no record', async () => {
		const t = await twoBrowsers();
		const target = await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io));
		// A removal landed between the comparison and the certificate: the server still refuses.
		t.w.server.rotationDue = true;
		const before = writes(t.w).length;
		const e = await sendLink(t.w.chat, target, { ...t.io, password: 'pw' }).catch(
			(x: DeviceError) => x
		);
		expect(e).toBeInstanceOf(DeviceError);
		expect((e as DeviceError).kind).toBe('rotation_due');
		expect((e as DeviceError).message).toContain('your chat key must change');
		// The only write that left is the refused certificate; nothing was uploaded.
		const sent = writes(t.w).slice(before);
		expect(sent.some((r) => r.includes('/uploads'))).toBe(false);
		expect(sent.some((r) => r.endsWith('/history'))).toBe(false);
		expect(target.blob).toBeNull();
		expect(target.certified).toBe(false);
		expect(t.w.link.blobs.size).toBe(0);
		expect(t.w.server.devices.find((d) => d.id === t.device.deviceId)!.state).toBe('pending');
	});

	it('goes on after the rotation with the same target and uploads once', async () => {
		const t = await twoBrowsers();
		// A device that was removed, which is what makes the rotation due.
		const gone = t.w.server.seedDevice(10 * 86_400_000);
		t.w.server.devices.find((d) => d.id === gone.id)!.state = 'revoked';
		t.w.server.rotationDue = true;
		const target = await inspectLinkCode(t.w.chat, t.offer.code, t.io);
		// The control on the confirm step: rotate here first, with the step up typed; the comparison
		// follows (link_rotation_first.test.ts runs it through B). The world pins the escrow it serves to the first key; a rotation moves it on.
		t.w.server.base.escrow = null;
		const kits: ChangeKit[] = [];
		const store = t.w.store;
		await expect(
			rotateWhenDue(store, {
				userId: ALICE,
				module: t.w.module,
				stepUp: async () => ({ password: 'pw' }),
				showKit: async (kit) => {
					kits.push(kit);
					return true;
				}
			})
		).resolves.toBe('rotated');
		expect(kits).toHaveLength(1);
		expect(t.w.server.rotationDue).toBe(false);

		await agreeWith(t, target);
		await sendLink(t.w.chat, target, { ...t.io, password: 'pw' });
		const uploads = t.w.link.seen.filter((r) => r.method === 'POST' && r.url.endsWith('/uploads'));
		expect(uploads).toHaveLength(1);
		expect(t.w.server.devices.find((d) => d.id === t.device.deviceId)!.state).toBe('active');
		expect(t.w.link.history.get(t.device.deviceId)).toMatchObject({ source: t.w.chat.deviceId });
	});

	it('removing a linked device makes a rotation due, which the directory shows', async () => {
		const t = await twoBrowsers();
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		expect(await rotationIsDue(ALICE)).toBe(false);
		await t.w.onB(async () => startOver(t.store));
		expect(await rotationIsDue(ALICE)).toBe(true);
	});

	it('asks the server for the certificate before it uploads the archive', async () => {
		const t = await twoBrowsers();
		const target = await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io));
		const order: string[] = [];
		t.w.link.before = (method, path) => {
			if (method === 'PUT' && path.endsWith('/certificate')) order.push('certificate');
			if (method === 'POST' && path === '/uploads') order.push('upload');
			if (method === 'PUT' && path.endsWith('/history')) order.push('history');
		};
		await sendLink(t.w.chat, target, { ...t.io, password: 'pw' });
		expect(order).toEqual(['certificate', 'upload', 'history']);
	});

	it('finishes a link cut off after the certificate with one upload, as before', async () => {
		const t = await twoBrowsers();
		const target = await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io));
		let failing = true;
		t.w.link.before = (method, path) => {
			if (failing && method === 'POST' && path === '/uploads') throw new TypeError('offline');
		};
		await expect(sendLink(t.w.chat, target, { ...t.io, password: 'pw' })).rejects.toBeDefined();
		// B is certified and nothing was uploaded: the retry needs no password and uploads once.
		expect(target.certified).toBe(true);
		expect(target.blob).toBeNull();
		failing = false;
		await sendLink(t.w.chat, target, { ...t.io, password: null });
		expect(t.w.link.blobs.size).toBe(1);
		expect(await receive(t)).toMatchObject({ state: 'done' });
	});
});

describe('the sentence of a transfer that cannot be opened', { timeout: 40_000 }, () => {
	it('names the one thing the page can do, starting over, and not a new code', () => {
		for (const kind of ['bad_archive', 'stale'] as const) {
			const sentence = LINK_SENTENCES[kind];
			expect(sentence, kind).toContain('start over');
			expect(sentence, kind).not.toMatch(/new code/i);
			expect(sentence, kind).not.toMatch(/ [-–—] |[–—]/);
		}
	});

	it('ends the wait for exactly those failures, and the page offers the removal for them', () => {
		expect(needsStartOver(new LinkError('bad_archive'))).toBe(true);
		expect(needsStartOver(new LinkError('stale'))).toBe(true);
		for (const kind of ['unreachable', 'refused', 'removed', 'pins'] as const)
			expect(needsStartOver(new LinkError(kind)), kind).toBe(false);
		expect(needsStartOver(new DeviceError('unreachable'))).toBe(false);
		expect(needsStartOver(new Error('x'))).toBe(false);
	});

	it('a transfer B cannot open leaves B with nothing stored and the removal that starts over', async () => {
		const t = await twoBrowsers();
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		const other = { ...t.offer, privateKey: t.w.mod.archive_new_link_keys().slice(0, 32) };
		t.offer.privateKey = other.privateKey;
		const e = await receive(t).catch((x: LinkError) => x);
		expect(needsStartOver(e)).toBe(true);
		await t.w.onB(async () => expect(await identitySeed(ALICE)).toBeNull());
		// The record is spent and the device is active: only the removal gets B anywhere.
		await t.w.onB(async () => {
			await expect(createLinkOffer(t.store, t.io)).rejects.toMatchObject({
				kind: 'already_linked'
			});
			await revokeDevice(t.device.deviceId, { own: true, password: null });
		});
		expect(t.w.server.devices.find((d) => d.id === t.device.deviceId)!.state).toBe('revoked');
	});
});

describe('the history record is written only from the session of the sending device', () => {
	it('answers 403 to a PUT from a session bound to another device, and keeps the record', async () => {
		const t = await twoBrowsers();
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		const held = t.w.link.history.get(t.device.deviceId)!;
		// B's own session names A as the source: it is not A's session.
		const response = await t.w.onB(() =>
			fetch(`/api/v1/devices/${t.device.deviceId}/history`, {
				method: 'PUT',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({ source_device_id: t.w.chat.deviceId, blob: 'f'.repeat(64) + '.bin' })
			})
		);
		expect(response.status).toBe(403);
		expect(t.w.link.history.get(t.device.deviceId)).toEqual(held);
	});
});
