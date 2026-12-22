import { me } from '#lib/auth/session.svelte.ts';

// What a rotation tells the backup (DESIGN 4.10.9, DECISIONS Revision 75). The device that rotates
// has the new recovery key in hand when its kit is shown. It passes the key here, in memory only
// and for a few minutes, so the backup device can derive its new backup key and replace the
// server's copy without asking the user. The key is never written anywhere. It is wiped as soon as
// the backup key was made from it, when the upkeep stops, when the chat closes at sign out, and by
// a timer at expiry, and when the user signs out.

const HELD_MS = 10 * 60_000;

type Held = { userId: string; recoveryKey: string };

let held: Held | null = null;
let timer: ReturnType<typeof setTimeout> | null = null;
let listener: ((userId: string) => Promise<void>) | null = null;

// While a key is held, signing out wipes it, on every path: this file registers the hook itself, so
// no page or controller has to know. (The effect runs in the browser build of Svelte only.)
let stopWatching: (() => void) | null = null;
function watchSignOut(): void {
	if (stopWatching) return;
	stopWatching = $effect.root(() => {
		$effect(() => {
			if (me.value === null) forgetRotationKit();
		});
	});
}

// The backup upkeep of the open chat registers itself here and is told of each rotation. The
// answer takes the registration back, and only if it is still the current one: an upkeep that stops
// late never clears the listener of a newer one.
export function listenForRotation(on: (userId: string) => Promise<void>): () => void {
	listener = on;
	return () => {
		if (listener === on) listener = null;
	};
}

// Whether an upkeep is listening on this page.
export const rotationListening = (): boolean => listener !== null;

// Called by rotateIdentity with the recovery key of the new identity. Never throws. The key is held
// from this call on, not from the moment the listener finishes.
export async function rotationKit(userId: string, recoveryKey: string): Promise<void> {
	held = { userId, recoveryKey };
	watchSignOut();
	recoveryKey = '';
	if (timer !== null) clearTimeout(timer);
	timer = setTimeout(() => forgetRotationKit(), HELD_MS);
	try {
		await listener?.(userId);
	} catch {
		// The backup says for itself what it could not do.
	}
}

// Whether a key is held for this user. Never the key itself.
export const rotationHeld = (userId: string): boolean => held !== null && held.userId === userId;

// The one reader of the held key, handed out once: backup.ts claims it when it loads, and any
// later claim gets null, so no export of this module returns the key to other code.
let claimed = false;
export function claimKitReader(): ((userId: string) => string | null) | null {
	if (claimed) return null;
	claimed = true;
	return (userId) => (held && held.userId === userId ? held.recoveryKey : null);
}

// Wipes the held key, for one user or for any.
export function forgetRotationKit(userId?: string): void {
	if (userId !== undefined && held?.userId !== userId) return;
	held = null;
	stopWatching?.();
	stopWatching = null;
	if (timer !== null) clearTimeout(timer);
	timer = null;
}
