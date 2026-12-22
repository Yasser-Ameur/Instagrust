// What ends a send of the thread screen (DECISIONS Revision 69, W1).
// A send that has not begun is cancelled when the person leaves the thread or opens another; one
// that has begun finishes, a voice note as a file does. The person's own Cancel ends it whenever
// it is pressed, begun or not. A recorder that goes away says so with the reason `leave`, which is
// the same as leaving the thread: it does not stop a send that has begun.

export const LEAVE = 'leave';

export type SendScope = {
	// The action has started: leaving no longer stops it.
	begin(): void;
	close(): void;
};

export function scopeSend(
	stop: AbortController,
	leaving: AbortSignal,
	cancel?: AbortSignal
): SendScope {
	let begun = false;
	const onLeave = () => {
		if (!begun) stop.abort();
	};
	const onCancel = () => {
		if (begun && cancel?.reason === LEAVE) return;
		stop.abort();
	};
	leaving.addEventListener('abort', onLeave);
	cancel?.addEventListener('abort', onCancel);
	// Already over when the send is made: nothing starts.
	if (leaving.aborted) onLeave();
	if (cancel?.aborted) onCancel();
	return {
		begin: () => (begun = true),
		close: () => {
			leaving.removeEventListener('abort', onLeave);
			cancel?.removeEventListener('abort', onCancel);
		}
	};
}
