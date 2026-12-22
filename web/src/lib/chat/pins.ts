// Identity pinning (DESIGN 4.10.2): for every other user this device has seen, the identity key
// and seq it first saw, kept in the chat store. sn-mls's update_pins decides what a fresh
// directory means for a pin; this file reads the pins, hands them over, and writes back what
// changed. The first key served for a user is pinned as served; a rotation the pinned key signed
// moves the pin; anything else is listed and the pin stays until the user confirms the new
// security code (confirmPin, called by the chat screens once the user did).
//
// Two tabs update the pins at once without Web Locks: the write names the version it read
// (store.putIf), and the loser reads again and asks update_pins again, so a pin one tab added is
// never written over by the other.

import type { Directory } from '#lib/api/types.ts';
import { chatModule, type ChatModule } from './mls.ts';
import type { ChatStore } from './store.ts';

export const PINS = 'pins';

export type Pin = { identity_key: string; seq: number };
export type Pins = Record<string, Pin>;
export type PinChange = { user_id: string; kind: 'rotated' | 'reset' | 'unexplained' };

const text = new TextDecoder();
const encode = new TextEncoder();

async function load(store: ChatStore): Promise<{ pins: Pins; version: number | null }> {
	const held = await store.read(PINS);
	if (!held) return { pins: {}, version: null };
	return { pins: JSON.parse(text.decode(held.bytes)) as Pins, version: held.version };
}

export async function readPins(store: ChatStore): Promise<Pins> {
	return (await load(store)).pins;
}

const ATTEMPTS = 8;

// Hands the directories to update_pins with the pins held and keeps the answer. `changed` lists
// the users whose key differs from the pin: a rotation (the pin moved) or a change that waits for
// the user (the pin stayed).
export async function updatePins(
	store: ChatStore,
	directories: Directory[],
	module: () => Promise<ChatModule> = chatModule
): Promise<{ changed: PinChange[] }> {
	const mod = await module();
	for (let attempt = 0; attempt < ATTEMPTS; attempt++) {
		const { pins, version } = await load(store);
		const before = JSON.stringify(pins);
		const out = JSON.parse(mod.update_pins(JSON.stringify(directories), before)) as {
			pins: Pins;
			changed: PinChange[];
		};
		if (JSON.stringify(out.pins) === before) return { changed: out.changed };
		if (await store.putIf(PINS, encode.encode(JSON.stringify(out.pins)), version))
			return { changed: out.changed };
	}
	throw new Error('the pins kept changing under this tab');
}

// The user confirmed the new security code: the key a directory serves now is the pin.
export async function confirmPin(store: ChatStore, directory: Directory): Promise<void> {
	for (let attempt = 0; attempt < ATTEMPTS; attempt++) {
		const { pins, version } = await load(store);
		pins[directory.user_id] = { identity_key: directory.identity_key, seq: directory.identity_seq };
		if (await store.putIf(PINS, encode.encode(JSON.stringify(pins)), version)) return;
	}
	throw new Error('the pins kept changing under this tab');
}

// A directory that says only what a read of the escrow proves: the user's own key and seq.
export function ownKeyDirectory(userId: string, identityKey: string, seq: number): Directory {
	return {
		user_id: userId,
		identity_key: identityKey,
		identity_seq: seq,
		prev_identity_key: null,
		rotation_signature: null,
		rotation_due: false,
		identity_reset_at: null,
		devices: []
	};
}

// Pins the user's own identity key from a key this browser's seed was just checked against (an
// unlock from the escrow, a registration, this browser's own rotation). It is the only call that
// sets an own pin from a key no chain led to, so no caller may pass it a key the seed has not
// proven. False when the write failed: nothing the caller did is undone, and the next start
// proves the served key against the seed again and pins it.
export async function pinOwn(store: ChatStore, directory: Directory): Promise<boolean> {
	try {
		await confirmPin(store, directory);
		return true;
	} catch {
		return false;
	}
}

// What a directory the server serves for the user's own key means for the own pin that is held:
// 'same' (the pinned key), 'moved' (the pinned key signed the new one, seq up by one, and the pin
// moved), 'foreign' (any other key: the pin stays), 'absent' (no own pin, nothing written).
export async function followOwnRotation(
	store: ChatStore,
	directory: Directory,
	module: () => Promise<ChatModule> = chatModule
): Promise<'same' | 'moved' | 'foreign' | 'absent'> {
	const mod = await module();
	for (let attempt = 0; attempt < ATTEMPTS; attempt++) {
		const { pins, version } = await load(store);
		const own = pins[directory.user_id];
		if (!own) return 'absent';
		if (own.identity_key === directory.identity_key) return 'same';
		const out = JSON.parse(mod.update_pins(JSON.stringify([directory]), JSON.stringify(pins))) as {
			pins: Pins;
			changed: PinChange[];
		};
		const moved = out.pins[directory.user_id];
		if (moved.identity_key !== directory.identity_key) return 'foreign';
		if (await store.putIf(PINS, encode.encode(JSON.stringify(out.pins)), version)) return 'moved';
	}
	throw new Error('the pins kept changing under this tab');
}
