// A takeover never leaves the account with no backup and no memory of it (DESIGN 4.10.9, DECISIONS
// Revision 75): the device is checked before the DELETE, and after the
// DELETE the record and the sealed upload are kept until the PUT is accepted.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import {
	BackupError,
	enableBackup,
	readBackupState,
	startBackupUpkeep,
	takeOverBackup
} from './backup.ts';
import { backupNotice, clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { closeTabs } from './backup-test-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	await closeTabs();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

type Browser = Awaited<ReturnType<typeof recoveredBrowser>>;
const recorded = (b: Browser) => b.with((_chat, store) => store.get('backup'));

async function twoDevices() {
	const w = await rotatingWorld();
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	const b = await recoveredBrowser(w);
	const options = { recoveryKey: w.recoveryKeyText, acknowledged: ack };
	const row = () => w.server.devices.find((d) => d.id === b.deviceId)!;
	return { w, b, row, options };
}

// The PUT is refused (the device row is expired) from the first PUT after the DELETE until `heal`.
function brokenAfterDelete(
	w: Awaited<ReturnType<typeof rotatingWorld>>,
	fail: (n: number) => void
) {
	let deleted = false;
	let puts = 0;
	w.link.before = (method, path) => {
		if (method === 'DELETE' && path === '/me/backup') deleted = true;
		if (deleted && method === 'PUT' && path === '/me/backup') fail(++puts);
	};
	return () => (w.link.before = null);
}

describe.skipIf(!wasmBuilt)('a takeover after the DELETE', { timeout: 60_000 }, () => {
	it('refuses before the DELETE when this device is not certified, and says so', async () => {
		const { w, b, row, options } = await twoDevices();
		const before = { ...w.link.backup! };
		row().expires_at_ms = 1;
		const failure = await b
			.with((chat) => takeOverBackup(chat, options))
			.catch((e) => e as BackupError);
		expect(failure).toBeInstanceOf(BackupError);
		expect((failure as BackupError).kind).toBe('not_certified');
		expect(w.link.seen.some((r) => r.method === 'DELETE' && r.url.endsWith('/me/backup'))).toBe(
			false
		);
		expect(w.link.backup).toEqual(before);
		expect(await recorded(b)).toBeNull();
	});

	it('keeps the record and the sealed upload when the PUT fails three times, and the upkeep registers it', async () => {
		const { w, b, options } = await twoDevices();
		const heal = brokenAfterDelete(w, () => {
			throw new TypeError('offline');
		});
		const failure = await b.with((chat) => takeOverBackup(chat, options)).catch((e) => e);
		expect(failure).toBeInstanceOf(Error);
		expect(w.link.backup).toBeNull();
		expect(await recorded(b)).not.toBeNull();
		expect(backupNotice(ALICE)).toMatchObject({ kind: 'unregistered' });
		const uploads = w.link.seen.filter(
			(r) => r.method === 'POST' && r.url.endsWith('/uploads')
		).length;
		heal();
		await b.with(async (chat) => {
			expect(await readBackupState(chat)).toMatchObject({ kind: 'mine', unregistered: true });
			const stop = startBackupUpkeep(chat, { every: 1e9, retry: 5 });
			await vi.waitFor(() => expect(w.link.backup?.device_id).toBe(b.deviceId), {
				timeout: 10_000
			});
			await stop();
		});
		// The same sealed blob was registered: nothing new was uploaded.
		expect(
			w.link.seen.filter((r) => r.method === 'POST' && r.url.endsWith('/uploads')).length
		).toBe(uploads);
		expect(backupNotice(ALICE)).toBeNull();
	});

	it('keeps it when the PUT answers 404 after the DELETE, and retries until it is accepted', async () => {
		const { w, b, row, options } = await twoDevices();
		const heal = brokenAfterDelete(w, () => {
			row().state = 'pending';
		});
		const failure = await b.with((chat) => takeOverBackup(chat, options)).catch((e) => e);
		expect(failure).toBeInstanceOf(Error);
		expect(w.link.backup).toBeNull();
		expect(await recorded(b)).not.toBeNull();
		expect(backupNotice(ALICE)).toMatchObject({ kind: 'unregistered' });
		heal();
		row().state = 'active';
		await b.with(async (chat) => {
			const stop = startBackupUpkeep(chat, { every: 1e9, retry: 5 });
			await vi.waitFor(() => expect(w.link.backup?.device_id).toBe(b.deviceId), {
				timeout: 10_000
			});
			await stop();
		});
	});

	it('finishes when the server applied the PUT and the answer was lost', async () => {
		const { w, b, options } = await twoDevices();
		const prior = globalThis.fetch;
		let lost = false;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			const answer = await prior(input, init);
			if (init?.method === 'PUT' && String(input).endsWith('/me/backup') && !lost) {
				lost = true;
				throw new TypeError('the answer was lost');
			}
			return answer;
		});
		const uploads = () =>
			w.link.seen.filter((r) => r.method === 'POST' && r.url.endsWith('/uploads')).length;
		const from = uploads();
		await b.with((chat) => takeOverBackup(chat, options));
		expect(lost).toBe(true);
		expect(w.link.backup!.device_id).toBe(b.deviceId);
		expect(uploads() - from).toBe(1);
	});

	it('shows the unregistered state after a reload in the middle', async () => {
		const { w, b, options } = await twoDevices();
		brokenAfterDelete(w, () => {
			throw new TypeError('offline');
		});
		await b.with((chat) => takeOverBackup(chat, options)).catch(() => null);
		clearBackupNotice();
		w.link.before = null;
		// A new page of the same browser: a new chat over the same store.
		const state = await b.with((chat) => readBackupState(chat));
		expect(state).toMatchObject({ kind: 'mine', unregistered: true });
		expect(await recorded(b)).not.toBeNull();
	});
});
