// A backup holds the pins inside it (DESIGN 4.10.2 and 4.10.9), never MLS state or a key, and a
// restore loads those pins BEFORE any directory is read, so a new device does not start trusting
// whatever key the server serves (THREAT-MODEL T23, test pins_carried). A restore whose pins
// disagree with a directory stops, says so, and writes no history.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, BOB, closeWorlds } from './chat-world.ts';
import { enableBackup, restoreBackup } from './backup.ts';
import { linkWorld, recoveredBrowser, type LinkWorld } from './link-fakes.ts';
import { fromBase64, toBase64 } from './mls.ts';
import { confirmPin, ownKeyDirectory, readPins } from './pins.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const CARA = '7310000000000003';
const CARA_KEY = toBase64(new Uint8Array(32).fill(5));
const ack = { history: true, attachments: true };

async function backedUp(options: { bobPin?: string } = {}) {
	const w = await linkWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	await w.chat.send(id, 'a message worth keeping');
	await confirmPin(w.store, ownKeyDirectory(CARA, CARA_KEY, 2));
	if (options.bobPin) await confirmPin(w.store, ownKeyDirectory(BOB, options.bobPin, 1));
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	return { w, id };
}

function opened(w: LinkWorld) {
	const salt = fromBase64(w.link.backup!.kdf_salt);
	const blob = w.link.blobs.get(w.link.backup!.blob)!;
	return JSON.parse(
		w.mod.archive_open_backup(w.mod.archive_backup_key(w.escrowKey), salt, blob)
	) as {
		pins: Record<string, { identity_key: string; seq: number }>;
		messages: string[];
	};
}

describe('a backup and its pins', { timeout: 40_000 }, () => {
	it('carries the pins and the history, and no key or state', async () => {
		const { w } = await backedUp();
		const out = opened(w);
		const mine = await readPins(w.store);
		expect(out.pins).toEqual(mine);
		expect(out.pins[CARA]).toEqual({ identity_key: CARA_KEY, seq: 2 });
		// The first line is the counter of the backup, not a message.
		expect(JSON.parse(out.messages[0])).toEqual({
			sn_backup: { counter: 1, epoch: expect.stringMatching(/^[0-9a-f]{32}$/) }
		});
		// The line after it names the version of the archive lines.
		expect(JSON.parse(out.messages[1])).toEqual({ sn_archive: { v: 2 } });
		expect(out.messages.slice(2).map((m) => JSON.parse(m).body.text)).toContain(
			'a message worth keeping'
		);
		const plain = JSON.stringify(out);
		expect(plain).not.toContain(toBase64(w.seed));
		expect(plain).not.toMatch(/"(mls|state|keypair|identity_seed)"/);
	});

	it('loads the pins before it reads any directory, then brings the history', async () => {
		const { w, id } = await backedUp();
		const b = await recoveredBrowser(w);
		const atRead: Record<string, unknown>[] = [];
		w.link.before = async (method, path) => {
			if (method === 'GET' && /^\/users\/\d+\/devices$/.test(path))
				atRead.push(await readPins(b.store));
		};
		const out = await b.with((chat) => restoreBackup(chat, { recoveryKey: w.recoveryKeyText }));
		expect(atRead.length).toBeGreaterThan(0);
		// Every directory read already saw the backup's pins in the store.
		for (const pins of atRead) expect(pins[CARA]).toEqual({ identity_key: CARA_KEY, seq: 2 });
		expect(out.imported).toBeGreaterThan(0);
		const log = await b.with((chat) => chat.readLog(id, 10));
		expect(log.entries.map((e) => e.text)).toContain('a message worth keeping');
		expect(Object.keys(await w.onB(() => readPins(b.store)))).toEqual(
			expect.arrayContaining([ALICE, CARA])
		);
	});

	it('stops and says so when a pin disagrees with what the directory serves', async () => {
		// The backup remembers another key for Bob than the one his directory serves now.
		const wrong = toBase64(new Uint8Array(32).fill(8));
		const { w, id } = await backedUp({ bobPin: wrong });
		const b = await recoveredBrowser(w);
		const e = await b
			.with((chat) => restoreBackup(chat, { recoveryKey: w.recoveryKeyText }))
			.catch((x) => x);
		expect(e).toMatchObject({ kind: 'pins_disagree', users: [BOB] });
		expect(e.message).toMatch(/different chat key/);
		// No history was written, and the pins the backup brought are still the ones held.
		const log = await b.with((chat) => chat.readLog(id, 10));
		expect(log.entries).toEqual([]);
		expect((await w.onB(() => readPins(b.store)))[BOB]).toEqual({ identity_key: wrong, seq: 1 });
	});

	it('stops when the device already holds another pin for a user, and keeps its own', async () => {
		const { w } = await backedUp();
		const b = await recoveredBrowser(w);
		const held = toBase64(new Uint8Array(32).fill(6));
		await w.onB(() => confirmPin(b.store, ownKeyDirectory(CARA, held, 1)));
		const e = await b
			.with((chat) => restoreBackup(chat, { recoveryKey: w.recoveryKeyText, overwrite: true }))
			.catch((x) => x);
		expect(e).toMatchObject({ kind: 'pins_disagree', users: [CARA] });
		expect((await w.onB(() => readPins(b.store)))[CARA]).toEqual({ identity_key: held, seq: 1 });
	});

	it('asks once before restoring over a device that already holds history', async () => {
		const { w } = await backedUp();
		const e = await restoreBackup(w.chat, { recoveryKey: w.recoveryKeyText }).catch((x) => x);
		expect(e).toMatchObject({ kind: 'needs_confirm' });
		await expect(
			restoreBackup(w.chat, { recoveryKey: w.recoveryKeyText, overwrite: true })
		).resolves.toMatchObject({ imported: 0 });
	});

	it('refuses a wrong recovery key and a missing backup with a sentence', async () => {
		const { w } = await backedUp();
		const b = await recoveredBrowser(w);
		const wrong = '1' + w.recoveryKeyText.slice(1);
		await expect(
			b.with((chat) => restoreBackup(chat, { recoveryKey: wrong }))
		).rejects.toMatchObject({ kind: 'wrong_key' });
		w.link.backup = null;
		await expect(
			b.with((chat) => restoreBackup(chat, { recoveryKey: w.recoveryKeyText }))
		).rejects.toMatchObject({ kind: 'none' });
	});
});
