// A device linked by code (DESIGN 4.10.9, DECISIONS Revision 65, L1): A certifies B, sends one
// archive that carries the identity seed, the pins and the history, and performs the pending adds.
// B stores nothing until the archive opens with its own private key and its seed is the seed of the
// key the server serves. Together with the archive and backup_carries_pins this is pins_carried.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { identitySeed } from '#lib/identity/store.ts';
import { ALICE, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { registerDevice } from './device.ts';
import {
	ADD_ROUNDS,
	STALLED_AFTER_MS,
	createLinkOffer,
	keepsAsking,
	LinkError,
	inspectLinkCode,
	parseLinkCode,
	receiveLink,
	sendLink,
	startOver
} from './history.ts';
import { agreeWith } from './link-agree.ts';
import { linkWorld, type LinkWorld } from './link-fakes.ts';
import { toBase64 } from './mls.ts';
import { ownKeyDirectory, readPins, confirmPin } from './pins.ts';
import { readDevice, DEVICE, DeviceError } from './device.ts';
import { openStore } from './store.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const CARA_KEY = toBase64(new Uint8Array(32).fill(5));

async function twoBrowsers() {
	const w = await linkWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	await w.chat.send(id, 'hello from the first device');
	await confirmPin(w.store, ownKeyDirectory('7310000000000003', CARA_KEY, 2));
	const io = { userId: ALICE, module: w.module, origin: w.origin, sleep: async () => {} };
	const b = await w.onB(async () => {
		const store = await openStore(ALICE);
		const device = await registerDevice(store, { ...io, name: 'Phone B' });
		const offer = await createLinkOffer(store, io);
		return { store, device, offer };
	});
	return { w, id, io, ...b };
}

async function receive(
	w: LinkWorld,
	b: {
		store: Awaited<ReturnType<typeof openStore>>;
		offer: Awaited<ReturnType<typeof createLinkOffer>>;
	},
	io: { userId: string; module: LinkWorld['module']; origin: string; now?: () => number }
) {
	return w.onB(async () => {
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
}

describe('linking a device by code', { timeout: 40_000 }, () => {
	it('shows a pending device and a code that names it and its key', async () => {
		const t = await twoBrowsers();
		expect(t.offer.deviceId).toBe(t.device.deviceId);
		const row = t.w.server.devices.find((d) => d.id === t.device.deviceId)!;
		expect(row.state).toBe('pending');
		const target = await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io));
		expect(target).toMatchObject({ deviceId: t.device.deviceId, name: 'Phone B' });
	});

	it('certifies B with a step up, sends the seed and the pins, and B ends with both', async () => {
		const t = await twoBrowsers();
		const target = await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io));
		await sendLink(t.w.chat, target, { ...t.io, password: 'correct horse' });

		const row = t.w.server.devices.find((d) => d.id === t.device.deviceId)!;
		expect(row.state).toBe('active');
		const certify = t.w.server.requests.find(
			(r) => r.method === 'PUT' && r.url.endsWith(`/devices/${t.device.deviceId}/certificate`)
		)!;
		expect((certify.body as { password: string }).password).toBe('correct horse');
		expect(t.w.link.history.get(t.device.deviceId)).toMatchObject({ source: t.w.chat.deviceId });

		const out = await receive(t.w, t, t.io);
		expect(out).toMatchObject({ state: 'done' });

		const mine = await readPins(t.w.store);
		await t.w.onB(async () => {
			// The seed, exactly.
			expect(await identitySeed(ALICE)).toEqual(t.w.seed);
			// The pins A held: the contact's, the other contact's and the own key.
			const pins = await readPins(t.store);
			expect(Object.keys(pins).sort()).toEqual(Object.keys(mine).sort());
			expect(pins['7310000000000003']).toEqual({ identity_key: CARA_KEY, seq: 2 });
			expect(pins[ALICE].identity_key).toBe(t.w.server.key);
		});
	});

	it('brings the history, in order, under the same ids', async () => {
		const t = await twoBrowsers();
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		await receive(t.w, t, t.io);
		const theirs = await t.w.onB(async () => {
			const chatB = await Chat.open({ userId: ALICE, store: t.store, module: t.w.module });
			try {
				return (await chatB.readLog(t.id, 10)).entries;
			} finally {
				await chatB.close();
			}
		});
		const mine = (await t.w.chat.readLog(t.id, 10)).entries.filter((e) => e.kind === 'text');
		expect(theirs.map((e) => [e.id, e.text, e.seq, e.own])).toEqual(
			mine.map((e) => [e.id, e.text, e.seq, e.own])
		);
		expect(theirs.length).toBeGreaterThan(0);
	});

	it('performs the pending adds for B once it is certified', async () => {
		const t = await twoBrowsers();
		t.w.hub.adds.push({
			conversation_id: t.id,
			device_id: t.device.deviceId,
			user_id: ALICE,
			readd: false,
			claimed_by: null,
			until: 0
		});
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		expect(t.w.hub.conv(t.id).devices.map((d) => d.device_id)).toContain(t.device.deviceId);
		expect(t.w.hub.adds.filter((a) => a.device_id === t.device.deviceId)).toEqual([]);
	});

	it('refuses to certify a device whose key the server shows differently from the code', async () => {
		const t = await twoBrowsers();
		const row = t.w.server.devices.find((d) => d.id === t.device.deviceId)!;
		row.signature_key = toBase64(new Uint8Array(32).fill(1));
		await expect(inspectLinkCode(t.w.chat, t.offer.code, t.io)).rejects.toMatchObject({
			kind: 'key_mismatch'
		});
		expect(
			t.w.server.requests.some((r) => r.url.includes(`/devices/${t.device.deviceId}/certificate`))
		).toBe(false);
	});

	it('refuses a device that is not pending, one that is gone and the own device', async () => {
		const t = await twoBrowsers();
		const row = t.w.server.devices.find((d) => d.id === t.device.deviceId)!;
		row.state = 'active';
		await expect(inspectLinkCode(t.w.chat, t.offer.code, t.io)).rejects.toMatchObject({
			kind: 'not_pending'
		});
		t.w.server.devices = t.w.server.devices.filter((d) => d !== row);
		await expect(inspectLinkCode(t.w.chat, t.offer.code, t.io)).rejects.toMatchObject({
			kind: 'not_pending'
		});
	});

	it('stores nothing on B when the archive is not sealed to its key', async () => {
		const t = await twoBrowsers();
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		// B holds another private key than the public key of the code A scanned.
		const other = { ...t.offer, privateKey: t.w.mod.archive_new_link_keys().slice(0, 32) };
		await expect(receive(t.w, { store: t.store, offer: other }, t.io)).rejects.toMatchObject({
			kind: 'bad_archive'
		});
		await t.w.onB(async () => {
			expect(await identitySeed(ALICE)).toBeNull();
			expect(await readPins(t.store)).toEqual({});
		});
	});

	it('stores nothing when the seed in the archive is not the seed of the served key', async () => {
		const t = await twoBrowsers();
		const archive = t.w.mod;
		const real = archive.archive_seal_link_to;
		// A hostile or stale sender seals another seed to the right key.
		archive.archive_seal_link_to = (key, target, source, origin, _seed, seq, pins, messages) =>
			real(key, target, source, origin, new Uint8Array(32).fill(3), seq, pins, messages);
		try {
			await sendLink(
				t.w.chat,
				await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
				{
					...t.io,
					password: 'pw'
				}
			);
		} finally {
			archive.archive_seal_link_to = real;
		}
		await expect(receive(t.w, t, t.io)).rejects.toMatchObject({ kind: 'stale' });
		await t.w.onB(async () => {
			expect(await identitySeed(ALICE)).toBeNull();
			expect(await readPins(t.store)).toEqual({});
		});
	});

	it('waits while the record has not come, says the link did not finish after a minute, and goes on', async () => {
		const t = await twoBrowsers();
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		// The record is not there: the upload after the certificate did not arrive.
		const held = t.w.link.history.get(t.device.deviceId)!;
		t.w.link.history.delete(t.device.deviceId);
		expect(await receive(t.w, t, { ...t.io, now: () => 1_000 })).toEqual({
			state: 'waiting',
			stalled: false
		});
		expect(await receive(t.w, t, { ...t.io, now: () => 1_000 + STALLED_AFTER_MS - 1 })).toEqual({
			state: 'waiting',
			stalled: false
		});
		expect(await receive(t.w, t, { ...t.io, now: () => 1_000 + STALLED_AFTER_MS + 1 })).toEqual({
			state: 'waiting',
			stalled: true
		});
		await t.w.onB(async () => {
			expect(await identitySeed(ALICE)).toBeNull();
		});
		// It arrives late: B takes it up, with no new code.
		t.w.link.history.set(t.device.deviceId, held);
		expect(
			await receive(t.w, t, { ...t.io, now: () => 1_000 + STALLED_AFTER_MS + 2 })
		).toMatchObject({ state: 'done' });
		await t.w.onB(async () => {
			expect(await identitySeed(ALICE)).toEqual(t.w.seed);
		});
	});

	it('never says that someone took the transfer, whatever the server answers', async () => {
		const t = await twoBrowsers();
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		t.w.link.history.delete(t.device.deviceId);
		await receive(t.w, t, { ...t.io, now: () => 1_000 });
		const out = await receive(t.w, t, { ...t.io, now: () => 1_000 + 10 * STALLED_AFTER_MS });
		expect(out).toEqual({ state: 'waiting', stalled: true });
	});

	it('does not ask for the record while the device is still pending', async () => {
		const t = await twoBrowsers();
		const before = t.w.server.requests.length;
		expect(await receive(t.w, t, t.io)).toEqual({ state: 'waiting', stalled: false });
		const asked = t.w.server.requests.slice(before).map((r) => `${r.method} ${r.url}`);
		expect(asked.some((u) => u.includes('/history'))).toBe(false);
		expect(asked.some((u) => u.includes('/key-packages'))).toBe(false);
	});

	it('refuses an archive whose chat key sequence is not the served one, though its seed is', async () => {
		const t = await twoBrowsers();
		const archive = t.w.mod;
		const real = archive.archive_seal_link_to;
		archive.archive_seal_link_to = (key, target, source, origin, seed, seq, pins, messages) =>
			real(key, target, source, origin, seed, seq + 1n, pins, messages);
		try {
			await sendLink(
				t.w.chat,
				await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
				{
					...t.io,
					password: 'pw'
				}
			);
		} finally {
			archive.archive_seal_link_to = real;
		}
		await expect(receive(t.w, t, t.io)).rejects.toMatchObject({ kind: 'stale' });
		await t.w.onB(async () => {
			expect(await identitySeed(ALICE)).toBeNull();
		});
	});

	it('keeps the key the server serves as its own pin, whatever the archive says of it', async () => {
		const t = await twoBrowsers();
		const archive = t.w.mod;
		const real = archive.archive_seal_link_to;
		const wrongOwn = JSON.stringify({
			...(await readPins(t.w.store)),
			[ALICE]: { identity_key: toBase64(new Uint8Array(32).fill(8)), seq: 9 }
		});
		archive.archive_seal_link_to = (key, target, source, origin, seed, seq, _pins, messages) =>
			real(key, target, source, origin, seed, seq, wrongOwn, messages);
		try {
			await sendLink(
				t.w.chat,
				await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
				{
					...t.io,
					password: 'pw'
				}
			);
		} finally {
			archive.archive_seal_link_to = real;
		}
		const out = await receive(t.w, t, t.io);
		// The archive's own entry is dropped, so it is no conflict and the history comes with it.
		expect(out).toMatchObject({ state: 'done' });
		expect((out as { imported: number }).imported).toBeGreaterThan(0);
		await t.w.onB(async () => {
			const pins = await readPins(t.store);
			expect(pins[ALICE].identity_key).toBe(t.w.server.key);
		});
	});

	it('opens nothing for a thief holding the record and everything the code shows', async () => {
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
		const record = t.w.link.blobs.get(held.blob)!;
		const code = JSON.parse(t.offer.code) as Record<string, string | number>;
		const payload = parseLinkCode(t.offer.code, { origin: t.w.origin, now: () => Date.now() });
		// Every value a photograph of the code gives, as a candidate private key.
		const candidates = [
			payload.publicKey,
			new Uint8Array(32),
			new Uint8Array(Buffer.from(String(code.k), 'base64')),
			new TextEncoder().encode(String(code.d).padEnd(32, '0')),
			new TextEncoder().encode(String(code.o).padEnd(32, '0')).slice(0, 32)
		];
		for (const candidate of candidates)
			expect(() =>
				t.w.mod.archive_open_link_with(
					candidate,
					t.device.deviceId,
					held.source,
					t.w.origin,
					record
				)
			).toThrow();
		// The seed and the history are in no readable form in the record.
		expect(Buffer.from(record).includes(Buffer.from(t.w.seed))).toBe(false);
		expect(Buffer.from(record).includes(Buffer.from('hello from the first device'))).toBe(false);
		// And the right key opens it only for the devices and the site it was sealed for.
		const own = t.offer.privateKey;
		expect(() =>
			t.w.mod.archive_open_link_with(own, t.device.deviceId, '1', t.w.origin, record)
		).toThrow();
		expect(() =>
			t.w.mod.archive_open_link_with(
				own,
				t.device.deviceId,
				held.source,
				'https://evil.test',
				record
			)
		).toThrow();
		expect(() =>
			t.w.mod.archive_open_link_with(own, t.device.deviceId, held.source, t.w.origin, record)
		).not.toThrow();
	});

	it('gives the record only to the session of the new device', async () => {
		const t = await twoBrowsers();
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		// A's own session, which holds no device bound to B, is told what an unknown device is told.
		const stolen = await fetch(`/api/v1/devices/${t.device.deviceId}/history`);
		expect(stolen.status).toBe(404);
		expect(t.w.link.history.has(t.device.deviceId)).toBe(true);
		expect(await receive(t.w, t, t.io)).toMatchObject({ state: 'done' });
		expect(t.w.link.history.has(t.device.deviceId)).toBe(false);
	});

	it('finishes the same link after the upload of the record failed, with no new code', async () => {
		const t = await twoBrowsers();
		const target = await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io));
		let failing = true;
		t.w.link.before = (method, path) => {
			if (failing && method === 'PUT' && path === `/devices/${t.device.deviceId}/history`)
				throw new TypeError('Failed to fetch');
		};
		await expect(sendLink(t.w.chat, target, { ...t.io, password: 'pw' })).rejects.toBeDefined();
		// B was certified and the archive is up, but no record exists.
		expect(target.certified).toBe(true);
		expect(target.blob).not.toBeNull();
		expect(t.w.server.devices.find((d) => d.id === t.device.deviceId)!.state).toBe('active');
		expect(t.w.link.history.has(t.device.deviceId)).toBe(false);
		const uploads = () =>
			t.w.link.seen.filter((r) => r.method === 'POST' && r.url.endsWith('/uploads')).length;
		const certificates = () =>
			t.w.server.requests.filter((r) => r.url.endsWith(`/devices/${t.device.deviceId}/certificate`))
				.length;
		const [up, cert] = [uploads(), certificates()];

		// B waits and says nothing false.
		expect(await receive(t.w, t, { ...t.io, now: () => 5 })).toEqual({
			state: 'waiting',
			stalled: false
		});

		// The retry is for the same target: no password, no second certificate, no second upload.
		failing = false;
		await sendLink(t.w.chat, target, { ...t.io, password: null });
		expect(uploads()).toBe(up);
		expect(certificates()).toBe(cert);
		expect(await receive(t.w, t, t.io)).toMatchObject({ state: 'done' });
		await t.w.onB(async () => {
			expect(await identitySeed(ALICE)).toEqual(t.w.seed);
		});
	});

	it('shows no new code on a reload of a device that was confirmed and holds no key', async () => {
		const t = await twoBrowsers();
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		await t.w.onB(async () => {
			await expect(createLinkOffer(t.store, t.io)).rejects.toMatchObject({
				kind: 'already_linked'
			});
		});
	});

	it('removes the unfinished device and its keys, which the next sign in starts over from', async () => {
		const t = await twoBrowsers();
		await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw'
			}
		);
		await t.w.onB(async () => {
			expect(await readDevice(t.store)).not.toBeNull();
			await startOver(t.store);
			expect(await t.store.get(DEVICE)).toBeNull();
		});
		const row = t.w.server.devices.find((d) => d.id === t.device.deviceId)!;
		expect(row.state).toBe('revoked');
		const removal = t.w.server.requests.find(
			(r) => r.method === 'DELETE' && r.url.endsWith(`/me/devices/${t.device.deviceId}`)
		)!;
		expect(removal).toBeDefined();
	});

	it('asks for the pending adds a fixed number of rounds and then says they are still waiting', async () => {
		const t = await twoBrowsers();
		t.w.hub.adds.push({
			conversation_id: t.id,
			device_id: t.device.deviceId,
			user_id: ALICE,
			readd: false,
			claimed_by: null,
			until: 0
		});
		// The adds never complete: the claim step does nothing.
		vi.spyOn(t.w.chat, 'pendingAdds').mockResolvedValue(undefined);
		const asks = () =>
			t.w.hub.requests.filter(
				(r) => r.method === 'GET' && r.path.endsWith(`/devices/${t.w.chat.deviceId}/pending-adds`)
			).length;
		const before = asks();
		const waits: number[] = [];
		const out = await sendLink(
			t.w.chat,
			await agreeWith(t, await inspectLinkCode(t.w.chat, t.offer.code, t.io)),
			{
				...t.io,
				password: 'pw',
				sleep: async (ms) => void waits.push(ms)
			}
		);
		expect(out.adds).toBe('waiting');
		const asked = asks() - before;
		expect(ADD_ROUNDS).toBe(6);
		expect(asked).toBe(ADD_ROUNDS);
		expect(waits).toEqual(Array(ADD_ROUNDS).fill(3000));
	});

	it('goes on asking after a request that did not get through and stops after a bad archive', () => {
		expect(keepsAsking(new LinkError('unreachable'))).toBe(true);
		expect(keepsAsking(new DeviceError('unreachable'))).toBe(true);
		expect(keepsAsking(new DeviceError('rate'))).toBe(true);
		expect(keepsAsking(new LinkError('bad_archive'))).toBe(false);
		expect(keepsAsking(new LinkError('stale'))).toBe(false);
		expect(keepsAsking(new LinkError('removed'))).toBe(false);
		expect(keepsAsking(new Error('x'))).toBe(false);
	});
});
