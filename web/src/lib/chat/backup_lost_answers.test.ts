// When the server applied the takeover PUT and every
// answer was lost, the server copy is the one this device made. The page must not call it the
// backup of an earlier recovery key.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { enableBackup, readBackupState, takeOverBackup } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { closeTabs } from './backup-test-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	await closeTabs();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

describe.skipIf(!wasmBuilt)(
	'answers lost after the server applied the PUT',
	{ timeout: 60_000 },
	() => {
		it('does not say the copy was sealed under an earlier recovery key', async () => {
			const w = await rotatingWorld();
			await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
			const b = await recoveredBrowser(w);
			const prior = globalThis.fetch;
			vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
				const answer = await prior(input, init);
				if (init?.method === 'PUT' && String(input).endsWith('/me/backup'))
					throw new TypeError('the answer was lost');
				return answer;
			});
			await b
				.with((chat) =>
					takeOverBackup(chat, {
						recoveryKey: w.recoveryKeyText,
						acknowledged: ack,
						password: null
					})
				)
				.catch(() => null);
			expect(w.link.backup!.device_id).toBe(b.deviceId);
			const state = await b.with((chat) => readBackupState(chat));
			expect(state).toMatchObject({
				kind: 'mine',
				olderCopy: false,
				replaced: false,
				stale: false
			});
		});
	}
);
