// The recovery key a rotation hands to the backup is held in memory only, for as short a time as
// it is needed: wiped right after a successful rekey, when the upkeep stops, when the chat closes
// at sign out, and by a timer at expiry (DESIGN 4.10.9, THREAT-MODEL T28, DECISIONS Revision 75).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, resumeBackup, startBackupUpkeep } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit, rotationKit, rotationHeld } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotate, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { copyOpensWith, pause } from './backup-test-fakes.ts';

afterEach(async () => {
	vi.useRealTimers();
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

describe('the held recovery key expires on a timer', () => {
	it('is gone ten minutes after the rotation even if nothing asks for it', async () => {
		// Only the timers are faked: the clock a lazy check would read does not move.
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		await rotationKit(ALICE, 'KEY');
		expect(rotationHeld(ALICE)).toBe(true);
		await vi.advanceTimersByTimeAsync(10 * 60_000 + 1);
		expect(rotationHeld(ALICE)).toBe(false);
	});

	it('is not held for another user', async () => {
		await rotationKit(ALICE, 'KEY');
		expect(rotationHeld('7310000000000009')).toBe(false);
	});
});

describe.skipIf(!wasmBuilt)('the held recovery key is wiped', { timeout: 60_000 }, () => {
	async function holder() {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		return w;
	}

	it('right after the backup key was made from it', async () => {
		const w = await holder();
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await pause(100);
		const kit = await rotate(w);
		await vi.waitFor(() => expect(copyOpensWith(w, kit.recoveryKey)).toBe(true), {
			timeout: 8_000
		});
		expect(rotationHeld(ALICE)).toBe(false);
		await stop();
	});

	it('right after a resume used the key the user typed', async () => {
		const w = await holder();
		const b = await recoveredBrowser(w);
		const kit = await w.onB(() => rotate(w, { deviceId: b.deviceId }));
		await rotationKit(ALICE, kit.recoveryKey);
		await resumeBackup(w.chat, { recoveryKey: kit.recoveryKey });
		expect(rotationHeld(ALICE)).toBe(false);
	});

	it('when the upkeep stops', async () => {
		const w = await holder();
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await rotationKit(ALICE, 'KEY');
		await stop();
		expect(rotationHeld(ALICE)).toBe(false);
	});

	it('when the chat closes, as it does at sign out', async () => {
		const w = await holder();
		startBackupUpkeep(w.chat, { every: 1e9 });
		await rotationKit(ALICE, 'KEY');
		await w.chat.close();
		expect(rotationHeld(ALICE)).toBe(false);
	});
});
