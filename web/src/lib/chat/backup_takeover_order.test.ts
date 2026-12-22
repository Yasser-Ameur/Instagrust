// A takeover never deletes the only copy before the replacement is stored (DESIGN 4.10.9,
// DECISIONS Revision 75): the new backup is sealed and uploaded first; the
// server frees the role (DELETE) only when it is ready to take the PUT, which the server needs
// because it answers 409 to a device that does not hold the role.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { enableBackup, takeOverBackup } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { copyOpensWith } from './backup-test-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

async function twoDevices() {
	const w = await rotatingWorld();
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	const b = await recoveredBrowser(w);
	const take = () =>
		b.with((chat) => takeOverBackup(chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack }));
	return { w, b, take };
}

describe.skipIf(!wasmBuilt)(
	'a takeover keeps the old copy until the new one is stored',
	{ timeout: 60_000 },
	() => {
		it('leaves the only copy where it was when the new backup cannot be uploaded', async () => {
			const { w, take } = await twoDevices();
			const before = { ...w.link.backup! };
			w.link.before = (method, path) => {
				if (method === 'POST' && path === '/uploads') throw new TypeError('offline');
			};
			expect(await take().catch((e) => e)).toBeInstanceOf(Error);
			w.link.before = null;
			expect(w.link.backup).toEqual(before);
		});

		it('uploads the new blob, then frees the role, then registers it', async () => {
			const { w, b, take } = await twoDevices();
			const from = w.link.seen.length;
			await take();
			const calls = w.link.seen
				.slice(from)
				.map((r) => `${r.method} ${r.url.replace(/^\/api\/v1/, '')}`);
			const at = (call: string) => calls.findIndex((c) => c === call);
			expect(at('POST /uploads')).toBeGreaterThanOrEqual(0);
			expect(at('POST /uploads')).toBeLessThan(at('DELETE /me/backup'));
			expect(at('DELETE /me/backup')).toBeLessThan(at('PUT /me/backup'));
			expect(w.link.backup!.device_id).toBe(b.deviceId);
			expect(copyOpensWith(w, w.recoveryKeyText)).toBe(true);
		});

		it('puts the stored blob again when the answer to the first PUT is lost', async () => {
			const { w, b, take } = await twoDevices();
			let lost = false;
			w.link.before = (method, path) => {
				if (method === 'PUT' && path === '/me/backup' && !lost) {
					lost = true;
					throw new TypeError('offline');
				}
			};
			await take();
			expect(lost).toBe(true);
			expect(w.link.backup!.device_id).toBe(b.deviceId);
		});
	}
);
