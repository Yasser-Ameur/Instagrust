// The rotation of DESIGN 4.10.2, run by an active device that sees `rotation_due` (
// calls it at start, supplies the step up and hosts the kit): a new identity, the rotation
// signed with the old seed, fresh certificates for every device that stays active, a new
// recovery key and escrow, then POST /me/identity/rotate with the step up, and the new recovery
// kit. The server rotates only from the session bound to an active device (DECISIONS Revision
// 43); there is no route to bind a session to a device again, so a browser that is not an active
// device is told to rotate from a device where the user is signed in (Revision 46).

import { api } from '#lib/api/client.ts';
import type { OwnDevice } from '#lib/api/types.ts';
import {
	IdentityChangeError,
	changeFailure,
	changeIdentity,
	changeModule,
	fromBase64,
	newIdentity,
	serverIdentity,
	toBase64,
	type ChangeIO,
	type Made
} from './change.ts';
import { rotationKit, rotationListening } from '#lib/chat/backup_rotation.svelte.ts';
import type { Chat } from '#lib/chat/conversations.ts';
import { identitySeed } from './store.ts';

export { CERTIFICATE_MS } from './change.ts';

// `password`: the step up, or null after a passkey step up on this session.
// `openChat`: how the backup opens a chat of its own on a page with none; set by tests only.
export type RotateIO = ChangeIO & {
	password: string | null;
	openChat?: (userId: string) => Promise<Chat>;
};

// The backup follows the rotation. An upkeep that listens on this page does it; on a page with none
// (the device page) the rotation flow calls the backup itself, loaded only now. Nothing waits for it.
async function backupFollows(
	userId: string,
	recoveryKey: string,
	openChat?: RotateIO['openChat']
): Promise<void> {
	const listening = rotationListening();
	const held = rotationKit(userId, recoveryKey);
	// The key is held in backup_rotation.svelte.ts now: this frame keeps no copy while the request hangs.
	recoveryKey = '';
	await held;
	if (listening) return;
	try {
		const backup = await import('#lib/chat/backup.ts');
		await backup.backupAfterRotation(userId, openChat);
	} catch {
		// The backup says for itself what it could not do.
	}
}

export function rotateIdentity(deviceId: string, io: RotateIO): Promise<void> {
	// The new recovery key goes to the backup before the kit is shown, so a device that keeps the
	// backup seals the next one under it (DECISIONS Revision 75). The kit never waits for the
	// upload: the key is handed over at once and the backup follows on its own.
	const showKit: RotateIO['showKit'] = async (kit) => {
		if (kit.kind === 'rotate') void backupFollows(io.userId, kit.recoveryKey, io.openChat);
		return io.showKit(kit);
	};
	const wrapped = { ...io, showKit };
	return changeIdentity(wrapped, { password: io.password, code: null }, () =>
		make(deviceId, wrapped)
	);
}

async function make(deviceId: string, io: RotateIO): Promise<Made> {
	const { userId } = io;
	const mod = await changeModule(io);
	let old: Uint8Array | null;
	try {
		old = await identitySeed(userId);
	} catch (e) {
		throw changeFailure('rotate', e, null);
	}
	if (!old) throw new IdentityChangeError('no_seed');
	try {
		const current = await serverIdentity(io.userId);
		if (!current) throw new IdentityChangeError('no_identity');
		let devices: OwnDevice[];
		try {
			devices = await api<OwnDevice[]>('GET', '/me/devices');
		} catch (e) {
			throw changeFailure('rotate', e, null);
		}
		if (!devices.some((d) => d.id === deviceId && d.state === 'active'))
			throw new IdentityChangeError('not_device');

		// Steps 1 and 4: the new identity with its own recovery key and escrow.
		const made = newIdentity(mod);
		const newKey = fromBase64(made.identity.identity_key);
		const newSeq = current.seq + 1;
		try {
			// Step 2: signed with the seed this browser holds, which must be the server's current
			// identity, or the server refuses the signature.
			const signature = mod.sign_rotation(old, userId, BigInt(newSeq), newKey);
			if (!mod.verify_rotation(fromBase64(current.key), userId, BigInt(newSeq), newKey, signature))
				throw new IdentityChangeError('stale');
			// Step 3, the certificates, is made at each send (change.ts); step 5 is the send.
			return {
				kind: 'rotate',
				base: current,
				request: {
					new_identity: made.identity,
					new_seq: newSeq,
					rotation_signature: toBase64(signature)
				},
				made
			};
		} catch (e) {
			made.seed.fill(0);
			throw e instanceof IdentityChangeError ? e : new IdentityChangeError('module');
		}
	} finally {
		old.fill(0);
	}
}
