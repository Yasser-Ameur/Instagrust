// DESIGN 4.10.9, the backup rules: a first backup or a takeover that
// replaces a copy sealed under an earlier recovery key, as the first device certified after a reset
// does, says so: the earlier backup could not be kept, and a new one was made.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, takeOverBackup } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { BACKUP_TEXT } from '../../routes/(app)/settings/backup/words.ts';
import { rotatingWorld, rotate, recoveredBrowser, wasmBuilt } from './backup-rotation-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

describe.skipIf(!wasmBuilt)('an earlier backup that could not be kept', { timeout: 60_000 }, () => {
	it('is told when a takeover replaces a copy sealed under an earlier recovery key', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const b = await recoveredBrowser(w);
		const kit = await w.onB(() => rotate(w, { deviceId: b.deviceId }));
		forgetRotationKit();
		const out = await takeOverBackup(w.chat, { recoveryKey: kit.recoveryKey, acknowledged: ack });
		expect(out).toEqual({ replacedEarlier: true });
		expect(BACKUP_TEXT.replacedEarlier).toBe(
			'Your earlier backup was sealed under your old recovery key and could not be kept. A new backup was made.'
		);
	});

	it('is not told when there was no earlier copy, or it was sealed under the current key', async () => {
		const w = await rotatingWorld();
		expect(
			await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack })
		).toEqual({ replacedEarlier: false });
		expect(
			await takeOverBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack })
		).toEqual({ replacedEarlier: false });
		expect(ALICE).toBeTruthy();
	});
});
