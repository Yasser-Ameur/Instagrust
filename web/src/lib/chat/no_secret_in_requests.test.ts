// The identity seed, the recovery key and the private key of a link never leave this browser in clear: not in
// a URL, a header, a body or an uploaded blob, not in the console, not in localStorage, and the
// key the backup device keeps is not on disk in clear either (DECISIONS Revision 65, B3).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, restoreBackup } from './backup.ts';
import { Chat } from './conversations.ts';
import { registerDevice } from './device.ts';
import { createLinkOffer, inspectLinkCode, receiveLink, sendLink } from './history.ts';
import { agreeWith } from './link-agree.ts';
import { linkWorld, rawBytes, recoveredBrowser } from './link-fakes.ts';
import { toBase64 } from './mls.ts';
import { openStore } from './store.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

const ack = { history: true, attachments: true };

function watch() {
	const lines: string[] = [];
	for (const name of ['log', 'info', 'warn', 'error', 'debug'] as const)
		vi.spyOn(console, name).mockImplementation((...args: unknown[]) => {
			lines.push(args.map((a) => (a instanceof Error ? a.message : String(a))).join(' '));
		});
	const local: string[] = [];
	vi.stubGlobal('localStorage', {
		setItem: (k: string, v: string) => local.push(k + '=' + v),
		getItem: () => null,
		removeItem: () => {},
		clear: () => {},
		key: () => null,
		length: 0
	});
	return { lines, local };
}

const forms = (bytes: Uint8Array) => [
	toBase64(bytes),
	Buffer.from(bytes).toString('hex'),
	Buffer.from(bytes).toString('base64url'),
	Buffer.from(bytes).toString('latin1')
];

describe('secrets stay on the device', { timeout: 60_000 }, () => {
	it('keeps the seed, the recovery key and the link private key out of every request and log', async () => {
		const seen = watch();
		const w = await linkWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		await w.chat.send(id, 'hello');
		const io = { userId: ALICE, module: w.module, origin: w.origin };

		// Link a device.
		const b = await w.onB(async () => {
			const store = await openStore(ALICE);
			await registerDevice(store, { ...io, name: 'Phone B' });
			return { store, offer: await createLinkOffer(store, io) };
		});
		// The offer's own copy is zeroed once the archive is open.
		const linkPrivate = new Uint8Array(b.offer.privateKey);
		await sendLink(
			w.chat,
			await agreeWith({ w, offer: b.offer, io }, await inspectLinkCode(w.chat, b.offer.code, io)),
			{ ...io, password: 'pw' }
		);
		await w.onB(async () => {
			const chatB = await Chat.open({ userId: ALICE, store: b.store, module: w.module });
			await receiveLink(b.store, chatB, b.offer, io);
			await chatB.close();
		});

		// Back up, then restore on a browser that has only the recovery key.
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const c = await recoveredBrowser(w, 'Phone C');
		await c.with((chat) =>
			restoreBackup(chat, { recoveryKey: w.recoveryKeyText, overwrite: true })
		);

		const sent = w.link.everything();
		const keyBytes = w.escrowKey;
		const secrets: [string, string[]][] = [
			['the identity seed', forms(w.seed)],
			['the recovery key bytes', forms(keyBytes)],
			['the recovery key as typed', [w.recoveryKeyText, w.recoveryKeyText.toLowerCase()]],
			['the link private key', forms(linkPrivate)]
		];
		const everywhere = [sent, ...seen.lines, ...seen.local, JSON.stringify(w.server.requests)].join(
			'\n'
		);
		for (const [name, shapes] of secrets)
			for (const shape of shapes)
				expect(everywhere.includes(shape), `${name}: ${shape}`).toBe(false);

		// The code that A scanned holds the public key only: the private key is in no code and no request.
		expect(b.offer.code).not.toContain(toBase64(linkPrivate));
		expect(sent.includes(toBase64(linkPrivate))).toBe(false);
		expect(linkPrivate.some((byte) => byte !== 0)).toBe(true);
		// Uploads happened, so the search above looked at real ciphertext.
		expect(
			w.link.seen.filter((r) => r.method === 'PUT' && r.url.includes('/uploads/')).length
		).toBeGreaterThan(1);
		expect(seen.local).toEqual([]);

		// On disk, the recovery key and the seed are in no record, sealed or not.
		for (const idb of [w.idbA, w.idbB]) {
			const raw = rawBytes(idb);
			for (const shape of [w.recoveryKeyText, ...forms(keyBytes), ...forms(w.seed)])
				expect(raw.includes(Buffer.from(shape, 'latin1')), shape).toBe(false);
		}
	});
});
