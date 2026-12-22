// The states of the backup page where this device keeps the backup, rendered on the server build
// of Svelte (the project's tests cannot mount a component in a browser). A date is shown as
// openable only for a verified copy, and a sentence is printed once.
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { BackupState } from '#lib/chat/backup.ts';
import MineStatus from './MineStatus.svelte';
import { BACKUP_TEXT as T } from './words.ts';

type Mine = Extract<BackupState, { kind: 'mine' }>;
const base: Mine = {
	kind: 'mine',
	updatedAt: '2026-12-01T10:00:00Z',
	byteSize: 4096,
	openableAt: null,
	stale: false,
	legacy: false,
	unknown: false,
	missing: false,
	replaced: false,
	olderCopy: false,
	unregistered: false,
	unverified: false
};
const html = (state: Partial<Mine>) =>
	render(MineStatus, { props: { backup: { ...base, ...state } } }).body;
const count = (text: string, needle: string) => text.split(needle).length - 1;
const AT = Date.UTC(2026, 11, 1, 10, 0, 0);

describe('the status of a backup this device keeps', () => {
	it('shows the date as openable for a verified copy, with no alert', () => {
		const out = html({ openableAt: AT });
		expect(out).toContain('2026');
		expect(out).not.toContain('role="alert"');
		expect(out).not.toContain(T.lastGone);
		expect(out).not.toContain(T.lastNone);
	});

	it('says none on the server beside a replaced copy, never a date', () => {
		const out = html({ replaced: true });
		expect(out).toContain(T.replaced);
		expect(out).toContain(T.lastGone);
	});

	it('says not known beside an unverified copy', () => {
		const out = html({ unverified: true });
		expect(out).toContain(T.unverified);
		expect(out).toContain(T.lastUnknown);
	});

	it('says not known when the kit could not be checked', () => {
		const out = html({ unknown: true });
		expect(out).toContain(T.unknownKit);
		expect(out).toContain(T.lastUnknown);
	});

	it('prints the missing sentence once, and no size', () => {
		const out = html({ missing: true });
		expect(count(out, T.missing)).toBe(1);
		expect(out).not.toContain(T.size);
	});

	it('says the copy is older than the new key, not that it is not the last one', () => {
		const out = html({ olderCopy: true });
		expect(out).toContain(T.olderCopy);
		expect(out).not.toContain(T.replaced);
	});

	it('says the new backup is not registered yet, with none on the server', () => {
		const out = html({ unregistered: true, missing: false });
		expect(out).toContain(T.unregistered);
		expect(out).toContain(T.lastGone);
	});

	it('says none yet when nothing was made and nothing is wrong', () => {
		expect(html({})).toContain(T.lastNone);
	});
});
