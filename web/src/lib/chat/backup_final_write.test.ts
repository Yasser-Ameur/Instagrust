// The record is written after an upload only if it still holds the key and the identity sequence
// the upload was sealed with, with no Web Locks to order the tabs (DESIGN 4.10.9, DECISIONS
// Revision 75). Removing that check left every other test green.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { enableBackup, readBackupState, resumeBackup, uploadBackup } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotate, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { closeTabs, secondTab } from './backup-test-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	await closeTabs();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

describe.skipIf(!wasmBuilt)('the final write of an upload', { timeout: 60_000 }, () => {
	it('does not record an upload over the record another tab rekeyed after the escrow was read', async () => {
		// This browser has no Web Locks: only the conditional write orders the tabs.
		vi.stubGlobal('navigator', {});
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const b = await recoveredBrowser(w);
		const tab2 = await secondTab(w);
		// The write of the record waits, after the escrow was read: the rotation and the other tab's
		// rekey land between that read and the write.
		let putSeen = false;
		let writes = 0;
		let armed = true;
		let release!: () => void;
		const open = new Promise<void>((r) => (release = r));
		let reached!: () => void;
		const hit = new Promise<void>((r) => (reached = r));
		w.link.before = (method, path) => {
			if (method === 'PUT' && path === '/me/backup') putSeen = true;
		};
		const write = w.store.putIf.bind(w.store);
		w.store.putIf = async (name, bytes, version) => {
			if (armed && putSeen && name === 'backup' && ++writes === 2) {
				armed = false;
				reached();
				await open;
			}
			return write(name, bytes, version);
		};
		const first = uploadBackup(w.chat).catch((e) => e);
		await hit;
		const kit = await w.onB(() => rotate(w, { deviceId: b.deviceId }));
		forgetRotationKit();
		await resumeBackup(tab2, { recoveryKey: kit.recoveryKey });
		release();
		await first;
		const record = JSON.parse(new TextDecoder().decode((await w.store.get('backup'))!));
		expect(record.seq).toBe(2);
		expect(record.lastSalt).toBe(w.link.backup!.kdf_salt);
		expect(await readBackupState(w.chat)).toMatchObject({ stale: false, replaced: false });
	});
});
