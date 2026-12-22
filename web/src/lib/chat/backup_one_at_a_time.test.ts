// One upload, enable, resume or takeover at a time per user: a promise chain inside the tab and a
// Web Lock across tabs (DESIGN 4.10.9, DECISIONS Revision 75). A backup
// sealed under the old recovery key never ends up as the server's copy after a rotation.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { enableBackup, readBackupState, startBackupUpkeep, uploadBackup } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { rotate, rotatingWorld, wasmBuilt, type RotatingWorld } from './backup-rotation-fakes.ts';
import {
	closeTabs,
	copyOpensWith,
	fakeLocks,
	holdRequest,
	isBackupPut,
	pause,
	secondTab
} from './backup-test-fakes.ts';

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
const counterOf = async (w: RotatingWorld) =>
	(JSON.parse(new TextDecoder().decode((await w.store.get('backup'))!)) as { counter: number })
		.counter;

async function holder() {
	const w = await rotatingWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	await w.chat.send(id, 'kept across a rotation');
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	return w;
}

describe.skipIf(!wasmBuilt)('one backup upload at a time', { timeout: 60_000 }, () => {
	it('two tabs on one store take a lock named for the user and never overlap', async () => {
		const locks = fakeLocks();
		vi.stubGlobal('navigator', { locks });
		const w = await holder();
		const tab2 = await secondTab(w);
		await Promise.all([uploadBackup(w.chat), uploadBackup(tab2)]);
		expect(await counterOf(w)).toBe(3);
		expect(locks.names.length).toBeGreaterThan(0);
		for (const name of locks.names) expect(name).toContain(ALICE);
		expect(await readBackupState(w.chat)).toMatchObject({ replaced: false });
	});

	it('two uploads started together in one tab run one after the other, with no Web Locks', async () => {
		vi.stubGlobal('navigator', {});
		const w = await holder();
		await Promise.all([uploadBackup(w.chat), uploadBackup(w.chat)]);
		expect(await counterOf(w)).toBe(3);
	});

	for (const locked of [true, false]) {
		it(`a Back up now in flight while the rotation lands leaves the new kit's copy (${locked ? 'with' : 'without'} Web Locks)`, async () => {
			vi.stubGlobal('navigator', locked ? { locks: fakeLocks() } : {});
			const w = await holder();
			const oldKit = w.recoveryKeyText;
			const tab2 = await secondTab(w);
			// The tab that rotates has the upkeep, which hears of the rotation.
			const stop = startBackupUpkeep(tab2, { every: 1e9 });
			await pause(100);
			const held = holdRequest(w, isBackupPut);
			const now = uploadBackup(w.chat).catch((e) => e);
			await held.hit;
			const before = puts(w);
			const rotation = rotate(w);
			await vi.waitFor(() => expect(w.server.seq).toBe(2));
			// Without a lock the rotation's upload lands first; with one it waits for ours.
			await vi.waitFor(() => expect(puts(w)).toBe(before + 1), { timeout: 1_500 }).catch(() => {});
			held.release();
			const kit = await rotation;
			await now;
			await stop();
			expect(copyOpensWith(w, kit.recoveryKey)).toBe(true);
			expect(copyOpensWith(w, oldKit)).toBe(false);
			w.recoveryKeyText = kit.recoveryKey;
			const state = await readBackupState(w.chat);
			expect(state).toMatchObject({ kind: 'mine', stale: false, replaced: false });
			expect((state as { openableAt: number | null }).openableAt).toEqual(expect.any(Number));
		});
	}
});
