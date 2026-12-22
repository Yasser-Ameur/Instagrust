// One device writes the backup (DESIGN 4.10.9, ADR-38). A second device that tries to turn backups
// on is told which device holds the role, and may move it once, which is a DELETE then a PUT.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import {
	disableBackup,
	enableBackup,
	readBackupState,
	takeOverBackup,
	uploadBackup
} from './backup.ts';
import { linkWorld, recoveredBrowser } from './link-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

async function twoDevices() {
	const w = await linkWorld();
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	const b = await recoveredBrowser(w);
	return { w, b };
}

describe('the backup role', { timeout: 40_000 }, () => {
	it('tells a second device who holds the role and writes nothing', async () => {
		const { w, b } = await twoDevices();
		const before = w.link.backup!.updated_at;
		const calls = w.link.seen.length;
		await b.with(async (chat) => {
			const e = await enableBackup(chat, {
				recoveryKey: w.recoveryKeyText,
				acknowledged: ack
			}).catch((x) => x);
			expect(e).toMatchObject({ kind: 'role_taken' });
			expect(e.holder).toMatchObject({ deviceId: w.chat.deviceId, name: 'Mine' });
			// The name alone can be shared by two devices: the day it was added tells them apart.
			expect(e.holder.addedAt).toEqual(expect.any(String));
			expect(e.message).toContain('Mine');
			expect(e.message).toContain('added on');
			expect(await readBackupState(chat)).toMatchObject({
				kind: 'other',
				holder: { deviceId: w.chat.deviceId, name: 'Mine' }
			});
		});
		expect(w.link.backup!.device_id).toBe(w.chat.deviceId);
		expect(w.link.backup!.updated_at).toBe(before);
		expect(
			w.link.seen.slice(calls).filter((r) => r.method === 'PUT' && r.url.endsWith('/me/backup'))
		).toEqual([]);
		await b.with(async (_chat, store) => expect(await store.get('backup')).toBeNull());
	});

	it('reads a 409 on the PUT the same way, when the role was taken in between', async () => {
		const { w, b } = await twoDevices();
		await disableBackup(w.chat);
		w.link.before = (method, path) => {
			if (method === 'PUT' && path === '/me/backup' && !w.link.backup)
				w.link.backup = { ...takenBy(w.chat.deviceId) };
		};
		const e = await b
			.with((chat) => enableBackup(chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack }))
			.catch((x) => x);
		expect(e).toMatchObject({ kind: 'role_taken' });
	});

	it('moves the role once the user asks: a DELETE, then a PUT, and the first device stops', async () => {
		const { w, b } = await twoDevices();
		await b.with((chat) =>
			takeOverBackup(chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack })
		);
		expect(w.link.backup?.device_id).toBe(b.deviceId);
		const calls = w.link.seen.filter((r) => r.url.endsWith('/me/backup')).map((r) => r.method);
		expect(calls.slice(-3)).toEqual(['GET', 'DELETE', 'PUT']);
		// The first device finds out at its next upload, drops its key and says who holds the role.
		const e = await uploadBackup(w.chat).catch((x) => x);
		expect(e).toMatchObject({ kind: 'role_taken' });
		expect(await w.store.get('backup')).toBeNull();
		expect(w.link.backup?.device_id).toBe(b.deviceId);
	});

	it('lets the holder turn backups off, which deletes the record and the key it kept', async () => {
		const { w } = await twoDevices();
		expect(await w.store.get('backup')).not.toBeNull();
		await disableBackup(w.chat);
		expect(w.link.backup).toBeNull();
		expect(await w.store.get('backup')).toBeNull();
		expect(await readBackupState(w.chat)).toEqual({ kind: 'off' });
	});

	it('does not delete a backup another device holds when this one turns off', async () => {
		const { w, b } = await twoDevices();
		await b.with(async (chat) => {
			await disableBackup(chat);
		});
		expect(w.link.backup?.device_id).toBe(w.chat.deviceId);
	});
});

function takenBy(deviceId: string) {
	return {
		device_id: deviceId,
		blob: 'x.bin',
		kdf_salt: 'AAAAAAAAAAAAAAAAAAAAAA==',
		format_version: 1,
		updated_at: new Date().toISOString()
	};
}
