// The rotation flow runs on the device page, where the chat and the backup upkeep are not running.
// The backup still follows it from the rotation flow itself: the rekey and the upload need no
// upkeep, the kit does not wait for them, and the held recovery key is wiped as soon as it was
// used, or at once when this browser keeps no backup (DECISIONS Revision 75).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { enableBackup, readBackupState } from './backup.ts';
import { backupNotice, clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit, rotationHeld } from './backup_rotation.svelte.ts';
import { rotate, rotatingWorld, wasmBuilt, type RotatingWorld } from './backup-rotation-fakes.ts';
import { copyOpensWith, holdRequest, pause } from './backup-test-fakes.ts';

afterEach(async () => {
	// The chat the rotation flow opened closes in the background: let it end before the world does.
	await pause(300);
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

// The device page opens its own chat over the same store, as a page with no controller would.
const devicePage = (w: RotatingWorld) => ({
	deviceId: w.chat.deviceId,
	openChat: () =>
		Chat.open({ userId: ALICE, store: w.store, module: w.module, sleep: async () => {} })
});

describe.skipIf(!wasmBuilt)('a rotation with no upkeep running', { timeout: 60_000 }, () => {
	it('seals the backup under the new key from the rotation flow, and wipes the held key', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const kit = await rotate(w, devicePage(w));
		await vi.waitFor(() => expect(copyOpensWith(w, kit.recoveryKey)).toBe(true), {
			timeout: 8_000
		});
		expect(rotationHeld(ALICE)).toBe(false);
		expect(backupNotice(ALICE)).toBeNull();
		// A reload finds the backup current, not paused.
		await vi.waitFor(
			async () =>
				expect(await readBackupState(w.chat)).toMatchObject({ stale: false, replaced: false }),
			{ timeout: 8_000 }
		);
	});

	it('shows the kit while that upload is still waiting on the network', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const held = holdRequest(w, (m, p) => m === 'POST' && p === '/uploads');
		const outcome = await Promise.race([
			rotate(w, devicePage(w)).then(() => 'kit shown'),
			pause(4_000).then(() => 'waited for the upload')
		]);
		expect(outcome).toBe('kit shown');
		held.release();
		// The upload goes on after the kit was shown: let it end before the world closes.
		await vi.waitFor(() => expect(rotationHeld(ALICE)).toBe(false), { timeout: 8_000 });
		await pause(100);
	});

	it('does not keep the new recovery key when this browser keeps no backup', async () => {
		const w = await rotatingWorld();
		await rotate(w, devicePage(w));
		await vi.waitFor(() => expect(rotationHeld(ALICE)).toBe(false), { timeout: 4_000 });
	});
});
