// What the chat tells the user when something about a contact or a conversation is not as it
// should be, and the small records that keep it: the statement of THREAT-MODEL 7.1 (shown before
// the first message, once), the changes of a contact's identity key that wait for confirmation,
// and the words for each. Nothing decrypted is kept here.

import { ApiFailure } from '#lib/api/client.ts';
import { waitFrom } from '#lib/auth/errors.ts';
import type { ChatClient } from './mls.ts';
import type { PinChange } from './pins.ts';
import { GROUP, WORDS } from './words.ts';
import type { ChatStore } from './store.ts';

export {
	CONTACT_AFTER,
	CONTACT_CONFIRM,
	STATEMENT,
	STATEMENT_BUTTON,
	GROUP,
	WORDS,
	contactSentence,
	rotatedSentence
} from './words.ts';

// Errors of sn-mls arrive as text with these prefixes (DESIGN 4.2.14).
export type MlsKind =
	'input' | 'untrusted' | 'state' | 'not_accepted' | 'codec' | 'unknown_group' | 'other';

export function mlsKind(e: unknown): MlsKind {
	const text = e instanceof Error ? e.message : String(e);
	if (text.startsWith('input:')) return 'input';
	if (text.startsWith('untrusted:')) return 'untrusted';
	if (text.startsWith('state:')) return 'state';
	if (text.startsWith('not accepted:')) return 'not_accepted';
	if (text.startsWith('codec:')) return 'codec';
	if (text.startsWith('unknown group')) return 'unknown_group';
	return 'other';
}

// The epoch of a group in a loaded state, null where the state holds no such group.
export function epochOf(c: ChatClient, group: string): number | null {
	try {
		return Number(c.epoch(group));
	} catch {
		return null;
	}
}

// A versioned read, change and write of one JSON record, so two tabs never overwrite each other.
export async function updateRecord<T>(
	store: ChatStore,
	name: string,
	empty: () => T,
	change: (value: T) => T
): Promise<T> {
	const decode = new TextDecoder();
	const encode = new TextEncoder();
	for (let attempt = 0; attempt < 8; attempt++) {
		const held = await store.read(name);
		const value = held ? (JSON.parse(decode.decode(held.bytes)) as T) : empty();
		const next = change(value);
		if (await store.putIf(name, encode.encode(JSON.stringify(next)), held?.version ?? null))
			return next;
	}
	throw new Error('a chat record kept changing under this tab');
}

export async function readRecord<T>(store: ChatStore, name: string, empty: () => T): Promise<T> {
	const bytes = await store.get(name);
	return bytes ? (JSON.parse(new TextDecoder().decode(bytes)) as T) : empty();
}

// The statement is shown before the first message of the user in this browser, and once: the
// record stays when the user has seen it.
const STATEMENT_RECORD = 'statement';

export async function statementNeeded(store: ChatStore): Promise<boolean> {
	return (await store.get(STATEMENT_RECORD)) === null;
}

export async function acknowledgeStatement(store: ChatStore, now: number): Promise<void> {
	await updateRecord(
		store,
		STATEMENT_RECORD,
		() => ({ at: now }),
		(v) => v
	);
}

// A change of a contact's identity key the user has not confirmed. `key` is the key the directory
// showed when it was raised, so a confirmation never covers another key than the one shown.
export type ContactChange = { kind: PinChange['kind']; key: string; at: number };
const CHANGES_RECORD = 'contact_changes';

export const readContactChanges = (store: ChatStore) =>
	readRecord<Record<string, ContactChange>>(store, CHANGES_RECORD, () => ({}));

export async function recordContactChanges(
	store: ChatStore,
	changed: { change: PinChange; key: string }[],
	now: number
): Promise<void> {
	if (changed.length === 0) return;
	await updateRecord(
		store,
		CHANGES_RECORD,
		() => ({}) as Record<string, ContactChange>,
		(all) => {
			for (const { change, key } of changed)
				all[change.user_id] = { kind: change.kind, key, at: now };
			return all;
		}
	);
}

export async function clearContactChange(store: ChatStore, userId: string): Promise<void> {
	await updateRecord(
		store,
		CHANGES_RECORD,
		() => ({}) as Record<string, ContactChange>,
		(all) => {
			delete all[userId];
			return all;
		}
	);
}

