// In a page that stays open, a takeover whose PUT
// failed after the DELETE arms the retry at once, and the same PUT is sent again after 30 seconds,
// then 60, then 120, not at the next hourly tick.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { enableBackup, startBackupUpkeep, takeOverBackup } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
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

// Real time for the work that follows a fake timer: the store answers on real time.
const realTimeout = globalThis.setTimeout;
const pause = () => new Promise((resolve) => realTimeout(resolve, 600));

describe.skipIf(!wasmBuilt)('the retry of a takeover in an open page', { timeout: 60_000 }, () => {
	it('sends the same PUT again after 30, 60 and 120 seconds', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const b = await recoveredBrowser(w);
		let deleted = false;
		const puts: string[] = [];
		w.link.before = (method, path) => {
			if (method === 'DELETE' && path === '/me/backup') deleted = true;
			if (deleted && method === 'PUT' && path === '/me/backup') {
				puts.push(path);
				throw new TypeError('offline');
			}
		};
		vi.useFakeTimers({
			toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'],
			shouldAdvanceTime: true
		});
		await b.with(async (chat) => {
			// The page's own upkeep is running, as it does on every signed in page.
			const stop = startBackupUpkeep(chat);
			await vi.advanceTimersByTimeAsync(0);
			await takeOverBackup(chat, {
				recoveryKey: w.recoveryKeyText,
				acknowledged: ack,
				password: null
			}).catch(() => null);
			expect(puts.length).toBe(3);
			await vi.advanceTimersByTimeAsync(29_000);
			await pause();
			expect(puts.length).toBe(3);
			await vi.advanceTimersByTimeAsync(1_500);
			await pause();
			expect(puts.length).toBe(4);
			await vi.advanceTimersByTimeAsync(59_000);
			await pause();
			expect(puts.length).toBe(4);
			await vi.advanceTimersByTimeAsync(1_500);
			await pause();
			expect(puts.length).toBe(5);
			await vi.advanceTimersByTimeAsync(119_000);
			await pause();
			expect(puts.length).toBe(5);
			await vi.advanceTimersByTimeAsync(1_500);
			await pause();
			expect(puts.length).toBe(6);
			w.link.before = null;
			await vi.advanceTimersByTimeAsync(241_000);
			await pause();
			expect(w.link.backup?.device_id).toBe(b.deviceId);
			await stop();
		});
	});
});
