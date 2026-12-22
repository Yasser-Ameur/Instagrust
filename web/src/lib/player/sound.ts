// The reader's sound choice for the session, forgotten at sign out and when another user signs in
// (the account it was made under has changed). Videos start muted until the reader turns the sound on; from then on every
// video that starts, in reels, the feed or stories, starts with sound where the browser allows
// it. Turning it off again holds the same way. Only the reader's own change counts: the player
// compares what the element says with what it last set itself.
import { account } from '#lib/auth/session.svelte.ts';

let on = false;
let madeUnder = 0;

export function soundOn(): boolean {
	return on && madeUnder === account.changes;
}

export function setSoundOn(value: boolean): void {
	on = value;
	madeUnder = account.changes;
}

// Whether a video that starts by itself starts muted.
export function startMuted(): boolean {
	return !soundOn();
}

// Called on the element's volumechange: true when the reader made the change (the element's muted
// differs from what the player last set), which then becomes the session's choice.
export function readerChose(observedMuted: boolean, expectedMuted: boolean): boolean {
	if (observedMuted === expectedMuted) return false;
	setSoundOn(!observedMuted);
	return true;
}
