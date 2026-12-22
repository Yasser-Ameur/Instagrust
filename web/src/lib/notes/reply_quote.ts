// The note a reply is about, kept in memory from the sheet to the chat screen. Nothing is stored
// and nothing goes in an address. It is taken once, by the thread of the conversation with its
// author, goes stale after a minute, and is forgotten when the account signs out or changes.
type Pending = { userId: string; text: string; at: number };
let pending: Pending | null = null;
const STALE_MS = 60_000;

export function setReplyQuote(userId: string, text: string, now: number = Date.now()): void {
	pending = { userId, text, at: now };
}

// The quote waiting for a conversation with `userId`, taken: a second call finds none.
export function takeReplyQuote(userId: string, now: number = Date.now()): string | null {
	const held = pending;
	if (!held || now - held.at > STALE_MS) {
		pending = null;
		return null;
	}
	if (held.userId !== userId) return null;
	pending = null;
	return held.text;
}

export function forgetReplyQuote(): void {
	pending = null;
}
