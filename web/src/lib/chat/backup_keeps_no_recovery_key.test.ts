// The device that keeps the backup holds a key derived for backups, never the recovery key
// (DECISIONS Revision 65): what a script on this origin can read from the store seals and
// opens backups and cannot open the identity escrow. A restore with the recovery key still works,
// because it derives the same key.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { addedOn, enableBackup, restoreBackup, uploadBackup } from './backup.ts';
import { fromBase64, toBase64 } from './mls.ts';
import { linkWorld, recoveredBrowser } from './link-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

async function kept(w: Awaited<ReturnType<typeof linkWorld>>) {
	const bytes = await w.store.get('backup');
	return bytes ? (JSON.parse(new TextDecoder().decode(bytes)) as Record<string, unknown>) : null;
}

describe('what the backup device keeps', { timeout: 40_000 }, () => {
	it('is a backup key: not the recovery key, not a record that yields it, and it still restores', async () => {
		const w = await linkWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		const record = await kept(w);
		expect(Object.keys(record!).sort()).toEqual([
			'backupKey',
			'counter',
			'enabledAt',
			'epoch',
			'failures',
			'lastSalt',
			'lastUploadAt',
			'pending',
			'sealedHash',
			'seq',
			'version'
		]);
		const stored = JSON.stringify(record);
		const recovery = w.escrowKey;
		for (const shape of [
			toBase64(recovery),
			Buffer.from(recovery).toString('hex'),
			w.recoveryKeyText,
			w.recoveryKeyText.toLowerCase()
		])
			expect(stored.includes(shape), shape).toBe(false);
		// What it holds is the derived key, which cannot open the escrow the recovery key opens.
		const held = fromBase64(String(record!.backupKey));
		expect(Buffer.from(held).equals(Buffer.from(w.mod.archive_backup_key(recovery)))).toBe(true);
		expect(Buffer.from(held).equals(Buffer.from(recovery))).toBe(false);
		expect(() =>
			w.mod.open_identity_escrow(fromBase64(escrowOf(w)), held, new Uint8Array(16))
		).toThrow();

		// A later upload uses the kept key alone.
		await uploadBackup(w.chat);
		const after = await kept(w);
		expect(after!.backupKey).toBe(record!.backupKey);

		// A restore, on a browser that has only the recovery key, derives the same key.
		const c = await recoveredBrowser(w, 'Phone C');
		const out = await c.with((chat) =>
			restoreBackup(chat, { recoveryKey: w.recoveryKeyText, overwrite: true })
		);
		expect(out.pins).toBeGreaterThanOrEqual(0);
	});

	it('ignores a record of the first build, which kept the recovery key, and keeps nothing of it', async () => {
		const w = await linkWorld();
		await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
		await w.store.put(
			'backup',
			new TextEncoder().encode(
				JSON.stringify({ key: toBase64(w.escrowKey), enabledAt: 1, lastUploadAt: null })
			)
		);
		const e = await uploadBackup(w.chat).catch((x) => x);
		expect(e).toMatchObject({ kind: 'not_holder' });
	});

	it('refuses a recovery key that opens the escrow to a seed other than the served one', async () => {
		const w = await linkWorld();
		escrowBody(w).identity_key = toBase64(new Uint8Array(32).fill(4));
		const e = await enableBackup(w.chat, {
			recoveryKey: w.recoveryKeyText,
			acknowledged: ack
		}).catch((x) => x);
		expect(e).toMatchObject({ kind: 'wrong_key' });
		expect(await kept(w)).toBeNull();
	});
});

describe('naming the device that keeps the backup', () => {
	it('tells two devices of one name apart by the day each was added', () => {
		expect(addedOn('2026-12-05T10:00:00Z')).toBe('added on 5 December 2026');
		expect(addedOn('2026-12-19T23:59:59Z')).toBe('added on 19 December 2026');
		expect(addedOn(null)).toBe('');
		expect(addedOn('not a date')).toBe('');
	});
});

function escrowBody(w: Awaited<ReturnType<typeof linkWorld>>): Record<string, string> {
	return (w.server.base.escrow as unknown as { body: Record<string, string> }).body;
}

function escrowOf(w: Awaited<ReturnType<typeof linkWorld>>): string {
	return escrowBody(w).escrow;
}
