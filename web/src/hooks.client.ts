import type { HandleClientError } from '@sveltejs/kit/hooks';
import { offlinePageError } from '#lib/offline_page.ts';

// A page whose files could not be fetched says why, or is marked for a fresh load after a deploy
// (lib/offline_page.ts); every other unknown error is logged as the framework's own hook does.
export const handleError: HandleClientError = ({ kind, error, event }) =>
	offlinePageError(
		{ kind, error },
		{
			online: () => navigator.onLine,
			fetch: (u, i) => fetch(u, i),
			timeout: () => AbortSignal.timeout(3000),
			log: (e) => console.error(e),
			target: event.url.href
		}
	);
