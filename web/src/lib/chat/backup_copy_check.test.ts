// The copy on the server is checked against what this device sealed: a SHA-256 of the last
// ciphertext is kept in the record, and the young path downloads the stored blob and compares it,
// at most once per upkeep tick. A different blob under the kept salt, a replay, a copy with another
// salt and a lower or missing counter are not ours; a download that fails is not verified, and is
// never taken for ours (DESIGN 4.10.9, THREAT-MODEL T28, DECISIONS Revision 75).
import { createHash, randomBytes } from 'node:crypto';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, readBackupState, startBackupUpkeep, uploadBackup } from './backup.ts';
import { backupNotice, clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { rotatingWorld, wasmBuilt, type RotatingWorld } from './backup-rotation-fakes.ts';
import { fromBase64, toBase64 } from './mls.ts';
import { pause } from './backup-test-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };
const downloads = (w: RotatingWorld) =>
	w.link.seen.filter((r) => r.method === 'GET' && r.url.startsWith('/m/')).length;
const kept = async (w: RotatingWorld) =>
	JSON.parse(new TextDecoder().decode((await w.store.get('backup'))!)) as {
		sealedHash: string | null;
		lastSalt: string;
		counter: number;
		backupKey: string;
		epoch: string;
	};

// The server answers the stored blob with a failure, as a server that withholds it would.
function withhold(w: RotatingWorld): void {
	w.link.before = (method, path) => {
		if (method === 'GET' && path.startsWith('/m/')) throw new TypeError('withheld');
	};
}

async function holder() {
	const w = await rotatingWorld();
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	return w;
}

// Another valid copy under the device's own key and the stored salt's neighbour: a new salt.
function sealedCopy(
	w: RotatingWorld,
	backupKey: string,
	counter: number | null,
	epoch: string
): Uint8Array {
	const salt = w.mod.archive_new_backup_salt();
	const lines = counter === null ? [] : [JSON.stringify({ sn_backup: { counter, epoch } })];
	const bytes = w.mod.archive_seal_backup(
		fromBase64(backupKey),
		salt,
		JSON.stringify({}),
		JSON.stringify(lines)
	);
	const name = createHash('sha256').update(bytes).digest('hex') + '.bin';
	w.link.blobs.set(name, bytes);
	w.link.backup = {
		...w.link.backup!,
		blob: name,
		kdf_salt: toBase64(salt),
		updated_at: new Date().toISOString()
	};
	return bytes;
}

describe.skipIf(!wasmBuilt)(
	'the copy on the server is checked, not assumed',
	{ timeout: 60_000 },
	() => {
		it('keeps a hash of what it sealed, which is the hash of what the server holds', async () => {
			const w = await holder();
			const stored = w.link.blobs.get(w.link.backup!.blob)!;
			expect((await kept(w)).sealedHash).toBe(createHash('sha256').update(stored).digest('hex'));
			expect(await readBackupState(w.chat)).toMatchObject({ replaced: false, unverified: false });
		});

		it('does not take another blob under the kept salt for ours, and the upkeep puts a new one over it', async () => {
			const w = await holder();
			const salt = w.link.backup!.kdf_salt;
			const name = w.link.backup!.blob;
			w.link.blobs.set(name, new Uint8Array(w.link.blobs.get(name)!.length).fill(7));
			expect(w.link.backup!.kdf_salt).toBe(salt);
			expect(await readBackupState(w.chat)).toMatchObject({ replaced: true });
			const stop = startBackupUpkeep(w.chat, { every: 1e9 });
			await vi.waitFor(() => expect(w.link.backup!.kdf_salt).not.toBe(salt));
			await stop();
			expect(await readBackupState(w.chat)).toMatchObject({ replaced: false });
		});

		it("does not take 300 random bytes put under the holder's own salt, as a stolen session could", async () => {
			const w = await holder();
			const bytes = new Uint8Array(randomBytes(300));
			const name = createHash('sha256').update(bytes).digest('hex') + '.bin';
			w.link.blobs.set(name, bytes);
			w.link.backup = { ...w.link.backup!, blob: name, updated_at: new Date().toISOString() };
			expect(await readBackupState(w.chat)).toMatchObject({ replaced: true });
			const salt = w.link.backup.kdf_salt;
			const stop = startBackupUpkeep(w.chat, { every: 1e9 });
			await vi.waitFor(() => expect(w.link.backup!.kdf_salt).not.toBe(salt));
			await stop();
			expect(await readBackupState(w.chat)).toMatchObject({ replaced: false });
		});

		it('does not take an older ciphertext served under the latest salt for ours', async () => {
			const w = await holder();
			const first = w.link.blobs.get(w.link.backup!.blob)!;
			await uploadBackup(w.chat);
			w.link.blobs.set(w.link.backup!.blob, first);
			expect(await readBackupState(w.chat)).toMatchObject({ replaced: true });
		});

		it('does not take a copy of ours with no counter, or a lower one, under another salt', async () => {
			const w = await holder();
			const { backupKey: key, epoch } = await kept(w);
			sealedCopy(w, key, null, epoch);
			expect(await readBackupState(w.chat)).toMatchObject({ replaced: true });
			sealedCopy(w, key, 0, epoch);
			expect(await readBackupState(w.chat)).toMatchObject({ replaced: true });
		});

		it('takes a later copy of its own, under another salt, as ours', async () => {
			const w = await holder();
			const { backupKey, counter, epoch } = await kept(w);
			sealedCopy(w, backupKey, counter + 1, epoch);
			expect(await readBackupState(w.chat)).toMatchObject({ replaced: false, unverified: false });
		});

		it('says the copy could not be verified when the blob cannot be fetched, and never that it is ours', async () => {
			const w = await holder();
			withhold(w);
			const state = await readBackupState(w.chat);
			expect(state).toMatchObject({ kind: 'mine', unverified: true, replaced: false });
		});

		it('downloads the stored blob once per upkeep tick, and tells the user after three failed checks', async () => {
			const w = await holder();
			let stop = startBackupUpkeep(w.chat, { every: 1e9 });
			await vi.waitFor(() => expect(downloads(w)).toBe(1));
			await stop();
			await pause(50);
			expect(downloads(w)).toBe(1);
			withhold(w);
			const salt = w.link.backup!.kdf_salt;
			stop = startBackupUpkeep(w.chat, { every: 5 });
			await vi.waitFor(() => expect(backupNotice(ALICE)).toMatchObject({ kind: 'unverified' }), {
				timeout: 20_000
			});
			await stop();
			// Not verified is retried, and is not a reason to upload over a copy that may be intact.
			expect(w.link.backup!.kdf_salt).toBe(salt);
		});
	}
);
