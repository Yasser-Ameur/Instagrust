// Trying a signed in screen again when the connection returns. Kept apart from online.svelte.ts,
// which the sign in page loads, so the signed in layout does not share a chunk with it: a shared
// chunk is one more request before either route shows its content.

type ReturnSource = {
	addEventListener(type: 'online', listener: () => void): void;
	removeEventListener(type: 'online', listener: () => void): void;
};

// Calls `retry` once each time the connection comes back while `failed()` holds: a screen left on
// a failure while offline tries again by itself, and a retry that fails again waits for the next
// return or for Try again, so nothing loops. Returns a function that stops watching.
export function retryWhenOnline(
	win: ReturnSource,
	failed: () => boolean,
	retry: () => void
): () => void {
	const back = () => {
		if (failed()) retry();
	};
	win.addEventListener('online', back);
	return () => win.removeEventListener('online', back);
}
