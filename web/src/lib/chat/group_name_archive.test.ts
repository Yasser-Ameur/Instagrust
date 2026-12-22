// A group name survives a restore from backup and a history transfer to a linked device
// (DESIGN 4.10.9, 4.10.11): the archive carries one name record for each named group, the
// receiver keeps it by the same order rule as a received rename, and it shows no rename line. The
// name stays inside the sealed archive: the server sees ciphertext only. An archive of an older
// format still restores, and one of a version this code does not know is refused.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, BOB, CARA, closeWorlds } from './chat-world.ts';
import { enableBackup, restoreBackup } from './backup.ts';
import { Chat } from './conversations.ts';
import { registerDevice } from './device.ts';
import { createLinkOffer, inspectLinkCode, receiveLink, sendLink } from './history.ts';
import { agreeWith } from './link-agree.ts';
import { linkWorld, recoveredBrowser, type LinkWorld } from './link-fakes.ts';
import { fromBase64 } from './mls.ts';
import { openStore } from './store.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const NAME = 'Weekend in Zermatt';
const ack = { history: true, attachments: true };

async function namedWorld() {
	const w = await linkWorld();
	w.hub.addPeer(CARA, 'Cara');
	const { id } = await w.chat.start([BOB, CARA], { [BOB]: 'Bob', [CARA]: 'Cara' }, NAME);
	for (const u of [BOB, CARA]) w.hub.conv(id).members.set(u, 'accepted');
	await w.chat.send(id, 'a line of text');
	return { w, id };
}

type Opened = { pins: unknown; messages: string[] };

// What the backup holds, opened with the recovery key.
function openBackup(w: LinkWorld): Opened {
	const salt = fromBase64(w.link.backup!.kdf_salt);
	const blob = w.link.blobs.get(w.link.backup!.blob)!;
	const key = w.mod.archive_backup_key(w.escrowKey);
	return JSON.parse(w.mod.archive_open_backup(key, salt, blob)) as Opened;
}

// The same backup sealed again from the lines an edit returns: what an archive of another version
// or another writer looks like to the device that restores it.
function reseal(w: LinkWorld, edit: (lines: string[]) => string[]): void {
	const salt = fromBase64(w.link.backup!.kdf_salt);
	const key = w.mod.archive_backup_key(w.escrowKey);
	const old = openBackup(w);
	const sealed = w.mod.archive_seal_backup(
		key,
		salt,
		JSON.stringify(old.pins),
		JSON.stringify(edit(old.messages))
	);
	const name = `resealed-${w.link.blobs.size}.bin`;
	w.link.blobs.set(name, sealed);
	w.link.backup!.blob = name;
}

const isNameLine = (l: string) => l.includes('"group.rename"');
const isMarker = (l: string) => l.includes('"sn_archive"');

// Whether the name is in any request body or any stored blob the fake server saw.
function nameLeaked(w: LinkWorld): boolean {
	const needle = Buffer.from(NAME);
	const inRequest = w.link.seen.some(
		(s) => s.text.includes(NAME) || (s.bytes !== null && Buffer.from(s.bytes).includes(needle))
	);
	const inBlob = [...w.link.blobs.values()].some((b) => Buffer.from(b).includes(needle));
	return inRequest || inBlob;
}

