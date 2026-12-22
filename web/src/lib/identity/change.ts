// What a rotation and a reset share (DESIGN 4.10.2, DECISIONS Revision 46): the order that never
// loses a seed the server holds the public half of, the settling of a change against the server,
// and the sentence for every refusal. The server's own message is never shown.
//
// The order: (1) the new seed and recovery key go to a record of their own (change-store.ts,
// `change:<user id>:<n>`) before the request leaves, with the user it is for and the base it is aimed
// at (the seq and key the server held), and the user's seed record is left alone. (2) A 2xx
// replaces the user's seed record with the new seed. Any other answer, or none, settles: the
// server is asked which identity it holds now. A record ends in two ways only: (a) the server
// holds its key, so the change landed: the seed is replaced, the kit shown, and the record
// dropped once the kit is confirmed; (b) the server moved past the base to another key, so the
// request can never land: the record is dropped. While the server stands at the base the record
// stays, whatever the answer said, since a second copy of a request that landed answers 409 or
// 422; the change offered then is that record sent again with a fresh step up, which (a) settles
// if it landed already. When that resend is refused and the server still stands at the base, a
// reset may supersede it: a record of its own aimed at the same base, the stuck one kept. Both
// aim at one seq, so the server lets one land, and the other ends by (b). No clock is read for
// any of this. (3) Every decision rests on the escrow answer, which names its user; under
// another user's session nothing is settled, dropped or replaced. (4) The Web Lock covers the
// settle, the send and the replace, not the kit.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { Me, OwnDevice } from '#lib/api/types.ts';
import { retryWait } from '#lib/auth/errors.ts';
import { hoursWords, resetSessionHours } from '#lib/limits.ts';
import { createIdentity, type NewIdentity } from './create.ts';
import {
	dropIdentityChange,
	identityChange,
	identityChanges,
	replaceIdentitySeedFrom,
	saveIdentityChange,
	type IdentityChange,
	type IdentityChangeBase,
	type IdentityChangeMeta
} from './change-store.ts';
import { IdentityStoreError, storeErrorSentence, type StoreErrorKind } from './store.ts';
import { loadIdentityModule, type IdentityModule } from './wasm.ts';

export type ChangeKind = 'rotate' | 'reset';

// The sn-mls functions a change calls, with the crate's i64 as BigInt (DESIGN 4.2.14).
export type ChangeModule = IdentityModule & {
	sign_rotation(
		oldSeed: Uint8Array,
		userId: string,
		newSeq: bigint,
		newIdentityKey: Uint8Array
	): Uint8Array;
	verify_rotation(
		oldIdentityKey: Uint8Array,
		userId: string,
		newSeq: bigint,
		newIdentityKey: Uint8Array,
		signature: Uint8Array
	): boolean;
	sign_device_certificate(
		identitySeed: Uint8Array,
		userId: string,
		deviceId: string,
		signatureKey: Uint8Array,
		issuedAtMs: bigint,
		expiresAtMs: bigint
	): Uint8Array;
};

// The kit to show once a change landed. `earlier`: it is a change of an earlier visit, settled
// now. `storeFailure`: the new seed could not be stored, so the record stays for the next settle.
// `revoked`: the names of devices the rotation signed out, added while it ran.
export type ChangeKit = {
	kind: ChangeKind;
	recoveryKey: string;
	earlier: boolean;
	storeFailure: StoreErrorKind | null;
	revoked: string[];
};

export type ChangeIO = {
	userId: string;
	// Resolves true once the user confirmed the kit, false when the page went before that; the
	// record is dropped on true only, so the kit is offered again on the next visit.
	showKit: (kit: ChangeKit) => Promise<boolean>;
	module?: () => Promise<ChangeModule>;
};

// The longest certificate the server accepts (chat.certificate_days, at most 14).
export const CERTIFICATE_MS = 14 * 86_400_000;

