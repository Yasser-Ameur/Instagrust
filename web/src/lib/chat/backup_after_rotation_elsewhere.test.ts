// The recovery key changed on another device (DECISIONS Revision 75): the device that keeps the
// backup stops sealing under the old key, says so, and starts again with the new recovery key; a
// restore names an older backup instead of calling it unreadable; a copy put back or put over is
// not taken for the last one; a lost role and repeated failures are told.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import {
	enableBackup,
	readBackupState,
	restoreBackup,
	resumeBackup,
	startBackupUpkeep,
	takeOverBackup,
	uploadBackup
} from './backup.ts';
import { backupNotice, clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotate, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };
const puts = (w: Awaited<ReturnType<typeof rotatingWorld>>) =>
	w.link.seen.filter((r) => r.method === 'PUT' && r.url.endsWith('/me/backup')).length;

// A holds the backup; a second browser B rotates the identity, so A learns of it later.
async function rotatedElsewhere() {
	const w = await rotatingWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	await w.chat.send(id, 'kept across a rotation');
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	const oldKit = w.recoveryKeyText;
	const b = await recoveredBrowser(w);
	const kit = await w.onB(() => rotate(w, { deviceId: b.deviceId }));
	forgetRotationKit();
	return { w, id, oldKit, kit };
}

describe.skipIf(!wasmBuilt)('a recovery key changed on another device', { timeout: 60_000 }, () => {
	it('stops uploading, says so, and shows no backup the current kit can open', async () => {
		const { w } = await rotatedElsewhere();
		const before = puts(w);
		const e = await uploadBackup(w.chat).catch((x) => x);
		expect(e).toMatchObject({ kind: 'stale_key' });
		expect(puts(w)).toBe(before);
		expect(backupNotice(ALICE)).toMatchObject({ kind: 'stale_key' });
		expect(backupNotice(ALICE)!.text).toMatch(/Enter your new recovery key/);
		const state = await readBackupState(w.chat);
		expect(state).toMatchObject({ kind: 'mine', stale: true, openableAt: null });
	});

	it('the upkeep stops too and tells the user, and sends nothing', async () => {
		const { w } = await rotatedElsewhere();
		const before = puts(w);
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await vi.waitFor(() => expect(backupNotice(ALICE)).toMatchObject({ kind: 'stale_key' }));
		await stop();
		expect(puts(w)).toBe(before);
	});

	it('starts again with the new recovery key, and that kit restores it', async () => {
		const { w, id, kit } = await rotatedElsewhere();
		await resumeBackup(w.chat, { recoveryKey: kit.recoveryKey });
		expect(backupNotice(ALICE)).toBeNull();
		const state = await readBackupState(w.chat);
		expect(state).toMatchObject({ kind: 'mine', stale: false });
		expect((state as { openableAt: number | null }).openableAt).toEqual(expect.any(Number));
		w.recoveryKeyText = kit.recoveryKey;
		const c = await recoveredBrowser(w, 'Phone C');
		await c.with((chat) => restoreBackup(chat, { recoveryKey: kit.recoveryKey }));
		const log = await c.with((chat) => chat.readLog(id, 10));
		expect(log.entries.map((x) => x.text)).toContain('kept across a rotation');
	});

	it('does not take the old recovery key to resume', async () => {
		const { w, oldKit } = await rotatedElsewhere();
		const e = await resumeBackup(w.chat, { recoveryKey: oldKit }).catch((x) => x);
		expect(e).toMatchObject({ kind: 'wrong_key' });
	});

	it('restore says the backup is older than the kit, and refuses the old kit', async () => {
		const { w, oldKit, kit } = await rotatedElsewhere();
		w.recoveryKeyText = kit.recoveryKey;
		const c = await recoveredBrowser(w, 'Phone C');
		const e = await c
			.with((chat) => restoreBackup(chat, { recoveryKey: kit.recoveryKey }))
			.catch((x) => x);
		expect(e).toMatchObject({ kind: 'older_backup' });
		expect(e.message).toBe(
			'This backup was sealed under an earlier recovery key, so your current recovery key cannot open it. Nothing was restored.'
		);
		const old = await c
			.with((chat) => restoreBackup(chat, { recoveryKey: oldKit }))
			.catch((x) => x);
		expect(old).toMatchObject({ kind: 'wrong_key' });
	});

	it('uses the new key at once when the rotation was made on this page, without upkeep running', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		await rotate(w);
		// Nothing was asked of the user: the next upload seals under the new key.
		await uploadBackup(w.chat);
		expect(backupNotice(ALICE)).toBeNull();
		expect(await readBackupState(w.chat)).toMatchObject({ stale: false });
	});

	it('does not accept a copy with a lower counter, and the next upload replaces it', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const first = { ...w.link.backup! };
		await uploadBackup(w.chat);
		expect(await readBackupState(w.chat)).toMatchObject({ replaced: false });
		// Someone puts the first copy back, salt and all.
		w.link.backup = { ...first, updated_at: new Date().toISOString() };
		expect(await readBackupState(w.chat)).toMatchObject({ replaced: true });
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await vi.waitFor(() => expect(w.link.backup!.kdf_salt).not.toBe(first.kdf_salt));
		await stop();
		expect(await readBackupState(w.chat)).toMatchObject({ replaced: false });
	});

	it('tells the user when the role is lost, and when uploads keep failing', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		w.link.before = (method, path) => {
			if (method === 'PUT' && path === '/me/backup') throw new TypeError('offline');
		};
		let t = 0;
		const stop = startBackupUpkeep(w.chat, { every: 5, now: () => (t += 1e12) });
		await vi.waitFor(() => expect(backupNotice(ALICE)).toMatchObject({ kind: 'failing' }), {
			timeout: 20_000
		});
		await stop();
		w.link.before = null;
		const b = await recoveredBrowser(w);
		await b.with((chat) =>
			takeOverBackup(chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack })
		);
		await uploadBackup(w.chat).catch(() => {});
		expect(backupNotice(ALICE)).toMatchObject({ kind: 'role_lost' });
	});
});
