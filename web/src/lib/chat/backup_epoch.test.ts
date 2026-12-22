// A copy made under the same recovery kit before a new enable or takeover is not ours, though its
// counter is higher: every enable and takeover starts an epoch, a random 16 byte id sealed inside
// the copy and kept in the record, and a copy opens as ours only under the same epoch (DESIGN
// 4.10.9, THREAT-MODEL T28, DECISIONS Revision 75).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import {
	disableBackup,
	enableBackup,
	readBackupState,
	takeOverBackup,
	uploadBackup
} from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };
const options = (w: { recoveryKeyText: string }) => ({
	recoveryKey: w.recoveryKeyText,
	acknowledged: ack
});

describe.skipIf(!wasmBuilt)(
	'an epoch tells this enable from an older one',
	{ timeout: 60_000 },
	() => {
		it('does not take a pre enable copy with a higher counter for ours', async () => {
			const w = await rotatingWorld();
			await enableBackup(w.chat, options(w));
			await uploadBackup(w.chat);
			await uploadBackup(w.chat);
			const old = { ...w.link.backup! };
			await disableBackup(w.chat);
			await enableBackup(w.chat, options(w));
			expect(await readBackupState(w.chat)).toMatchObject({ replaced: false });
			w.link.backup = { ...old };
			expect(await readBackupState(w.chat)).toMatchObject({ kind: 'mine', replaced: true });
		});

		it('does not take the old holder copy for ours after a takeover', async () => {
			const w = await rotatingWorld();
			await enableBackup(w.chat, options(w));
			await uploadBackup(w.chat);
			await uploadBackup(w.chat);
			const old = { ...w.link.backup! };
			const b = await recoveredBrowser(w);
			await b.with((chat) => takeOverBackup(chat, options(w)));
			w.link.backup = { ...old, device_id: b.deviceId };
			expect(await b.with((chat) => readBackupState(chat))).toMatchObject({
				kind: 'mine',
				replaced: true
			});
		});

		it('keeps one epoch across the uploads of one enable', async () => {
			const w = await rotatingWorld();
			await enableBackup(w.chat, options(w));
			const first = JSON.parse(new TextDecoder().decode((await w.store.get('backup'))!)).epoch;
			await uploadBackup(w.chat);
			const second = JSON.parse(new TextDecoder().decode((await w.store.get('backup'))!)).epoch;
			expect(first).toMatch(/^[0-9a-f]{32}$/);
			expect(second).toBe(first);
		});
	}
);
