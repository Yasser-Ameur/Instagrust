// The open backup page learns when the backup changes by itself (an upkeep resumes or replaces a
// copy, a notice is raised or cleared): a counter moves each time, and only when something changed.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, uploadBackup } from './backup.ts';
import { backupChanged, clearBackupNotice, setBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

describe('the change counter', () => {
	it('moves when a notice is raised or cleared, and not when nothing changed', () => {
		const start = backupChanged();
		setBackupNotice(ALICE, 'failing');
		expect(backupChanged()).toBe(start + 1);
		setBackupNotice(ALICE, 'failing');
		expect(backupChanged()).toBe(start + 1);
		clearBackupNotice(ALICE);
		expect(backupChanged()).toBe(start + 2);
		clearBackupNotice(ALICE);
		expect(backupChanged()).toBe(start + 2);
	});
});

describe.skipIf(!wasmBuilt)('the change counter and uploads', { timeout: 60_000 }, () => {
	it('moves when a backup was stored, with no notice involved', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, {
			recoveryKey: w.recoveryKeyText,
			acknowledged: { history: true, attachments: true }
		});
		const before = backupChanged();
		await uploadBackup(w.chat);
		expect(backupChanged()).toBeGreaterThan(before);
	});
});
