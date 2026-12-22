// DESIGN 4.10.9, Revision 77: the client names the
// version it read, takes the server's version when it moved on, treats a salt of an earlier identity as the
// pause of a changed recovery key, and gives the step up with the DELETE.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { disableBackup, enableBackup, uploadBackup } from './backup.ts';
import { backupNotice } from './backup_notice.svelte.ts';
import { toBase64 } from './mls.ts';
import { linkWorld } from './link-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };
const puts = (w: Awaited<ReturnType<typeof linkWorld>>) =>
	w.link.seen.filter((r) => r.method === 'PUT' && r.url.endsWith('/me/backup'));

describe('the backup against the server rules', { timeout: 40_000 }, () => {
	it('names the version it read, and the server counts it', async () => {
		const w = await linkWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		await uploadBackup(w.chat);
		const sent = puts(w).map(
			(r) => (JSON.parse(r.text) as { expected_version: number }).expected_version
		);
		expect(sent).toEqual([0, 1]);
		expect(w.link.backupVersion).toBe(2);
	});

	it('is not frozen by a record a thief of the session put at a version it chose', async () => {
		const w = await linkWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		// A thief with this device's cookie replaced the copy, and the server now holds a version the
		// holder has never seen.
		w.link.backupVersion = 7000;
		w.link.backup = { ...w.link.backup!, kdf_salt: toBase64(new Uint8Array(16).fill(9)) };
		await uploadBackup(w.chat);
		const last = JSON.parse(puts(w).at(-1)!.text) as { expected_version: number };
		expect(last.expected_version).toBe(w.link.backupVersion - 1);
		expect(w.link.backup!.kdf_salt).not.toBe(toBase64(new Uint8Array(16).fill(9)));
	});

	it('takes the version of the server when it moved on and seals again', async () => {
		const w = await linkWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		w.link.backupVersion = 40;
		await uploadBackup(w.chat);
		const sent = puts(w).map(
			(r) => (JSON.parse(r.text) as { expected_version: number }).expected_version
		);
		expect(sent.slice(-2)).toEqual([1, 40]);
		expect(w.link.backupVersion).toBe(41);
	});

	it('pauses with the changed recovery key sentence when the server refuses an earlier identity', async () => {
		const w = await linkWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		w.link.refuseOldIdentity = true;
		await expect(uploadBackup(w.chat)).rejects.toMatchObject({ kind: 'stale_key' });
		expect(backupNotice(w.chat.userId)?.kind).toBe('stale_key');
	});

	it('gives the step up with the DELETE that turns backups off', async () => {
		const w = await linkWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		await disableBackup(w.chat, { password: 'pw' });
		const deletes = w.link.seen.filter(
			(r) => r.method === 'DELETE' && r.url.endsWith('/me/backup')
		);
		expect(deletes.map((r) => JSON.parse(r.text))).toEqual([{ password: 'pw' }]);
	});
});
