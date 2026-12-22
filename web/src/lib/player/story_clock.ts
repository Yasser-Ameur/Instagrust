// The story viewer's time and taps. A photo shows for five seconds counted from the moment it has
// loaded (a slow photo is not skipped before it is seen), the count stops while the reader pauses
// or holds a finger on the story, and resumes with what was left. A tap on the left third of the
// story goes back and anywhere else forward, mirrored in a right to left page; a press of a
// quarter second or more is a hold, which pauses until it ends.

export const PHOTO_MS = 5000;
export const HOLD_MS = 250;

export class StoryClock {
	private used = 0;
	private since: number | null = null;

	get running(): boolean {
		return this.since !== null;
	}

	start(now: number): void {
		if (this.since === null) this.since = now;
	}

	pause(now: number): void {
		if (this.since === null) return;
		this.used += now - this.since;
		this.since = null;
	}

	reset(): void {
		this.used = 0;
		this.since = null;
	}

	remaining(now: number): number {
		const used = this.used + (this.since === null ? 0 : now - this.since);
		return Math.max(0, PHOTO_MS - used);
	}
}

export function tapAction(x: number, width: number, rtl: boolean): 'previous' | 'next' {
	const fromStart = rtl ? width - x : x;
	return fromStart < width / 3 ? 'previous' : 'next';
}
