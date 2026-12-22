// The new recovery kit is shown at once after a rotation; the backup upload that follows never
// holds it up (DESIGN 4.10.9, DECISIONS Revision 75).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { enableBackup, startBackupUpkeep } from './backup.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { rotate, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { closeTabs, holdRequest, pause } from './backup-test-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	await closeTabs();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

describe.skipIf(!wasmBuilt)('the kit after a rotation', { timeout: 60_000 }, () => {
	it('is shown while the backup upload is still waiting on the network', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await pause(100); // the first look of the upkeep finds nothing to do
		const held = holdRequest(w, (m, p) => m === 'POST' && p === '/uploads');
		const outcome = await Promise.race([
			rotate(w).then(() => 'kit shown'),
			pause(4_000).then(() => 'waited for the upload')
		]);
		expect(outcome).toBe('kit shown');
		held.release();
		await stop();
	});
});
