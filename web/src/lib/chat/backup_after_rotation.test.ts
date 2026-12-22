// After an identity rotation the device that keeps the backup seals under the new recovery key, so
// the owner's current kit restores it and the old kit opens nothing made after the rotation
// (DESIGN 4.10.9, THREAT-MODEL T28, DECISIONS Revision 75). The backup calls are the real sn-mls
// module's; the chat around them is the fake one.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { enableBackup, restoreBackup, startBackupUpkeep } from './backup.ts';
import { copyOpensWith } from './backup-test-fakes.ts';
import { recoveredBrowser, rotate, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { fromBase64 } from './mls.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

async function holder() {
	const w = await rotatingWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	await w.chat.send(id, 'a message worth keeping');
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	return { w, id };
}

describe.skipIf(!wasmBuilt)('the backup after an identity rotation', { timeout: 40_000 }, () => {
	it('restores with the current recovery kit after the holder rotated and uploaded again', async () => {
		const { w, id } = await holder();
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		const kit = await rotate(w);
		// The upkeep hears of the rotation and uploads on its own; the held key goes when it stops.
		await vi.waitFor(() => expect(copyOpensWith(w, kit.recoveryKey)).toBe(true), {
			timeout: 8_000
		});
		await stop();
		w.recoveryKeyText = kit.recoveryKey;
		const b2 = await recoveredBrowser(w, 'Phone C');
		const out = await b2.with((chat) => restoreBackup(chat, { recoveryKey: kit.recoveryKey }));
		expect(out.imported).toBeGreaterThan(0);
		const log = await b2.with((chat) => chat.readLog(id, 10));
		expect(log.entries.map((e) => e.text)).toContain('a message worth keeping');
	});

	it('is not opened by the old recovery key after the rotation', async () => {
		const { w } = await holder();
		const oldKey = w.mod.archive_backup_key(w.escrowKey);
		const before = new Set(w.link.blobs.keys());
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		const kit = await rotate(w);
		await vi.waitFor(() => expect(copyOpensWith(w, kit.recoveryKey)).toBe(true), {
			timeout: 8_000
		});
		await stop();
		const after = [...w.link.blobs.keys()].filter((k) => !before.has(k));
		expect(after.length).toBeGreaterThan(0);
		const salt = fromBase64(w.link.backup!.kdf_salt);
		for (const name of after)
			expect(() => w.mod.archive_open_backup(oldKey, salt, w.link.blobs.get(name)!)).toThrow();
		expect(() =>
			w.mod.archive_open_backup(oldKey, salt, w.link.blobs.get(w.link.backup!.blob)!)
		).toThrow();
	});
});