export const SENTENCES = {
	step_up: 'Your confirmation has run out. Confirm again to go on.',
	reconfirm:
		'The reset was not confirmed. Confirm again, with a recovery code you have not used yet.',
	// Said with the session age GET /meta publishes (`codeNeeded`).
	code_needed: 'Confirm again, and enter one of your recovery codes as well.',
	wrong_password: 'Wrong password.',
	wrong_secret: 'Wrong password or recovery code, or the code was used already.',
	signed_out: 'You are signed out. Sign in again.',
	other_user:
		'This browser is now signed in to another account, so nothing was changed. Sign in to the account you started with to finish.',
	forbidden: 'This account cannot make this change right now.',
	not_device:
		'This browser is not one of your active devices, so it cannot change your chat key. Change it from a device where you are signed in.',
	no_seed:
		'This browser does not hold your chat key, so it cannot change it. Change it from another of your devices, or reset your identity if none is left.',
	stale:
		'The chat key in this browser is out of date, so it cannot sign the change. Change it from a device where you are signed in.',
	no_identity: 'Your account has no chat key yet, so there is nothing to change.',
	changed:
		'Your chat key changed somewhere else just now, so nothing was changed here. Reload the page to see where things stand.',
	changed_code:
		'Your chat key changed somewhere else just now, so nothing was changed here. The recovery code you entered may be used up. Reload the page to see where things stand.',
	clock:
		'The server did not accept the new device certificates. The clock on this device may be wrong. Check it, then confirm again.',
	refused: 'The new chat key was not accepted, and nothing was changed.',
	rate: 'Too many attempts. Try again later.',
	unreachable: 'The server could not be reached. Check your connection and try again.',
	unknown:
		'The server did not confirm the change. This browser keeps the new key. Confirm again to finish the change.',
	pending: 'An earlier change of your chat key did not finish. Confirm again to finish it.',
	unreadable:
		'An earlier change of your chat key is stored in this browser but cannot be read. Set it aside to start again. It is kept, not deleted.',
	unchecked:
		'An earlier change of your chat key could not be checked just now. It is kept in this browser. Check again in a moment.',
	elsewhere: 'This change was finished in another tab or window. Reload this page.',
	busy: 'Your chat key is being changed in another tab or window. Wait for it to finish, then reload this page.',
	stuck:
		'That earlier change cannot go through from here. You can start a reset instead. The earlier change stays in this browser until the server settles one of them.',
	store: 'This browser could not keep the new chat key, so nothing was changed.',
	module:
		'The encryption module could not be loaded, so nothing was changed. Check your connection and try again.'
} as const;

export type FailureKind = keyof typeof SENTENCES;

// The sentence for a reset refused on a young session, with the age from GET /meta, or none.
export const codeNeeded = (hours: number | null | undefined): string =>
	`${SENTENCES.code_needed} ${
		typeof hours === 'number' && hours >= 1
			? `A session less than ${hoursWords(hours)} old needs one for a reset.`
			: 'A recent session needs one for a reset.'
	}`;

function sentenceFor(kind: FailureKind): string {
	return kind === 'code_needed' ? codeNeeded(resetSessionHours()) : SENTENCES[kind];
}

export class IdentityChangeError extends Error {
	kind: FailureKind;
	// The resend of a record was refused and the server still stands at its base: a reset may
	// supersede it.
	stuck = false;
	constructor(kind: FailureKind, sentence: string = sentenceFor(kind)) {
		super(sentence);
		this.name = 'IdentityChangeError';
		this.kind = kind;
	}
}

// The refusals a resend meets again whatever the step up: a device since revoked, a clock or a
// key the server does not accept.
const STUCK: FailureKind[] = ['not_device', 'clock', 'refused'];

// A 2xx whose change the server's identity does not show.
const NOT_CONFIRMED = new Error('not confirmed by the server');

// What the step up was: the password (null after a passkey step up) and the recovery code sent.
export type Sent = { password: string | null; code: string | null };

