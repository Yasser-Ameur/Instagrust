// A passkey sign up whose outcome was never known leaves its identity in the seed store under the
// user id the start minted (DECISIONS Revision 33). Any passkey sign in as that id completes it:
// the seed becomes the saved identity and the recovery kit is shown, without recovery codes,
// which went with the lost reply.

import type { Me } from '#lib/api/types.ts';
import type { SignupResult } from '#lib/auth/signup.ts';
import {
	IdentityStoreError,
	dropPendingIdentity,
	pendingIdentities,
	pendingIdentity,
	saveIdentitySeed,
	type StoreErrorKind
} from '#lib/identity/store.ts';

// How long a record waits for a sign in before it is dropped.
export const PENDING_DAYS = 30;

export async function keepSeed(userId: string, seed: Uint8Array): Promise<StoreErrorKind | null> {
	try {
		await saveIdentitySeed(userId, seed);
		return null;
	} catch (e) {
		return e instanceof IdentityStoreError ? e.kind : 'unavailable';
	}
}

// The kit of the pending sign up of `me`, once its seed is saved, or null when there is none.
// The record is dropped only once the seed is kept.
export async function completePending(me: Me): Promise<SignupResult | null> {
	const pending = await pendingIdentity(me.user.id).catch(() => null);
	if (!pending) return null;
	const storeFailure = await keepSeed(me.user.id, pending.seed);
	pending.seed.fill(0);
	if (storeFailure === null) await dropPendingIdentity(me.user.id).catch(() => {});
	return { me, recoveryCodes: [], recoveryKey: pending.recoveryKey, storeFailure };
}

// Drops the records older than PENDING_DAYS and answers how many are left.
export async function pendingSignups(now = Date.now()): Promise<number> {
	const all = await pendingIdentities().catch(() => []);
	let left = 0;
	for (const { userId, at } of all) {
		if (now - at > PENDING_DAYS * 86_400_000) await dropPendingIdentity(userId).catch(() => {});
		else left++;
	}
	return left;
}
