// When a video holds a player and when it may start by itself.
//
// Only the reel on screen and the one before and after it hold an attached player; a reel that
// leaves that window is detached and shows its poster again, so a long run of reels never keeps
// more than three streams buffered. A video starts by itself only while it is wanted (on screen)
// and never with reduced motion asked for. A video that failed or cannot play waits for the
// reader's Try again: it never tries again by itself.

export type Phase = 'poster' | 'attaching' | 'playing' | 'unsupported' | 'failed';

// A stream that has shown no picture this long after it was attached ends in the failure
// sentence, so a playlist that never answers is not a spinner for ever.
export const ATTACH_TIMEOUT_MS = 10_000;
// Playback that should be moving and has not moved for this long says so in words.
export const STALL_MS = 8_000;

export function holdsPlayer(index: number, current: number): boolean {
	return Math.abs(index - current) <= 1;
}

export function startsByItself(phase: Phase, wanted: boolean, reduced: boolean): boolean {
	return wanted && !reduced && (phase === 'poster' || phase === 'playing');
}