// The refusal of a read made before anything was sent, or of the change itself.
export function changeFailure(
	kind: ChangeKind,
	failure: unknown,
	sent: Sent | null
): IdentityChangeError {
	if (failure instanceof IdentityChangeError) return failure;
	if (failure instanceof IdentityStoreError)
		return new IdentityChangeError(
			'store',
			`${storeErrorSentence(failure.kind)} Nothing was changed.`
		);
	// No answer, a 5xx, or a 2xx whose body cannot be read: the change may have landed.
	if (
		!(failure instanceof ApiFailure) ||
		failure.status === 0 ||
		failure.status < 300 ||
		failure.status >= 500
	)
		return new IdentityChangeError(sent ? 'unknown' : 'unreachable');
	const wait = retryWait(failure);
	if (wait) return new IdentityChangeError('rate', wait.words);
	switch (failure.status) {
		case 401:
			if (failure.code === 'invalid_credentials')
				return new IdentityChangeError(sent?.code ? 'wrong_secret' : 'wrong_password');
			return new IdentityChangeError('signed_out');
		case 403:
			if (failure.code !== 'step_up_required') return new IdentityChangeError('forbidden');
			// A reset sent without a code, after a password or a passkey: the session may be too
			// young for a reset without one. With a code and a password just checked, nothing ran
			// out: it asks to confirm again, with an unused code since this one may be spent. With a
			// code after a passkey, the passkey step up ran out.
			if (kind === 'reset' && sent !== null && !sent.code)
				return new IdentityChangeError('code_needed');
			if (kind === 'reset' && sent !== null && sent.password !== null)
				return new IdentityChangeError('reconfirm');
			return new IdentityChangeError('step_up');
		case 404:
			return new IdentityChangeError(kind === 'rotate' ? 'not_device' : 'no_identity');
		case 409:
			// Two resets that raced both passed the check made before the code is spent, so the
			// one that lost may have spent its code (ADR-49 spends it in a transaction of its own).
			return new IdentityChangeError(kind === 'reset' && sent?.code ? 'changed_code' : 'changed');
		case 422:
			return new IdentityChangeError(kind === 'rotate' ? 'clock' : 'refused');
	}
	return new IdentityChangeError('refused');
}

export async function changeModule(io: ChangeIO): Promise<ChangeModule> {
	try {
		return await (io.module ?? (loadIdentityModule as () => Promise<ChangeModule>))();
	} catch {
		throw new IdentityChangeError('module');
	}
}

export function newIdentity(mod: ChangeModule): NewIdentity {
	try {
		return createIdentity(mod);
	} catch {
		throw new IdentityChangeError('module');
	}
}

export const fromBase64 = (text: string): Uint8Array =>
	Uint8Array.from(atob(text), (c) => c.charCodeAt(0));

export function toBase64(bytes: Uint8Array): string {
	let text = '';
	for (const b of bytes) text += String.fromCharCode(b);
	return btoa(text);
}

function sameKey(a: string, b: string): boolean {
	try {
		const x = fromBase64(a);
		const y = fromBase64(b);
		return x.length === y.length && x.every((v, i) => v === y[i]);
	} catch {
		return false;
	}
}

// One change at a time per user across this browser's tabs, where the browser has Web Locks; a
// lock is released when its tab dies. Without them the server's seq checks let one change land.
export function withChangeLock<T>(userId: string, work: () => Promise<T>): Promise<T> {
	const locks = typeof navigator === 'object' ? navigator.locks : undefined;
	if (!locks) return work();
	return locks.request(`sn-identity-change:${userId}`, work) as Promise<T>;
}

// The signed-in user, read from the server and never from cached state; stops unless it is the
// user the change is for. An early courtesy check only: the reads that decide name their user.
async function checkUser(io: ChangeIO): Promise<void> {
	let me: Me;
	try {
		me = await api<Me>('GET', '/me');
	} catch (e) {
		throw changeFailure('rotate', e, null);
	}
	if (me.user.id !== io.userId) throw new IdentityChangeError('other_user');
}

