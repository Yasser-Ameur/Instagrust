// Backups are off until the user turns them on, and they are turned on only after both warnings
// of THREAT-MODEL 7 and PRD R34 were acknowledged: losing every device and the recovery key loses
// the history, and attachments the server no longer holds are not restored. Nothing leaves before
// that.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { BACKUP_WARNINGS, enableBackup, readBackupState } from './backup.ts';
import { linkWorld } from './link-fakes.ts';
import { legalMeta } from '../../../test/fixtures/legal_meta.ts';
import { BACKUP_TEXT } from '../../routes/(app)/settings/backup/words.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const both = { history: true, attachments: true };

async function world() {
	const w = await linkWorld();
	return { w, key: w.recoveryKeyText };
}

describe('turning backups on', { timeout: 30_000 }, () => {
	it('is off by default', async () => {
		const { w } = await world();
		expect(await readBackupState(w.chat)).toEqual({ kind: 'off' });
		expect(w.link.backup).toBeNull();
	});

	it('says both warnings in plain words', () => {
		expect(BACKUP_WARNINGS.history).toMatch(/every device/);
		expect(BACKUP_WARNINGS.history).toMatch(/recovery key/);
		expect(BACKUP_WARNINGS.history).toMatch(/history/);
		expect(BACKUP_WARNINGS.attachments(legalMeta())).toMatch(/not restored/);
		const texts = [BACKUP_WARNINGS.history, BACKUP_WARNINGS.attachments(legalMeta())];
		for (const text of texts) expect(text).not.toMatch(/ [-–—] |[–—]/);
	});

	it('says how long an attachment stays as the server is set, and no span without an answer', () => {
		const meta = legalMeta();
		expect(BACKUP_WARNINGS.attachments(meta)).toContain('older than 14 days are no longer');
		expect(BACKUP_TEXT.restoreLead(meta)).toContain(
			'Attachments older than 14 days are not restored'
		);
		const year = legalMeta({
			retention: { ...meta.retention!, chat_message_days: 365 }
		});
		expect(BACKUP_WARNINGS.attachments(year)).toContain('older than 1 year are');
		for (const none of [null, undefined, legalMeta({ retention: undefined })]) {
			expect(BACKUP_WARNINGS.attachments(none)).toMatch(/^Older attachments may no longer/);
			expect(BACKUP_WARNINGS.attachments(none)).not.toMatch(/\d/);
			expect(BACKUP_TEXT.restoreLead(none)).toMatch(/Older attachments are not restored/);
			expect(BACKUP_TEXT.restoreLead(none)).not.toMatch(/\d/);
		}
	});

	for (const [name, acknowledged] of [
		['neither warning', { history: false, attachments: false }],
		['only the history warning', { history: true, attachments: false }],
		['only the attachment warning', { history: false, attachments: true }]
	] as const)
		it(`refuses with ${name} acknowledged, before any request leaves`, async () => {
			const { w, key } = await world();
			const before = w.link.seen.length;
			await expect(enableBackup(w.chat, { recoveryKey: key, acknowledged })).rejects.toMatchObject({
				kind: 'warnings'
			});
			expect(w.link.seen.length).toBe(before);
			expect(w.link.backup).toBeNull();
			expect(await w.store.get('backup')).toBeNull();
		});

	it('turns on with both acknowledged, names this device and uploads at once', async () => {
		const { w, key } = await world();
		await enableBackup(w.chat, { recoveryKey: key, acknowledged: both });
		expect(w.link.backup?.device_id).toBe(w.chat.deviceId);
		expect(w.link.backup?.format_version).toBe(1);
		const state = await readBackupState(w.chat);
		expect(state.kind).toBe('mine');
	});

	it('refuses a recovery key that does not open the escrow, uploading nothing', async () => {
		const { w, key } = await world();
		const wrong = '1' + key.slice(1);
		await expect(
			enableBackup(w.chat, { recoveryKey: wrong, acknowledged: both })
		).rejects.toMatchObject({ kind: 'wrong_key' });
		expect(w.link.backup).toBeNull();
		expect(w.link.seen.some((r) => r.url.includes('/uploads'))).toBe(false);
		expect(await w.store.get('backup')).toBeNull();
	});

	it('refuses text that is not a recovery key', async () => {
		const { w } = await world();
		const parse = w.mod.recovery_key_parse;
		w.mod.recovery_key_parse = (t: string) => {
			if (!/^[0-9A-Z]{52}$/.test(t)) throw new Error('not a key');
			return parse(t);
		};
		await expect(
			enableBackup(w.chat, { recoveryKey: 'nope', acknowledged: both })
		).rejects.toMatchObject({ kind: 'bad_key' });
		expect(w.link.backup).toBeNull();
	});
});
