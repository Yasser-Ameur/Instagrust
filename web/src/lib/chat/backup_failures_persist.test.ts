// The count of failed uploads is kept in the record, so a page that is reloaded between tries still
// reaches three and tells the user (review finding; DESIGN 4.10.9).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, startBackupUpkeep, uploadBackup } from './backup.ts';
import { backupNotice, clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { rotatingWorld, wasmBuilt, type RotatingWorld } from './backup-rotation-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };
const record = async (w: RotatingWorld) =>
	JSON.parse(new TextDecoder().decode((await w.store.get('backup'))!)) as {
		failures?: number;
		lastUploadAt: number;
	};

describe.skipIf(!wasmBuilt)(
	'failed uploads are counted across reloads',
	{ timeout: 60_000 },
	() => {
		it('tells the user at the third failed try even when each try is a new page', async () => {
			const w = await rotatingWorld();
			await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
			w.link.before = (method, path) => {
				if (method === 'PUT' && path === '/me/backup') throw new TypeError('offline');
			};
			// Every try finds the last backup over a day old, so it uploads.
			let t = Date.now();
			for (let page = 1; page <= 3; page++) {
				t += 2 * 86_400_000;
				const stop = startBackupUpkeep(w.chat, { every: 1e9, now: () => t });
				await vi.waitFor(async () => expect((await record(w)).failures).toBe(page));
				await stop();
				if (page < 3) expect(backupNotice(ALICE)).toBeNull();
			}
			expect(backupNotice(ALICE)).toMatchObject({ kind: 'failing' });
			// A backup that goes through clears the count.
			w.link.before = null;
			await uploadBackup(w.chat);
			expect((await record(w)).failures).toBe(0);
		});
	}
);