export type ChatErrorKind =
	| 'statement'
	| 'blocked'
	| 'closed'
	| 'closed_conv'
	| 'rejoining'
	| 'warning'
	| 'no_device'
	| 'no_devices'
	| 'own_key'
	| 'too_long'
	| 'empty'
	| 'unreachable'
	| 'denied'
	| 'busy'
	| 'refused'
	| 'not_accepted'
	// A group name that breaks the rules; `reasons[0]` says which (group_name.ts).
	| 'bad_name';

// A refusal by the chat code itself, with what the screen needs to explain it.
export class ChatError extends Error {
	kind: ChatErrorKind;
	users: string[];
	// Why each user in `users` blocks the action ('rotation_due', 'reset', 'rotated', ...).
	reasons: string[];
	constructor(kind: ChatErrorKind, users: string[] = [], reasons: string[] = []) {
		super(`chat: ${kind}`);
		this.name = 'ChatError';
		this.kind = kind;
		this.users = users;
		this.reasons = reasons;
	}
}

// The sentence for any failure the chat screens catch.
export function chatSentence(e: unknown): string {
	// A failure of the store (quota, unavailable), named by `name` so this file loads nothing of the store.
	if (e instanceof Error && e.name === 'ChatStoreError') return WORDS.storage;
	if (e instanceof ChatError) {
		switch (e.kind) {
			case 'closed':
				return WORDS.sessionEnded;
			case 'not_accepted':
				return WORDS.notAccepted;
			case 'closed_conv':
				return WORDS.closedSend;
			case 'rejoining':
				return WORDS.rejoining;
			case 'refused':
			case 'warning':
				return WORDS.refused;
			case 'no_device':
				return WORDS.noDeviceHere;
			case 'no_devices':
				return WORDS.noDevice;
			case 'own_key':
				return WORDS.ownKey;
			case 'too_long':
				return WORDS.tooLong;
			case 'denied':
				return WORDS.cannotMessage;
			case 'bad_name':
				return GROUP.nameWhy(e.reasons[0]);
			case 'unreachable':
				return WORDS.unavailable;
			case 'blocked':
				return e.reasons.includes('rotation_due') ? WORDS.rotationDue : WORDS.generic;
			default:
				return WORDS.generic;
		}
	}
	if (e instanceof ApiFailure) {
		if (e.status === 0 || e.status >= 500) return WORDS.unavailable;
		if (e.status === 429) return `${WORDS.tooMany} Try again ${waitFrom(e.retryAfter)}.`;
		if (e.status === 404 || e.status === 403) return WORDS.cannotMessage;
	}
	return WORDS.generic;
}

// The sentence for a failure while making a group or adding to one: it names the person a refusal
// is about, and explains the rule for people under 18 where the server's 403 is that rule. A
// blocked account answers like a missing one, so no sentence here says why a person cannot be added.
export function groupSentence(e: unknown, names: Record<string, string>): string {
	const who = (e: ChatError): string => names[e.users[0]] ?? WORDS.cannotMessage;
	if (e instanceof ChatError) {
		if (e.kind === 'denied') return e.users.length ? GROUP.cannotAdd(who(e)) : GROUP.tooMany;
		if (e.kind === 'no_devices' && e.users.length) return GROUP.noDeviceNamed(who(e));
	}
	if (e instanceof ApiFailure) {
		if (e.status === 403) return GROUP.underEighteen;
		if (e.status === 409) return GROUP.full;
		if (e.status === 404) return GROUP.cannotAddSomeone;
	}
	return chatSentence(e);
}

// The sentence for a removal or a leave that failed: the server's 403 says the caller is not the
// admin, its 404 that the person is no longer in the group.
export function memberSentence(e: unknown): string {
	if (e instanceof ApiFailure) {
		if (e.status === 403) return GROUP.onlyAdmin;
		if (e.status === 404) return GROUP.notInGroup;
	}
	return chatSentence(e);
}

// Sixty digits as twelve groups of five.
export function groupCode(digits: string): string {
	return (digits.replace(/\D/g, '').match(/.{1,5}/g) ?? []).join(' ');
}