describe('a backup carries the name of a group', { timeout: 60_000 }, () => {
	it('restores the name on a fresh device, with no rename line', async () => {
		const { w, id } = await namedWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const held = await w.chat.rec(id);
		const b = await recoveredBrowser(w);
		await b.with((chat) => restoreBackup(chat, { recoveryKey: w.recoveryKeyText }));
		const rec = await b.with((chat) => chat.rec(id));
		expect(rec).toMatchObject({ name: NAME, nameAt: held.nameAt, nameBy: ALICE });
		const log = await b.with((chat) => chat.readLog(id, 50));
		expect(log.entries.map((e) => e.text)).toContain('a line of text');
		expect(log.entries.filter((e) => e.kind === 'rename')).toEqual([]);
	});

	it('refuses an archive version it does not know and writes nothing', async () => {
		const { w, id } = await namedWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		// The archive names its version, so the line below has one to change.
		expect(openBackup(w).messages.some(isMarker)).toBe(true);
		reseal(w, (lines) =>
			lines.map((l) => (isMarker(l) ? JSON.stringify({ sn_archive: { v: 3 } }) : l))
		);
		const b = await recoveredBrowser(w);
		await expect(
			b.with((chat) => restoreBackup(chat, { recoveryKey: w.recoveryKeyText }))
		).rejects.toMatchObject({ kind: 'unreadable' });
		expect((await b.with((chat) => chat.readLog(id, 50))).entries).toEqual([]);
		expect((await b.with((chat) => chat.rec(id))).name).toBeNull();
	});

	it('keeps the name inside the sealed blob: no request or stored byte shows it', async () => {
		const { w } = await namedWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		// The archive does carry it, so the search below has something to find.
		expect(openBackup(w).messages.some((l) => isNameLine(l) && l.includes(NAME))).toBe(true);
		expect(nameLeaked(w)).toBe(false);
	});

	it('drops a name record whose name breaks the rules and restores the rest', async () => {
		for (const bad of ['x'.repeat(65), 'tab\there', 'line\nbreak', '\u0007bell']) {
			const { w, id } = await namedWorld();
			await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
			// The record is there and well formed until the name is spoiled.
			expect(openBackup(w).messages.some(isNameLine)).toBe(true);
			reseal(w, (lines) =>
				lines.map((l) => {
					if (!isNameLine(l)) return l;
					const o = JSON.parse(l) as { body: { name: string } };
					o.body.name = bad;
					return JSON.stringify(o);
				})
			);
			const b = await recoveredBrowser(w);
			const out = await b.with((chat) => restoreBackup(chat, { recoveryKey: w.recoveryKeyText }));
			expect(out.imported).toBeGreaterThan(0);
			expect((await b.with((chat) => chat.rec(id))).name).toBeNull();
			await closeWorlds();
		}
	});

	it('restores a backup of the old format, text lines only, and no name', async () => {
		const { w, id } = await namedWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		reseal(w, (lines) => lines.filter((l) => !isNameLine(l) && !isMarker(l)));
		const b = await recoveredBrowser(w);
		const out = await b.with((chat) => restoreBackup(chat, { recoveryKey: w.recoveryKeyText }));
		expect(out.imported).toBeGreaterThan(0);
		const log = await b.with((chat) => chat.readLog(id, 50));
		expect(log.entries.map((e) => e.text)).toContain('a line of text');
		expect((await b.with((chat) => chat.rec(id))).name).toBeNull();
	});

	it('keeps a name only when its place is above the one the device holds', async () => {
		const { w, id } = await namedWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const held = await w.chat.rec(id);
		const b = await recoveredBrowser(w);
		await b.with(async (chat) => {
			await chat.update(id, (r) => {
				r.name = 'Newer';
				r.nameAt = held.nameAt + 5;
				r.nameBy = BOB;
			});
			await restoreBackup(chat, { recoveryKey: w.recoveryKeyText, overwrite: true });
		});
		expect(await b.with((chat) => chat.rec(id))).toMatchObject({
			name: 'Newer',
			nameAt: held.nameAt + 5,
			nameBy: BOB
		});
	});
});

describe('a history transfer carries the name of a group', { timeout: 60_000 }, () => {
	// A links a new browser B with a code; B's record and log of the conversation are read while
	// B's chat is open.
	async function linked(w: LinkWorld, id: string) {
		const io = { userId: ALICE, module: w.module, origin: w.origin, sleep: async () => {} };
		const b = await w.onB(async () => {
			const store = await openStore(ALICE);
			const device = await registerDevice(store, { ...io, name: 'Phone B' });
			const offer = await createLinkOffer(store, io);
			return { store, device, offer };
		});
		const target = await agreeWith(
			{ w, io, ...b },
			await inspectLinkCode(w.chat, b.offer.code, io)
		);
		await sendLink(w.chat, target, { ...io, password: 'correct horse' });
		return w.onB(async () => {
			const chatB = await Chat.open({
				userId: ALICE,
				store: b.store,
				module: w.module,
				sleep: async () => {}
			});
			try {
				await receiveLink(b.store, chatB, b.offer, io);
				return { rec: await chatB.rec(id), log: await chatB.readLog(id, 50) };
			} finally {
				await chatB.close();
			}
		});
	}

	it('gives the linked device the name and no rename line', async () => {
		const { w, id } = await namedWorld();
		const held = await w.chat.rec(id);
		const { rec, log } = await linked(w, id);
		expect(rec).toMatchObject({ name: NAME, nameAt: held.nameAt, nameBy: ALICE });
		expect(log.entries.map((e) => e.text)).toContain('a line of text');
		expect(log.entries.filter((e) => e.kind === 'rename')).toEqual([]);
	});

	it('keeps the name inside the sealed archive', async () => {
		const { w, id } = await namedWorld();
		// The device did receive it, so the search below has something to find.
		expect((await linked(w, id)).rec.name).toBe(NAME);
		expect(w.link.blobs.size).toBeGreaterThan(0);
		expect(nameLeaked(w)).toBe(false);
	});
});