// The identity the server holds now for `userId`, or null when the account has none. The answer
// names the session's user, and one for any other user stops here: every decision on a change
// rests on this one read, never on GET /me before it, since another tab may sign in between two
// requests (DECISIONS Revision 46).
export async function serverIdentity(userId: string): Promise<IdentityChangeBase | null> {
	let held: { user_id?: string; identity_key: string; seq: number };
	try {
		held = await api<typeof held>('GET', '/me/identity/escrow');
	} catch (e) {
		if (e instanceof ApiFailure && e.status === 404) return null;
		throw changeFailure('rotate', e, null);
	}
	if (held.user_id !== userId) throw new IdentityChangeError('other_user');
	return { seq: held.seq, key: held.identity_key };
}

// Replaces the user's seed with the seed of the record `name`, only when a read of the server
// made now shows that record's key; null when it does not, or when another tab settled the record
// meanwhile. Never on the strength of an answer: a tab held after its answer while another
// change landed writes nothing. The record itself stays until the kit is confirmed.
async function replaceSeed(
	io: ChangeIO,
	name: string,
	change: IdentityChange,
	earlier: boolean
): Promise<ChangeKit | null> {
	try {
		const held = await serverIdentity(io.userId);
		if (!held || !sameKey(held.key, change.identityKey)) return null;
		let storeFailure: StoreErrorKind | null = null;
		try {
			if (!(await replaceIdentitySeedFrom(name, io.userId, change.seed))) return null;
		} catch (e) {
			storeFailure = e instanceof IdentityStoreError ? e.kind : 'unavailable';
		}
		return {
			kind: change.kind,
			recoveryKey: change.recoveryKey,
			earlier,
			storeFailure,
			revoked: []
		};
	} finally {
		change.seed.fill(0);
	}
}

type Finished = { kit: ChangeKit; name: string };

type Settled =
	| { state: 'none' }
	| { state: 'dropped' }
	| { state: 'waiting'; meta: IdentityChangeMeta; names: string[] }
	| { state: 'unreadable' }
	| ({ state: 'finished' } & Finished);

// Opens a record and zeroes its seed, or says it does not open.
async function opens(name: string): Promise<boolean> {
	try {
		(await identityChange(name))?.seed.fill(0);
		return true;
	} catch (e) {
		if (e instanceof IdentityStoreError && e.kind === 'unreadable') return false;
		throw changeFailure('rotate', e, null);
	}
}

// Settles the user's records against the server, each by rules (a) and (b) at the top. Run
// under withChangeLock. With no record in this browser, no request is made.
async function settle(io: ChangeIO, earlier: boolean): Promise<Settled> {
	let metas: IdentityChangeMeta[];
	try {
		metas = await identityChanges(io.userId);
	} catch (e) {
		throw changeFailure('rotate', e, null);
	}
	if (metas.length === 0) return { state: 'none' };
	const held = await serverIdentity(io.userId);
	if (held === null)
		return { state: 'waiting', meta: metas[metas.length - 1], names: metas.map((m) => m.name) };
	const landed = metas.find((m) => sameKey(held.key, m.identityKey));
	const left: IdentityChangeMeta[] = [];
	for (const m of metas) {
		if (m === landed) continue;
		if (held.seq !== m.base.seq || !sameKey(held.key, m.base.key)) await dropIdentityChange(m.name);
		else left.push(m);
	}
	if (landed) {
		let change: IdentityChange | null;
		try {
			change = await identityChange(landed.name);
		} catch (e) {
			if (e instanceof IdentityStoreError && e.kind === 'unreadable')
				return { state: 'unreadable' };
			throw changeFailure('rotate', e, null);
		}
		if (!change) return { state: 'none' };
		const kit = await replaceSeed(io, landed.name, change, earlier);
		return kit ? { state: 'finished', kit, name: landed.name } : { state: 'none' };
	}
	if (left.length === 0) return { state: 'dropped' };
	// At the base: they may only be sent again, which needs their sealed part.
	for (const m of left) if (!(await opens(m.name))) return { state: 'unreadable' };
	return { state: 'waiting', meta: left[left.length - 1], names: left.map((m) => m.name) };
}

