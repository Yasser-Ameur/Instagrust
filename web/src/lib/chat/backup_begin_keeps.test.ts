// Turning backups on forgets the record only when no PUT was accepted (DESIGN 4.10.9, DECISIONS
// Revision 75): a copy the server holds for this device is never left
// without its record, and a rotation on another device during the enable ends with the old key
// named to the user.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { BackupError, enableBackup, readBackupState } from './backup.ts';
import { backupNotice, clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { closeTabs, holdRequest, isBackupPut } from './backup-test-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	await closeTabs();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

describe.skipIf(!wasmBuilt)('an enable that fails after the PUT', { timeout: 60_000 }, () => {
	it('keeps the record when the escrow cannot be read after the PUT was accepted, and says failing', async () => {
		const w = await rotatingWorld();
		let put = false;
		w.link.before = (method, path) => {
			if (isBackupPut(method, path)) put = true;
			if (put && path === '/me/identity/escrow') throw new TypeError('offline');
		};
		const failure = await enableBackup(w.chat, {
			recoveryKey: w.recoveryKeyText,
			acknowledged: ack
		}).catch((e) => e);
		expect(failure).toBeInstanceOf(Error);
		expect(w.link.backup?.device_id).toBe(w.chat.deviceId);
		expect(await w.store.get('backup')).not.toBeNull();
		expect(backupNotice(ALICE)).toMatchObject({ kind: 'failing' });
		w.link.before = null;
		expect(await readBackupState(w.chat)).toMatchObject({ kind: 'mine' });
	});

	it('keeps the record and names the old key when a rotation on another device lands during the PUT', async () => {
		const w = await rotatingWorld();
		const held = holdRequest(w, isBackupPut);
		const enabling = enableBackup(w.chat, {
			recoveryKey: w.recoveryKeyText,
			acknowledged: ack
		}).catch((e) => e);
		await held.hit;
		w.server.base.seq += 1;
		held.release();
		const failure = (await enabling) as BackupError;
		expect(failure).toBeInstanceOf(BackupError);
		expect(failure.kind).toBe('stale_key');
		expect(w.link.backup?.device_id).toBe(w.chat.deviceId);
		expect(await w.store.get('backup')).not.toBeNull();
		expect(backupNotice(ALICE)).toMatchObject({ kind: 'stale_key' });
		expect(await readBackupState(w.chat)).toMatchObject({ kind: 'mine', stale: true });
	});

	it('still forgets the record when nothing reached the server', async () => {
		const w = await rotatingWorld();
		w.link.before = (method, path) => {
			if (isBackupPut(method, path)) throw new TypeError('offline');
		};
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack }).catch(
			() => null
		);
		expect(await w.store.get('backup')).toBeNull();
		expect(w.link.backup).toBeNull();
	});
});
