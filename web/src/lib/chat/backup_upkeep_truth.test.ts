// The upkeep says what it finds (DESIGN 4.10.9, DECISIONS Revision 75): a
// rotation on this page reaches it through its listener with the upkeep running, a missing copy or
// another holder within the day is told, a notice raised by one tab is cleared when a later check
// finds the record current, a failed upload after a rekey is told at once, and a stopping upkeep
// leaves a newer one's listener alone.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, resumeBackup, startBackupUpkeep } from './backup.ts';
import { backupNotice, clearBackupNotice, setBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import {
	recoveredBrowser,
	rotate,
	rotatingWorld,
	wasmBuilt,
	type RotatingWorld
} from './backup-rotation-fakes.ts';
import { closeTabs, copyOpensWith, pause, secondTab } from './backup-test-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	await closeTabs();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };
const puts = (w: RotatingWorld) =>
	w.link.seen.filter((r) => r.method === 'PUT' && r.url.endsWith('/me/backup')).length;

async function holder() {
	const w = await rotatingWorld();
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	return w;
}

describe.skipIf(!wasmBuilt)('what the upkeep finds', { timeout: 60_000 }, () => {
	it('follows a rotation on this page through its listener while it keeps running', async () => {
		const w = await holder();
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await pause(100);
		const kit = await rotate(w);
		await vi.waitFor(() => expect(copyOpensWith(w, kit.recoveryKey)).toBe(true), {
			timeout: 8_000
		});
		expect(backupNotice(ALICE)).toBeNull();
		await stop();
	});

	it('tells a missing copy within the day and keeps the record, sending nothing', async () => {
		const w = await holder();
		w.link.backup = null;
		const before = puts(w);
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await vi.waitFor(() => expect(backupNotice(ALICE)).toMatchObject({ kind: 'missing' }));
		await stop();
		expect(await w.store.get('backup')).not.toBeNull();
		expect(puts(w)).toBe(before);
	});

	it('tells another holder within the day, and lets go of the key', async () => {
		const w = await holder();
		w.link.backup = { ...w.link.backup!, device_id: '999999' };
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await vi.waitFor(() => expect(backupNotice(ALICE)).toMatchObject({ kind: 'role_lost' }));
		await stop();
		expect(await w.store.get('backup')).toBeNull();
	});

	it('clears a pause another tab raised when a later check finds the record current', async () => {
		const w = await holder();
		const b = await recoveredBrowser(w);
		const kit = await w.onB(() => rotate(w, { deviceId: b.deviceId }));
		forgetRotationKit();
		// This tab saw the rotation and raised the pause; another tab then resumed with the new key.
		const tab2 = await secondTab(w);
		await resumeBackup(tab2, { recoveryKey: kit.recoveryKey });
		setBackupNotice(ALICE, 'stale_key');
		const stop = startBackupUpkeep(w.chat, { every: 1e9 });
		await vi.waitFor(() => expect(backupNotice(ALICE)).toBeNull());
		await stop();
	});

	it('tells a failed upload at once when the rekey left no backup the kit opens', async () => {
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
	});

	it('leaves a newer upkeep listening when an older one stops', async () => {
		const w = await holder();
		const tab2 = await secondTab(w);
		const older = startBackupUpkeep(w.chat, { every: 1e9 });
		const newer = startBackupUpkeep(tab2, { every: 1e9 });
		await pause(100);
		await older();
		const kit = await rotate(w);
		await vi.waitFor(() => expect(copyOpensWith(w, kit.recoveryKey)).toBe(true), {
			timeout: 8_000
		});
		await newer();
	});
});
