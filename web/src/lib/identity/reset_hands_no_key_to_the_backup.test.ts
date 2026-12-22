// What a reset by recovery code hands to the backup. A rotation holds its
// new recovery key in memory for the backup device (DECISIONS Revision 75). A reset does not: it
// revokes every device, including the one that kept the backup, and leaves this browser with a
// session and no device, so no device is left to seal under the new key. The backup then waits for
// a device to take it over with the new recovery key. This test pins that state, so a change to it
// is a decision and not an accident.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { rotationHeld } from '#lib/chat/backup_rotation.svelte.ts';
import { FakeIndexedDB } from './fake-indexeddb.ts';
import { fakeModule, keyPair } from './fake-mls.ts';
import { FakeServer } from './fake-server.ts';
import { saveIdentitySeed } from './store.ts';
import { resetIdentity } from './reset.ts';
import type { ChangeKit } from './change.ts';

const USER = '7310000000000001';
const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');

beforeEach(async () => {
	vi.stubGlobal('indexedDB', new FakeIndexedDB());
	const old = keyPair();
	await saveIdentitySeed(USER, old.seed);
	const server = new FakeServer(b64(old.public), 3);
	server.install();
});
afterEach(() => vi.unstubAllGlobals());

describe('a reset and the backup', () => {
	it('shows a reset kit and holds no recovery key for any device', async () => {
		const kits: ChangeKit[] = [];
		await resetIdentity({
			userId: USER,
			password: 'pw',
			recoveryCode: null,
			module: async () => fakeModule(),
			showKit: async (kit) => (kits.push(kit), true)
		});
		expect(kits.map((k) => k.kind)).toEqual(['reset']);
		expect(rotationHeld(USER)).toBe(false);
	});
});
