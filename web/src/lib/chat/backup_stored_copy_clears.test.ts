// A copy that is stored clears what said it was not. After a
// lost answer to a PUT the server applied, the look at 30 seconds adopts the version and says a copy
// was stored (the page drops its failure sentence, a "failing" or "unregistered" notice goes), and a
// dropped pending upload whose reseal also fails still has its retry armed.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, startBackupUpkeep, takeOverBackup, uploadBackup } from './backup.ts';
import {
	backupNotice,
	backupStored,
	clearBackupNotice,
	setBackupNotice
} from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { closeTabs } from './backup-test-fakes.ts';

afterEach(async () => {
	vi.useRealTimers();
	await closeWorlds();
	await closeTabs();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };
const realTimeout = globalThis.setTimeout;
const pause = () => new Promise((resolve) => realTimeout(resolve, 600));
const clock = () =>
	vi.useFakeTimers({
		toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'],
		shouldAdvanceTime: true
	});

describe.skipIf(!wasmBuilt)('a copy that is stored', { timeout: 90_000 }, () => {
	it('is told when the look at 30 seconds finds the copy a lost answer hid, and clears the notice', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const prior = globalThis.fetch;
		let lose = true;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			const answer = await prior(input, init);
			if (lose && init?.method === 'PUT' && String(input).endsWith('/me/backup'))
				throw new TypeError('the answer was lost');
			return answer;
		});
		clock();
		const stop = startBackupUpkeep(w.chat);
		await vi.advanceTimersByTimeAsync(0);
		await pause();
		await uploadBackup(w.chat).catch(() => null);
		expect(w.link.backupVersion).toBe(2);
		// What three failed hourly tries would have raised.
		setBackupNotice(ALICE, 'failing');
		const before = backupStored(ALICE);
		lose = false;
		await vi.advanceTimersByTimeAsync(31_000);
		await pause();
		await pause();
		expect(backupStored(ALICE)).toBeGreaterThan(before);
		expect(backupNotice(ALICE)).toBeNull();
		await stop();
	});

	it('counts an ordinary store too', async () => {
		const w = await rotatingWorld();
		const before = backupStored(ALICE);
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		expect(backupStored(ALICE)).toBeGreaterThan(before);
	});

	it('arms the 30 second retry when a dropped pending upload is resealed and that fails too', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const b = await recoveredBrowser(w);
		let deleted = false;
		w.link.before = (method, path) => {
			if (method === 'DELETE' && path === '/me/backup') deleted = true;
			if (deleted && method === 'PUT' && path === '/me/backup') throw new TypeError('offline');
		};
		w.link.releaseRefused = true;
		await b
			.with((chat) =>
				takeOverBackup(chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack, password: null })
			)
			.catch(() => null);
		const puts = () =>
			w.link.seen.filter((r) => r.method === 'PUT' && r.url.endsWith('/me/backup')).length;
		const afterTakeover = puts();
		// upload.gc released the sealed upload; the reseal in the tick cannot be sent either.
		for (const name of [...w.link.blobs.keys()])
			if (name !== w.link.backup?.blob) w.link.blobs.delete(name);
		// The first PUT (the dropped upload) is answered 404; the reseal that follows is lost.
		let sent = 0;
		w.link.before = (method, path) => {
			if (method === 'PUT' && path === '/me/backup' && ++sent >= 2) throw new TypeError('offline');
		};
		clock();
		await b.with(async (chat) => {
			const stop = startBackupUpkeep(chat);
			await vi.advanceTimersByTimeAsync(0);
			// The tick ends when the reseal has failed.
			for (let i = 0; i < 20 && sent < 2; i++) await pause();
			await pause();
			const first = puts();
			expect(first).toBeGreaterThan(afterTakeover);
			// The device is back online: the retry comes at 30 seconds, not at the hourly tick.
			w.link.before = null;
			await vi.advanceTimersByTimeAsync(31_000);
			await pause();
			await pause();
			expect(puts()).toBeGreaterThan(first);
			expect(w.link.backup?.device_id).toBe(b.deviceId);
			await stop();
		});
	});
});
