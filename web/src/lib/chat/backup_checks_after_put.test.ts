// After its PUT an upload reads the escrow again. A rotation that landed while the backup was on
// its way means the copy just stored is not the last the current kit can open: it is not recorded
// as such, and the backup is made again under the new key or the pause is raised at once
// (DESIGN 4.10.9, DECISIONS Revision 75; THREAT-MODEL T28).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, readBackupState, uploadBackup } from './backup.ts';
import { backupNotice, clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import {
	recoveredBrowser,
	rotate,
	rotatingWorld,
	wasmBuilt,
	type RotatingWorld
} from './backup-rotation-fakes.ts';
import { closeTabs, copyOpensWith, holdRequest, isBackupPut } from './backup-test-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	await closeTabs();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };
const record = async (w: RotatingWorld) =>
	JSON.parse(new TextDecoder().decode((await w.store.get('backup'))!)) as {
		seq: number;
		lastUploadAt: number | null;
		lastSalt: string | null;
	};

// Holds the first read of the escrow that follows the upload's own PUT.
function holdAfterPut(w: RotatingWorld) {
	let putSeen = false;
	return holdRequest(w, (method, path) => {
		if (isBackupPut(method, path)) putSeen = true;
		return putSeen && method === 'GET' && path === '/me/identity/escrow';
	});
}

describe.skipIf(!wasmBuilt)(
	'the escrow read again after a backup was stored',
	{ timeout: 60_000 },
	() => {
		it('raises the pause at once when another device rotated meanwhile, and records nothing', async () => {
			const w = await rotatingWorld();
			await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
			const b = await recoveredBrowser(w);
			const before = await record(w);
			const held = holdAfterPut(w);
			const now = uploadBackup(w.chat).catch((e) => e);
			const reached = await Promise.race([
				held.hit.then(() => 'read again'),
				now.then(() => 'done')
			]);
			expect(reached).toBe('read again');
			await w.onB(() => rotate(w, { deviceId: b.deviceId }));
			forgetRotationKit();
			held.release();
			expect(await now).toMatchObject({ kind: 'stale_key' });
			expect(backupNotice(ALICE)).toMatchObject({ kind: 'stale_key' });
			const after = await record(w);
			expect(after.lastUploadAt).toBe(before.lastUploadAt);
			expect(after.lastSalt).toBe(before.lastSalt);
			expect(await readBackupState(w.chat)).toMatchObject({ stale: true, openableAt: null });
		});

		it('makes the backup again under the new key when this page made the rotation', async () => {
			const w = await rotatingWorld();
			await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
			const held = holdAfterPut(w);
			const now = uploadBackup(w.chat).catch((e) => e);
			const reached = await Promise.race([
				held.hit.then(() => 'read again'),
				now.then(() => 'done')
			]);
			expect(reached).toBe('read again');
			const kit = await rotate(w);
			held.release();
			await now;
			expect(copyOpensWith(w, kit.recoveryKey)).toBe(true);
			expect(backupNotice(ALICE)).toBeNull();
		});
	}
);
