// A takeover whose PUT failed after the DELETE
// keeps its sealed upload X as pending. Once anything else is stored, or X is released, X must not
// freeze the daily backup: a successful store clears the pending upload, and a pending upload the
// server no longer knows is dropped and the backup is sealed again in the same tick.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, startBackupUpkeep, takeOverBackup, uploadBackup } from './backup.ts';
import { backupNotice, clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { closeTabs } from './backup-test-fakes.ts';
import { Chat } from './conversations.ts';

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

// Device B has taken over: the DELETE went through and the three PUTs failed, so the sealed upload
// X is pending. The server released nothing yet.
async function afterFailedTakeover() {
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
	w.link.before = null;
	const blobs = putBlobs(w, b.deviceId);
	expect(blobs.length).toBe(3);
	expect(new Set(blobs).size).toBe(1);
	return { w, b, x: blobs[0] };
}

type World = Awaited<ReturnType<typeof rotatingWorld>>;

// The blob named by every PUT /me/backup that device B sent, in order (device A's own is not one).
const putBlobs = (w: World, deviceId: string): string[] =>
	w.link.seen
		.filter((r) => r.method === 'PUT' && r.url.endsWith('/me/backup'))
		.map((r) => JSON.parse(r.text) as { blob: string; device_id: string })
		.filter((body) => body.device_id === deviceId)
		.map((body) => body.blob);

// What a thief of the session, or another tab, does: stores a blob of its own for the same device.
async function otherStore(w: World, deviceId: string): Promise<void> {
	const created = await fetch('/api/v1/uploads', {
		method: 'POST',
		body: JSON.stringify({ purpose: 'backup' })
	});
	const { upload_id } = (await created.json()) as { upload_id: string };
	await fetch(`/api/v1/uploads/${upload_id}`, {
		method: 'PUT',
		headers: { 'Upload-Offset': '0' },
		body: new Uint8Array([1, 2, 3, 4])
	});
	const done = await fetch(`/api/v1/uploads/${upload_id}/complete`, { method: 'POST' });
	const { blob } = (await done.json()) as { blob: string };
	const put = await fetch('/api/v1/me/backup', {
		method: 'PUT',
		body: JSON.stringify({
			device_id: deviceId,
			blob,
			kdf_salt: 'AAAAAAAAAAAAAAAAAAAAAA==',
			format_version: 1,
			expected_version: 0
		})
	});
	expect(put.status).toBe(200);
	expect(w.link.backupVersion).toBe(1);
}

const clock = () =>
	vi.useFakeTimers({
		toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'],
		shouldAdvanceTime: true
	});

describe.skipIf(!wasmBuilt)('a pending upload after a takeover', { timeout: 90_000 }, () => {
	it('is cleared when its PUT lost to a version another writer stored, and the daily backup goes on', async () => {
		const { w, b, x } = await afterFailedTakeover();
		await otherStore(w, b.deviceId);
		clock();
		await b.with(async (chat) => {
			const stop = startBackupUpkeep(chat);
			await vi.advanceTimersByTimeAsync(0);
			await pause();
			await vi.advanceTimersByTimeAsync(1_000);
			await pause();
			await pause();
			// X lost (409 version), the server released it, and the device stored its own copy.
			expect(putBlobs(w, b.deviceId).filter((p) => p === x).length).toBe(4);
			expect(w.link.backupVersion).toBe(2);
			expect(w.link.backup?.device_id).toBe(b.deviceId);
			expect(backupNotice(ALICE)).toBeNull();
			// Later ticks never send X again, and no notice comes back.
			for (let hour = 0; hour < 3; hour++) {
				await vi.advanceTimersByTimeAsync(3_600_000);
				await pause();
			}
			expect(putBlobs(w, b.deviceId).filter((p) => p === x).length).toBe(4);
			expect(backupNotice(ALICE)).toBeNull();
			await stop();
		});
	});

	it('is dropped when the server no longer has the upload, and the backup is sealed again at once', async () => {
		const { w, b, x } = await afterFailedTakeover();
		// upload.gc released it while the device was offline.
		w.link.blobs.delete(x);
		clock();
		await b.with(async (chat) => {
			const stop = startBackupUpkeep(chat);
			await vi.advanceTimersByTimeAsync(0);
			await pause();
			await vi.advanceTimersByTimeAsync(1_000);
			await pause();
			await pause();
			expect(putBlobs(w, b.deviceId).filter((p) => p === x).length).toBe(4);
			expect(w.link.backup?.device_id).toBe(b.deviceId);
			expect(w.link.backup?.blob).not.toBe(x);
			expect(backupNotice(ALICE)).toBeNull();
			for (let hour = 0; hour < 3; hour++) {
				await vi.advanceTimersByTimeAsync(3_600_000);
				await pause();
			}
			expect(putBlobs(w, b.deviceId).filter((p) => p === x).length).toBe(4);
			expect(backupNotice(ALICE)).toBeNull();
			await stop();
		});
	});

	it('is cleared by a backup another tab of the same browser stored', async () => {
		const { w, b, x } = await afterFailedTakeover();
		clock();
		await b.with(async (first, store) => {
			const second = await Chat.open({
				userId: ALICE,
				store,
				module: w.module,
				sleep: async () => {}
			});
			try {
				// The second tab backs up first: it stores version 1.
				await uploadBackup(second);
				expect(w.link.backupVersion).toBe(1);
				const stop = startBackupUpkeep(first);
				await vi.advanceTimersByTimeAsync(0);
				await pause();
				await vi.advanceTimersByTimeAsync(31_000);
				await pause();
				await vi.advanceTimersByTimeAsync(3_600_000);
				await pause();
				await vi.advanceTimersByTimeAsync(3_600_000);
				await pause();
				// The first tab never sent X again, and says nothing is wrong.
				expect(putBlobs(w, b.deviceId).filter((p) => p === x).length).toBe(3);
				expect(backupNotice(ALICE)).toBeNull();
				await stop();
			} finally {
				await second.close();
			}
		});
	});
});