// Shows the kit outside the lock and drops its record once it is confirmed, under the same user.
async function present(io: ChangeIO, { kit, name }: Finished): Promise<void> {
	const confirmed = await io.showKit(kit);
	if (!confirmed || kit.storeFailure !== null) return;
	try {
		await checkUser(io);
		await dropIdentityChange(name);
	} catch {
		// Kept: the next visit offers the kit again.
	}
}

export type SettleState = 'none' | 'finished' | 'dropped' | 'waiting' | 'unreadable';

// Settles a change left by an earlier visit, as a page does when it opens; a change that landed
// shows its kit.
export async function settleIdentityChange(io: ChangeIO): Promise<SettleState> {
	const settled = await withChangeLock(io.userId, async (): Promise<Settled> => {
		// With no record in this browser, no request is made.
		try {
			if ((await identityChanges(io.userId)).length === 0) return { state: 'none' };
		} catch (e) {
			throw changeFailure('rotate', e, null);
		}
		await checkUser(io);
		return settle(io, true);
	});
	if (settled.state === 'finished') await present(io, settled);
	return settled.state;
}

// A new change: its base, the request without the step up, and the new identity.
export type Made = {
	kind: ChangeKind;
	base: IdentityChangeBase;
	request: Record<string, unknown>;
	made: NewIdentity;
};

// The devices of the account, as the rotation certifies them. This answer does not name its user;
// it decides nothing on its own: the certificates made from it, like the rotation signature, sign
// the record's user id, so the server accepts them only for that user's own active devices, and
// a list read for another user ends in a refusal, not a change.
async function ownDevices(): Promise<OwnDevice[]> {
	try {
		return await api<OwnDevice[]>('GET', '/me/devices');
	} catch (e) {
		throw changeFailure('rotate', e, null);
	}
}

function certificates(mod: ChangeModule, change: IdentityChange, active: OwnDevice[]) {
	const issued = Date.now();
	const expires = issued + CERTIFICATE_MS;
	return active.map((d) => ({
		device_id: d.id,
		issued_at_ms: issued,
		expires_at_ms: expires,
		certificate: toBase64(
			mod.sign_device_certificate(
				change.seed,
				change.userId,
				d.id,
				fromBase64(d.signature_key),
				BigInt(issued),
				BigInt(expires)
			)
		)
	}));
}

// Sends the record `name` with this step up. A rotation certifies, under the record's seed, the
// devices active now, so a resend after the clock is put right carries certificates valid then.
async function send(io: ChangeIO, sent: Sent, name: string): Promise<Finished> {
	let change: IdentityChange | null;
	try {
		change = await identityChange(name);
	} catch (e) {
		if (e instanceof IdentityStoreError && e.kind === 'unreadable')
			throw new IdentityChangeError('unreadable');
		throw changeFailure('rotate', e, null);
	}
	if (!change) throw new IdentityChangeError('store');
	const kind = change.kind;
	let before: OwnDevice[] = [];
	let failure: unknown = null;
	try {
		let body: Record<string, unknown>;
		if (kind === 'rotate') {
			const mod = await changeModule(io);
			before = await ownDevices();
			const active = before.filter((d) => d.state === 'active');
			let certs: ReturnType<typeof certificates>;
			try {
				certs = certificates(mod, change, active);
			} catch {
				throw new IdentityChangeError('module');
			}
			body = { ...change.request, certificates: certs, password: sent.password };
		} else {
			body = {
				...change.request,
				password: sent.password,
				recovery_code: sent.code,
				expected_seq: change.base.seq,
				user_id: change.userId
			};
		}
		await checkUser(io);
		try {
			await api<void>('POST', `/me/identity/${kind}`, body);
		} catch (e) {
			failure = e;
		}
	} catch (e) {
		change.seed.fill(0);
		throw e;
	}
	// After the answer: the same user, then a 2xx replaces, anything else settles.
	try {
		await checkUser(io);
	} catch (e) {
		change.seed.fill(0);
		throw e;
	}
	if (failure === null) {
		let kit: ChangeKit | null = null;
		try {
			kit = await replaceSeed(io, name, change, false);
		} catch (e) {
			if (e instanceof IdentityChangeError && e.kind === 'other_user') throw e;
		}
		if (kit) {
			if (kind === 'rotate') kit.revoked = await revokedBy(before);
			return { kit, name };
		}
		// A 2xx the server's identity does not show: settled below like any other answer.
		failure = NOT_CONFIRMED;
	}
	change.seed.fill(0);
	const refusal = changeFailure(kind, failure, sent);
	let settled: Settled;
	try {
		settled = await settle(io, false);
	} catch (e) {
		if (e instanceof IdentityChangeError && e.kind === 'other_user') throw e;
		throw refusal;
	}
	if (settled.state === 'finished') return settled;
	// The record went after the 2xx: another tab showed its kit and the user confirmed it there.
	if (failure === NOT_CONFIRMED && settled.state === 'none')
		throw new IdentityChangeError('elsewhere');
	if (settled.state === 'waiting' && STUCK.includes(refusal.kind)) refusal.stuck = true;
	throw refusal;
}

