// What the backup settings page reads must be true (DESIGN 4.10.9, DECISIONS Revision 75): a check that could not be made is unknown, never current; a device that does
// not keep the backup says when the only copy predates the current kit; a record of the first
// build is not called stale for a reason that is false; a missing copy does not erase a young
// record.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import {
	enableBackup,
	readBackupState,
	takeOverBackup,
	uploadBackup,
	type BackupState
} from './backup.ts';
import { backupNotice, clearBackupNotice, setBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { BACKUP_TEXT } from '../../routes/(app)/settings/backup/words.ts';
import {
	recoveredBrowser,
	rotate,
	rotatingWorld,
	wasmBuilt,
	type RotatingWorld
} from './backup-rotation-fakes.ts';
import { closeTabs, copyOpensWith } from './backup-test-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	await closeTabs();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

async function holder() {
	const w = await rotatingWorld();
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	return w;
}

async function rewrite(w: RotatingWorld, change: (r: Record<string, unknown>) => void) {
	const r = JSON.parse(new TextDecoder().decode((await w.store.get('backup'))!));
	change(r);
	await w.store.put('backup', new TextEncoder().encode(JSON.stringify(r)));
}

const failEscrow = (w: RotatingWorld) => {
	w.link.before = (method, path) => {
		if (method === 'GET' && path === '/me/identity/escrow') throw new TypeError('offline');
	};
};

describe.skipIf(!wasmBuilt)(
	'the backup state tells only what was checked',
	{ timeout: 60_000 },
	() => {
		it('says the check could not be made when the escrow cannot be read, and shows no date', async () => {
			const w = await holder();
			failEscrow(w);
			const state = await readBackupState(w.chat);
			expect(state).toMatchObject({ kind: 'mine', unknown: true, stale: false, openableAt: null });
		});

		it('keeps a raised pause when the escrow cannot be read, instead of clearing it', async () => {
			const w = await holder();
			const b = await recoveredBrowser(w);
			await w.onB(() => rotate(w, { deviceId: b.deviceId }));
			forgetRotationKit();
			expect(await readBackupState(w.chat)).toMatchObject({ stale: true });
			expect(backupNotice(ALICE)).toMatchObject({ kind: 'stale_key' });
			failEscrow(w);
			expect(await readBackupState(w.chat)).toMatchObject({ unknown: true, openableAt: null });
			expect(backupNotice(ALICE)).toMatchObject({ kind: 'stale_key' });
		});

		it('says when the only copy predates the kit, on a device that does not keep the backup', async () => {
			const w = await holder();
			const b = await recoveredBrowser(w);
			expect(await b.with((chat) => readBackupState(chat))).toMatchObject({
				kind: 'other',
				predatesKit: false
			});
			await w.onB(() => rotate(w, { deviceId: b.deviceId }));
			forgetRotationKit();
			expect(await b.with((chat) => readBackupState(chat))).toMatchObject({
				kind: 'other',
				predatesKit: true
			});
		});

		it('after a reset: the old holder is revoked, the copy predates the kit, and a takeover replaces it', async () => {
			const w = await holder();
			const b = await recoveredBrowser(w);
			const kit = await w.onB(() => rotate(w, { deviceId: b.deviceId }));
			forgetRotationKit();
			w.server.devices.find((d) => d.id === w.chat.deviceId)!.state = 'revoked';
			w.recoveryKeyText = kit.recoveryKey;
			const state = await b.with((chat) => readBackupState(chat));
			expect(state).toMatchObject({ kind: 'other', predatesKit: true });
			await b.with((chat) =>
				takeOverBackup(chat, { recoveryKey: kit.recoveryKey, acknowledged: ack })
			);
			expect(w.link.backup!.device_id).toBe(b.deviceId);
			expect(copyOpensWith(w, kit.recoveryKey)).toBe(true);
		});

		it('does not call a record of the first build stale because the user changed the key', async () => {
			const w = await holder();
			await rewrite(w, (r) => {
				r.seq = null;
			});
			const state = (await readBackupState(w.chat)) as Extract<BackupState, { kind: 'mine' }>;
			expect(state).toMatchObject({ kind: 'mine', legacy: true, openableAt: null });
			const notice = backupNotice(ALICE);
			expect(notice).toMatchObject({ kind: 'legacy_key' });
			expect(notice!.text).not.toMatch(/You changed your recovery key/);
			const e = await uploadBackup(w.chat).catch((x) => x);
			expect(e).toMatchObject({ kind: 'stale_key' });
			expect(e.message).not.toMatch(/because you changed/);
		});

		it('keeps a young record when the server has no copy for one read, and says so', async () => {
			const w = await holder();
			w.link.backup = null;
			const state = await readBackupState(w.chat);
			expect(state).toMatchObject({ kind: 'mine', missing: true });
			expect(await w.store.get('backup')).not.toBeNull();
			expect(backupNotice(ALICE)).toMatchObject({ kind: 'missing' });
		});

		it('forgets an old record when the server has no copy', async () => {
			const w = await holder();
			await rewrite(w, (r) => {
				r.lastUploadAt = Date.now() - 3 * 86_400_000;
			});
			w.link.backup = null;
			expect(await readBackupState(w.chat)).toMatchObject({ kind: 'off' });
			expect(await w.store.get('backup')).toBeNull();
		});

		it('words the pause as the truth: older backups can no longer be restored', () => {
			expect(BACKUP_TEXT.pausedBody).toMatch(/can no longer be restored/);
			expect(BACKUP_TEXT.pausedBody).not.toMatch(/can only be opened with your old recovery kit/);
			setBackupNotice(ALICE, 'stale_key');
			expect(backupNotice(ALICE)!.text).not.toMatch(/old recovery kit/);
		});
	}
);
