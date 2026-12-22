// Smaller truths of the backup (DESIGN 4.10.9, DECISIONS Revision 75): the
// words say only what holds, a read of the state does not move the change counter, a tab clears a
// pause another tab ended when it becomes visible, and a server that keeps serving a copy that is
// not ours is answered with one corrective upload per six hours.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import {
	BackupError,
	enableBackup,
	readBackupState,
	resumeBackup,
	startBackupUpkeep
} from './backup.ts';
import {
	NOTICE_SENTENCES,
	backupChanged,
	backupNotice,
	clearBackupNotice,
	setBackupNotice
} from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotate, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { closeTabs, pause, secondTab } from './backup-test-fakes.ts';
import { BACKUP_TEXT } from '../../routes/(app)/settings/backup/words.ts';

afterEach(async () => {
	await closeWorlds();
	await closeTabs();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };
const puts = (w: { link: { seen: { method: string; url: string }[] } }) =>
	w.link.seen.filter((r) => r.method === 'PUT' && r.url.endsWith('/me/backup')).length;

async function holder() {
	const w = await rotatingWorld();
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	return w;
}

describe('words that are true in every state they are shown in', () => {
	it('does not say a failure was a connection problem when it may be local, busy or a single one', () => {
		expect(NOTICE_SENTENCES.failing).not.toMatch(/did not reach the server|connection/);
	});

	it('says an older backup was sealed under an earlier recovery key, not that it was made before the change', () => {
		expect(new BackupError('older_backup').message).not.toMatch(/made before/);
		expect(new BackupError('older_backup').message).toMatch(/earlier recovery key/);
		expect(BACKUP_TEXT.otherOlder).not.toMatch(/made before/);
	});

	it('has a sentence for a copy older than this device key, and one for a date not on the server', () => {
		expect(BACKUP_TEXT.olderCopy).toMatch(/recovery key/);
		expect(BACKUP_TEXT.lastGone).toBe('None on the server');
		expect(BACKUP_TEXT.lastUnknown).toBe('Not known');
		expect(NOTICE_SENTENCES.replaced).toMatch(/not made by this device/);
	});
});

describe.skipIf(!wasmBuilt)('the state and its page', { timeout: 60_000 }, () => {
	it('says an old key copy is older, not "not the last one this device made", after a rekey whose upload failed', async () => {
		const w = await holder();
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await pause(100);
		w.link.before = (method, path) => {
			if (method === 'PUT' && path === '/me/backup') throw new TypeError('offline');
		};
		await rotate(w);
		await vi.waitFor(() => expect(backupNotice(ALICE)).toMatchObject({ kind: 'failing' }), {
			timeout: 8_000
		});
		await stop();
		w.link.before = null;
		expect(await readBackupState(w.chat)).toMatchObject({
			kind: 'mine',
			replaced: false,
			olderCopy: true,
			openableAt: null
		});
	});

	it('does not move the change counter when it only reads the state', async () => {
		const w = await holder();
		w.link.backup = null;
		clearBackupNotice();
		const before = backupChanged();
		expect(await readBackupState(w.chat)).toMatchObject({ missing: true });
		expect(await readBackupState(w.chat)).toMatchObject({ missing: true });
		expect(backupChanged()).toBe(before);
		expect(backupNotice(ALICE)).toMatchObject({ kind: 'missing' });
	});

	it('clears a pause when the tab becomes visible and another tab has already rekeyed', async () => {
		const w = await holder();
		const b = await recoveredBrowser(w);
		const kit = await w.onB(() => rotate(w, { deviceId: b.deviceId }));
		forgetRotationKit();
		const page = Object.assign(new EventTarget(), { visibilityState: 'visible' });
		vi.stubGlobal('document', page);
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await vi.waitFor(() => expect(backupNotice(ALICE)).toMatchObject({ kind: 'stale_key' }));
		const tab2 = await secondTab(w);
		await resumeBackup(tab2, { recoveryKey: kit.recoveryKey });
		setBackupNotice(ALICE, 'stale_key');
		page.dispatchEvent(new Event('visibilitychange'));
		await vi.waitFor(() => expect(backupNotice(ALICE)).toBeNull());
		await stop();
	});

	it('makes one corrective upload per six hours when the server keeps serving another copy', async () => {
		const w = await holder();
		const spoil = () => {
			const name = w.link.backup!.blob;
			w.link.blobs.set(name, new Uint8Array(w.link.blobs.get(name)!.length).fill(9));
		};
		spoil();
		const start = puts(w);
		const stop = startBackupUpkeep(w.chat, { every: 20, now: () => 1_000 });
		await vi.waitFor(() => expect(puts(w)).toBe(start + 1));
		w.link.before = (method, path) => {
			if (method === 'GET' && path === '/me/backup') spoil();
		};
		await pause(600);
		expect(puts(w)).toBe(start + 1);
		expect(backupNotice(ALICE)).toMatchObject({ kind: 'replaced' });
		await stop();
	});
});
