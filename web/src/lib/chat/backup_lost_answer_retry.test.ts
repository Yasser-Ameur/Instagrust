// When the server applied an ordinary backup PUT and
// the answer was lost, a page that stays open tries again on its own, after 30 seconds and then
// with a doubling wait, as it does for a takeover. It does not wait for the hourly tick.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { enableBackup, readBackupState, startBackupUpkeep, uploadBackup } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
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

describe.skipIf(!wasmBuilt)('a backup whose answer was lost', { timeout: 90_000 }, () => {
	it('is tried again in an open page after 30 seconds, not at the next hourly tick', async () => {
		const w = await rotatingWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const prior = globalThis.fetch;
		let lose = true;
		const looks: number[] = [];
		let clock = 0;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			const method = init?.method ?? 'GET';
			if (method === 'GET' && String(input).endsWith('/me/backup')) looks.push(clock);
			const answer = await prior(input, init);
			if (lose && method === 'PUT' && String(input).endsWith('/me/backup'))
				throw new TypeError('the answer was lost');
			return answer;
		});
		vi.useFakeTimers({
			toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'],
			shouldAdvanceTime: true
		});
		const stop = startBackupUpkeep(w.chat);
		await vi.advanceTimersByTimeAsync(0);
		await pause();
		await uploadBackup(w.chat).catch(() => null);
		// The server took the PUT: its copy is this device's, with a version this device never saw.
		expect(w.link.backupVersion).toBe(2);
		lose = false;
		const asked = looks.length;
		clock = 29_000;
		await vi.advanceTimersByTimeAsync(29_000);
		await pause();
		expect(looks.length).toBe(asked);
		clock = 31_000;
		await vi.advanceTimersByTimeAsync(2_000);
		await pause();
		await pause();
		// The page looked again on its own, long before the hourly tick, and it knows the version.
		expect(looks.length).toBeGreaterThan(asked);
		expect(await readBackupState(w.chat)).toMatchObject({ kind: 'mine', replaced: false });
		await stop();
	});
});
