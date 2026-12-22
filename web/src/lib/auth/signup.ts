// Password sign up (DESIGN 4.4.3) with the identity created in the browser first (4.10.2): the
// request carries only the public identity key and the sealed escrow; the seed is saved in this
// browser, under the new user's id, after the account exists, and the recovery key goes to the
// recovery kit and nowhere else.
//
// A reply can be lost after the server created the account. The flow then keeps the pending
// identity in memory (never in storage) and a retry sends the same body: the server answers a
// repeat of the same sign up with 201 for the resume window (DESIGN 4.4.3), so the retry completes the
// sign up, and a 409 then means the name is really taken. The page never signs in on its own.
// Closing or reloading the page loses the pending identity.

import { ApiFailure, api } from '#lib/api/client.ts';
import { passwordProblem } from '#lib/auth/password.ts';
import type { IdentityUpload, Me, Meta } from '#lib/api/types.ts';
import { minutesWords } from '#lib/limits.ts';
import { createIdentity } from '#lib/identity/create.ts';
import { IdentityStoreError, saveIdentitySeed, type StoreErrorKind } from '#lib/identity/store.ts';
import type { IdentityModule } from '#lib/identity/wasm.ts';

export type SignupFields = {
	username: string;
	password: string;
	birthYear: string;
	birthMonth: string; // "01" to "12", empty when not chosen
	terms: boolean;
	inviteCode: string;
};

export type FieldErrors = Partial<
	Record<'username' | 'password' | 'birth' | 'terms' | 'invite', string>
>;

export type SignupResult = {
	me: Me;
	recoveryCodes: string[];
	recoveryKey: string;
	// Set when this browser could not keep the seed; the recovery key then restores it.
	storeFailure: StoreErrorKind | null;
};

// PRD section 6: a browser without WebAssembly sees one line instead of the form.
export const NO_WASM_REASON =
	'Sign up needs WebAssembly to create your chat identity, and this browser does not run it; if you already signed up, you can still sign in.';

// The window comes from GET /meta (`auth.signup_resume_minutes`); without it the sentence names none.
export const unconfirmed = (minutes: number | null | undefined): string =>
	`We could not confirm your account, and it may already exist. Check your connection and press Try again${typeof minutes === 'number' && minutes >= 1 ? ` within ${minutesWords(minutes)} of sending` : ''} to complete it. If you leave or reload this page, it can no longer be completed and the username will show as taken.`;

// Asked before leaving the page while a sent sign up has an unknown outcome.
export const LEAVE_PENDING =
	'Your account may already exist and is not confirmed yet. If you leave, it can no longer be completed from this page and the username will show as taken. Leave anyway?';

// The identity could not be made, so no sign up was sent. The message is fixed text.
export class IdentityFailure extends Error {
	constructor(step: 'load' | 'create') {
		super(
			step === 'load'
				? 'The encryption module could not be loaded, so your account was not created. Check your connection and try again.'
				: 'Your chat identity could not be created in this browser, so your account was not created. Reload the page and try again.'
		);
		this.name = 'IdentityFailure';
	}
}

// The request was sent and no answer, or a server failure, came back: the account may exist.
export class UnconfirmedSignup extends Error {
	constructor(minutes: number | null | undefined = null) {
		super(unconfirmed(minutes));
		this.name = 'UnconfirmedSignup';
	}
}

