// Passkey sign up (DESIGN 4.4.3, DECISIONS Revisions 26 and 33). The identity is made in the
// browser exactly as for a password sign up (createIdentity, DESIGN 4.10.2); the start seals its
// upload into the challenge token and the finish writes the user with it.
//
// The user id is minted by the start and read from options.user.id. Before the finish leaves,
// the identity is written to the seed store as pending under that id, so a lost or unreadable
// reply, a reload or a closed tab cannot lose it. It is dropped only on an answer that proves no
// account was made. A finish of unknown outcome is settled by a passkey sign in: as the minted
// id, it completes the sign up; refused or as another account, nothing is lost and the sign in
// is offered again. Any later passkey sign in as that id completes it too (pending.ts).

import { ApiFailure, api } from '#lib/api/client.ts';
import type { IdentityUpload, Me, Meta } from '#lib/api/types.ts';
import { createIdentity } from '#lib/identity/create.ts';
import { dropPendingIdentity, savePendingIdentity } from '#lib/identity/store.ts';
import type { IdentityModule } from '#lib/identity/wasm.ts';
import { IdentityFailure, type SignupFields, type SignupResult } from '#lib/auth/signup.ts';
import { passkeySignIn } from '../ceremonies.ts';
import { keepSeed } from '../pending.ts';
import {
	PasskeyUnsupported,
	createCredential,
	passkeySupported,
	userIdFromOptions,
	type WebAuthnHost
} from '../webauthn.ts';

export type PasskeySignupFields = Omit<SignupFields, 'password'>;

// The finish may have made the account: sign in with the new passkey to find out.
export class SignupUnconfirmed extends Error {
	constructor() {
		super('the sign up may have been made');
		this.name = 'SignupUnconfirmed';
	}
}

// The finish answered 404: the token expired or the server restarted, and nothing was saved.
export class SignupExpired extends Error {
	constructor() {
		super('the sign up token expired');
		this.name = 'SignupExpired';
	}
}

// The finish refused after the browser made a passkey, which no account now holds.
export class RefusedAfterPasskey extends Error {
	failure: ApiFailure;
	constructor(failure: ApiFailure) {
		super(failure.message);
		this.name = 'RefusedAfterPasskey';
		this.failure = failure;
	}
}

// The sign in after an unconfirmed finish reached an account this sign up did not make. The new
// account may still exist.
export class OtherAccount extends Error {
	constructor() {
		super('signed in to another account');
		this.name = 'OtherAccount';
	}
}

// The sign in after an unconfirmed finish was refused. The new account may still exist.
export class SettleRefused extends Error {
	constructor() {
		super('the settling sign in was refused');
		this.name = 'SettleRefused';
	}
}

type Pending = {
	identity: IdentityUpload;
	seed: Uint8Array;
	recoveryKey: string;
	// The user id the start minted, once a finish was sent with this identity.
	userId: string | null;
};

type Started = { challenge_id: string; options: Record<string, unknown> };

// An answer that proves the finish made no account: a refusal before anything was written. A 409
// may be a replay of a finish that did, and anything else (no answer, a 5xx, a 2xx whose body
// cannot be read) leaves the outcome unknown.
function definiteRefusal(e: unknown): e is ApiFailure {
	return e instanceof ApiFailure && e.status >= 400 && e.status < 500 && e.code !== 'conflict';
}

export function passkeySignupFlow(
	load: () => Promise<IdentityModule>,
	win: WebAuthnHost = globalThis as unknown as WebAuthnHost
) {
	let pending: Pending | null = null;

	// Zeroes the identity in memory. A pending record in the seed store is left alone.
	function discard(): void {
		pending?.seed.fill(0);
		pending = null;
	}

	async function identity(): Promise<Pending> {
		if (pending) return pending;
		let mod: IdentityModule;
		try {
			mod = await load();
		} catch {
			throw new IdentityFailure('load');
		}
		try {
			const made = createIdentity(mod);
			pending = { ...made, userId: null };
			return pending;
		} catch {
			throw new IdentityFailure('create');
		}
	}

	return {
		// Starts the ceremony, asks the browser for a passkey, finishes, and saves the seed. Before
		// the finish is sent, a failure keeps the identity for the next try (the start writes
		// nothing). After it: success, an unknown outcome (SignupUnconfirmed, identity kept for the
		// sign in that settles it), or a definite refusal that drops it.
		async submit(f: PasskeySignupFields, meta: Meta): Promise<SignupResult> {
			if (!passkeySupported(win)) throw new PasskeyUnsupported();
			const p = await identity();
			const start = await api<Started>('POST', '/auth/signup/passkey/start', {
				username: f.username,
				birth_month: `${f.birthYear}-${f.birthMonth}`,
				terms_version: meta.terms_version,
				invite_code: meta.signup_mode === 'invite' ? f.inviteCode.trim() : null,
				identity: p.identity
			});
			const credential = await createCredential(start.options, win);
			const minted = userIdFromOptions(start.options);
			// Without a minted id no sign in could be matched to this sign up: send nothing.
			if (minted === null) throw new RefusedAfterPasskey(new ApiFailure('internal', 0, ''));
			p.userId = minted;
			// A browser that cannot store it keeps it in memory only, as it could not keep the seed.
			await savePendingIdentity(minted, p.seed, p.recoveryKey).catch(() => {});
			let answer: { me: Me; recovery_codes: string[] };
			try {
				answer = await api('POST', '/auth/signup/passkey/finish', {
					challenge_id: start.challenge_id,
					credential
				});
			} catch (e) {
				if (!definiteRefusal(e)) throw new SignupUnconfirmed();
				await dropPendingIdentity(minted).catch(() => {});
				if (e.code === 'rate_limited') {
					// Nothing was made: the same identity goes with the next try.
					p.userId = null;
					throw e;
				}
				discard();
				if (e.code === 'not_found') throw new SignupExpired();
				throw new RefusedAfterPasskey(e);
			}
			// A 201 naming another user than the one minted saves nothing; the sign in settles it.
			if (answer?.me?.user?.id !== minted || !Array.isArray(answer.recovery_codes))
				throw new SignupUnconfirmed();
			return complete(answer.me, answer.recovery_codes);
		},

		// After SignupUnconfirmed: a passkey sign in. As the minted id, the sign up is completed and
		// its kit returned, without recovery codes. Refused (SettleRefused) or as another account
		// (OtherAccount), the identity is kept and the sign in may be tried again.
		async signIn(): Promise<SignupResult> {
			let me: Me;
			try {
				me = await passkeySignIn(win);
			} catch (e) {
				if (e instanceof ApiFailure && e.code === 'invalid_credentials') throw new SettleRefused();
				throw e;
			}
			if (!pending || me.user.id !== pending.userId) throw new OtherAccount();
			return complete(me, []);
		},

		// Zeroes the identity in memory: the next try makes a new one. A sign up whose finish was
		// sent stays in the seed store for a later sign in.
		restart: discard
	};

	async function complete(me: Me, recoveryCodes: string[]): Promise<SignupResult> {
		const p = pending!;
		const storeFailure = await keepSeed(me.user.id, p.seed);
		if (storeFailure === null) await dropPendingIdentity(me.user.id).catch(() => {});
		const result = { me, recoveryCodes, recoveryKey: p.recoveryKey, storeFailure };
		discard();
		return result;
	}
}
