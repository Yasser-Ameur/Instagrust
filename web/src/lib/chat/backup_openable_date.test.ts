// A date is shown as one the current recovery kit can open only when the copy on the server is
// verified to be this device's last (DESIGN 4.10.9, DECISIONS Revision 75).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { enableBackup, readBackupState } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

async function holder() {
	const w = await rotatingWorld();
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	return w;
}

describe.skipIf(!wasmBuilt)('the date of the last backup', { timeout: 60_000 }, () => {
	it('is openable when the copy is verified as ours', async () => {
		const w = await holder();
		const state = await readBackupState(w.chat);
		expect(state).toMatchObject({ kind: 'mine', replaced: false, unverified: false });
		expect((state as { openableAt: number | null }).openableAt).toEqual(expect.any(Number));
	});

	it('is not openable when the copy on the server is not ours', async () => {
		const w = await holder();
		const name = w.link.backup!.blob;
		w.link.blobs.set(name, new Uint8Array(w.link.blobs.get(name)!.length).fill(7));
		expect(await readBackupState(w.chat)).toMatchObject({ replaced: true, openableAt: null });
	});

	it('is not openable when the copy could not be checked', async () => {
		const w = await holder();
		w.link.before = (method, path) => {
			if (method === 'GET' && path.startsWith('/m/')) throw new TypeError('withheld');
		};
		expect(await readBackupState(w.chat)).toMatchObject({ unverified: true, openableAt: null });
	});
});