// The server's rules, and no others: username shape, password of 12 to 128 bytes, birth month
// from 1900-01 to the current month (UTC), terms accepted, an invite code in invite mode.
export function validateSignup(
	f: SignupFields,
	mode: Meta['signup_mode'],
	now: Date = new Date()
): FieldErrors {
	const errors: FieldErrors = {};
	if (f.username === '') errors.username = 'Enter a username.';
	else if (!/^[A-Za-z0-9_.]{3,30}$/.test(f.username))
		errors.username = 'Use 3 to 30 letters, digits, underscores or dots.';

	const password = passwordProblem(f.password, 'Enter a password.');
	if (password) errors.password = password;

	if (!/^\d{4}$/.test(f.birthYear) || !/^(0[1-9]|1[0-2])$/.test(f.birthMonth)) {
		errors.birth = 'Choose the month and enter the year you were born.';
	} else {
		const value = Number(f.birthYear) * 12 + Number(f.birthMonth) - 1;
		const current = now.getUTCFullYear() * 12 + now.getUTCMonth();
		if (value < 1900 * 12 || value > current)
			errors.birth = 'Enter a birth month from January 1900 to this month.';
	}

	if (!f.terms) errors.terms = 'Accept the terms to sign up.';
	if (mode === 'invite' && f.inviteCode.trim() === '') errors.invite = 'Enter your invite code.';
	return errors;
}

type SignupBody = {
	username: string;
	password: string;
	birth_month: string;
	terms_version: number;
	invite_code: string | null;
	identity: IdentityUpload;
};

type Pending = { body: SignupBody; seed: Uint8Array; recoveryKey: string; sent: boolean };

// No answer at all, or a failure of the server or a proxy: the request may have been applied.
function outcomeUnknown(e: unknown): boolean {
	return e instanceof ApiFailure && (e.status === 0 || e.status >= 500);
}

async function keepSeed(userId: string, seed: Uint8Array): Promise<StoreErrorKind | null> {
	try {
		await saveIdentitySeed(userId, seed);
		return null;
	} catch (e) {
		return e instanceof IdentityStoreError ? e.kind : 'unavailable';
	}
}

// One sign up attempt per page, resumable after a lost reply. `pending` is true while a sent
// request has an unknown outcome; the form then resends the same body.
export function signupFlow(load: () => Promise<IdentityModule>) {
	let pending: Pending | null = null;

	function discard(): void {
		pending?.seed.fill(0);
		pending = null;
	}

	async function prepare(f: SignupFields, meta: Meta): Promise<Pending> {
		let mod: IdentityModule;
		try {
			mod = await load();
		} catch {
			throw new IdentityFailure('load');
		}
		let made: ReturnType<typeof createIdentity>;
		try {
			made = createIdentity(mod);
		} catch {
			throw new IdentityFailure('create');
		}
		return {
			body: {
				username: f.username,
				password: f.password,
				birth_month: `${f.birthYear}-${f.birthMonth}`,
				terms_version: meta.terms_version,
				invite_code: meta.signup_mode === 'invite' ? f.inviteCode.trim() : null,
				identity: made.identity
			},
			seed: made.seed,
			recoveryKey: made.recoveryKey,
			sent: false
		};
	}

	return {
		get pending(): boolean {
			return pending !== null && pending.sent;
		},

		// Creates the identity (or reuses the pending one), sends the sign up, then saves the seed.
		// A failure to load or run the module throws IdentityFailure before any request; an unknown
		// outcome throws UnconfirmedSignup and keeps the identity; a refusal discards it and throws
		// the ApiFailure.
		async submit(f: SignupFields, meta: Meta): Promise<SignupResult> {
			pending ??= await prepare(f, meta);
			const p = pending;
			p.sent = true;
			let answer: { me: Me; recovery_codes: string[] };
			try {
				answer = await api('POST', '/auth/signup/password', p.body);
			} catch (e) {
				if (outcomeUnknown(e)) throw new UnconfirmedSignup(meta.limits?.signup_resume_minutes);
				// A refusal, a resend's 409 included: the name is taken or the resume window passed.
				discard();
				throw e;
			}
			const storeFailure = await keepSeed(answer.me.user.id, p.seed);
			const result = {
				me: answer.me,
				recoveryCodes: answer.recovery_codes,
				recoveryKey: p.recoveryKey,
				storeFailure
			};
			discard();
			return result;
		}
	};
}
