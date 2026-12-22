// What a device that does not keep the backup says about it (DESIGN 4.10.9, DECISIONS Revision 75): an escrow it cannot read is unknown, never "no problem", and a salt with
// no marker predates the kit once the identity is past its first sequence.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { enableBackup, readBackupState } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { recoveredBrowser, rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';
import { toBase64 } from './mls.ts';

afterEach(async () => {
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };

async function twoDevices() {
	const w = await rotatingWorld();
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	const b = await recoveredBrowser(w);
	return { w, b };
}

describe.skipIf(!wasmBuilt)('a device that does not keep the backup', { timeout: 60_000 }, () => {
	it('says unknown when the escrow cannot be read, and not that the kit is fine', async () => {
		const { w, b } = await twoDevices();
		w.link.before = (_method, path) => {
			if (path === '/me/identity/escrow') throw new TypeError('offline');
		};
		const state = await b.with((chat) => readBackupState(chat));
		expect(state).toMatchObject({ kind: 'other', unknown: true, predatesKit: false });
	});

	it('does not say unknown when the escrow is read', async () => {
		const { b } = await twoDevices();
		const state = await b.with((chat) => readBackupState(chat));
		expect(state).toMatchObject({ kind: 'other', unknown: false, predatesKit: false });
	});

	it('takes a salt with no marker as made before the kit when the identity is past sequence 1', async () => {
		const { w, b } = await twoDevices();
		w.link.backup = { ...w.link.backup!, kdf_salt: toBase64(new Uint8Array(16).fill(5)) };
		expect(await b.with((chat) => readBackupState(chat))).toMatchObject({
			kind: 'other',
			predatesKit: false
		});
		w.server.base.seq = 2;
		expect(await b.with((chat) => readBackupState(chat))).toMatchObject({
			kind: 'other',
			predatesKit: true
		});
	});
});
