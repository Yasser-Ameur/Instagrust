// The post page while the post it shows is processing (DESIGN 6.5): it asks for the post again on
// the schedule of the profile's tile watch (pollUnpublished), so the photo, or the words of its
// failure, replaces "still processing" without a reload. A 404 means the post went. Leaving the
// page stops the watch and aborts the ask in flight.
import { ApiFailure } from '#lib/api/client.ts';
import type { PostView } from '#lib/api/types.ts';
import { pollUnpublished, type PollDeps } from './unpublished.ts';

export type PostWatchDeps = Omit<PollDeps, 'pending' | 'check'> & {
	current: () => PostView | null;
	get: (id: string, signal: AbortSignal) => Promise<PostView>;
	// The post as the server answered, when its state or a medium's changed.
	show: (post: PostView) => void;
	gone: () => void;
};

// What the page shows of a post changes only with the state of the post or of a medium.
function states(p: PostView): string {
	return [p.state, ...p.media.map((m) => m.state)].join(',');
}

export function watchPost(deps: PostWatchDeps): { kick(): void; stop(): void } {
	let ask: AbortController | null = null;
	const poll = pollUnpublished({
		...deps,
		pending: () => deps.current()?.state === 'processing',
		check: async () => {
			const shown = deps.current();
			if (!shown) return false;
			const c = (ask = new AbortController());
			try {
				const fresh = await deps.get(shown.id, c.signal);
				// A watch stopped while its ask was out (the page left the post) changes nothing.
				if (c.signal.aborted) return false;
				if (states(fresh) === states(shown)) return false;
				deps.show(fresh);
				return true;
			} catch (e) {
				if (c.signal.aborted) return false;
				if (!(e instanceof ApiFailure && e.status === 404)) throw e;
				deps.gone();
				return true;
			} finally {
				if (ask === c) ask = null;
			}
		}
	});
	return {
		kick: () => poll.kick(),
		stop() {
			poll.stop();
			ask?.abort();
		}
	};
}