// The devices the rotation signed out: revoked now and not revoked in the list it certified. Shown
// to the user only; no record or seed depends on it.
async function revokedBy(before: OwnDevice[]): Promise<string[]> {
	try {
		const after = await api<OwnDevice[]>('GET', '/me/devices');
		return after
			.filter((d) => d.state === 'revoked')
			.filter((d) => before.find((b) => b.id === d.id)?.state !== 'revoked')
			.map((d) => d.name);
	} catch {
		return [];
	}
}

// A change: settles the record of an earlier visit first. One that landed shows its kit and ends
// this change; one still at its base is sent again with this step up; with none, `make` builds a
// new record, written before the request leaves. The identity is read before the lock is taken:
// when it moved while this tab waited for the lock (another tab's change landed), no new change
// is made. With `supersede`, a record still waiting is kept and a new one is made beside it,
// aimed at the same base. Without Web Locks the record's write refuses while another tab's
// record waits (change-store.ts); this tab then settles to that change, and never sends it while
// that tab may still be sending. The lock is released before the kit is shown.
export async function changeIdentity(
	io: ChangeIO,
	sent: Sent,
	make: () => Promise<Made>,
	supersede = false
): Promise<void> {
	const start = await serverIdentity(io.userId);
	const kit = await withChangeLock(io.userId, async () => {
		for (let attempt = 0; ; attempt++) {
			await checkUser(io);
			const settled = await settle(io, true);
			if (settled.state === 'finished') return settled;
			if (settled.state === 'unreadable') throw new IdentityChangeError('unreadable');
			if (settled.state === 'waiting' && !supersede) return send(io, sent, settled.meta.name);
			const now = await serverIdentity(io.userId);
			if (start && (!now || now.seq !== start.seq || !sameKey(now.key, start.key)))
				throw new IdentityChangeError('changed');
			const m = await make();
			const stuck = settled.state === 'waiting' ? settled.meta.base : null;
			if (stuck && (stuck.seq !== m.base.seq || !sameKey(stuck.key, m.base.key))) {
				m.made.seed.fill(0);
				throw new IdentityChangeError('changed');
			}
			let name: string | null = null;
			try {
				name = await saveIdentityChange(
					{
						userId: io.userId,
						kind: m.kind,
						seed: m.made.seed,
						recoveryKey: m.made.recoveryKey,
						identityKey: m.made.identity.identity_key,
						base: m.base,
						request: m.request
					},
					settled.state === 'waiting' ? settled.names : []
				);
			} catch (e) {
				if (!(e instanceof IdentityStoreError && e.kind === 'conflict'))
					throw changeFailure(m.kind, e, null);
			} finally {
				m.made.seed.fill(0);
			}
			if (name !== null) return send(io, sent, name);
			// Another tab wrote its record first (no Web Locks): settle to it, never send it.
			const other = await settle(io, true);
			if (other.state === 'finished') return other;
			if (other.state === 'waiting' || other.state === 'unreadable' || attempt > 0)
				throw new IdentityChangeError('busy');
		}
	});
	await present(io, kit);
}
