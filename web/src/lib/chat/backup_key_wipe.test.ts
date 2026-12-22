// The held recovery key of a rotation is wiped whenever the rekey did not happen, at sign out on
// every path (the sign out effect of backup_notice.svelte.ts runs only in the browser build of
// Svelte, so it is not run here), and no export other code can import hands it out (DESIGN 4.10.9, THREAT-MODEL T28,
// DECISIONS Revision 75).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { enableBackup } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import * as rotation from './backup_rotation.svelte.ts';
import { rotate, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	rotation.forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

describe('the held key of a rotation', () => {
	it('has no reader any module can import, and the single claim is taken', () => {
		expect('rotationKitFor' in rotation).toBe(false);
		expect(rotation.claimKitReader()).toBeNull();
	});
});

describe.skipIf(!wasmBuilt)('on the device page path', { timeout: 60_000 }, () => {
	it('is wiped when the rekey did not happen because the escrow could not be read', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		let shown = false;
		w.link.before = (_method, path) => {
			if (shown && path === '/me/identity/escrow') throw new TypeError('offline');
		};
		await rotate(w, {
			onKit: () => (shown = true),
			deviceId: w.chat.deviceId,
			openChat: () =>
				Chat.open({ userId: ALICE, store: w.store, module: w.module, sleep: async () => {} })
		});
		await vi.waitFor(() => expect(rotation.rotationHeld(ALICE)).toBe(false), { timeout: 5_000 });
	});
});
