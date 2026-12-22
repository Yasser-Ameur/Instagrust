// One plain sentence for a failed Instants call. A 404 is the same answer for an Instant that is
// gone, never sent to this reader, or already opened, so the sentence does not tell them apart.
import { ApiFailure } from '#lib/api/client.ts';
import { errorMessage } from '#lib/auth/errors.ts';
import { WORDS, waitPhrase } from './words.ts';

export function failureSentence(e: unknown): string {
	if (e instanceof ApiFailure) {
		if (e.code === 'not_found') return WORDS.gone;
		if (e.code === 'rate_limited' && e.status === 429 && /Instants/.test(e.message))
			return WORDS.rateLimited(e.retryAfter ? waitPhrase(e.retryAfter) : null);
		if (e.code === 'unavailable' && e.status === 503 && /counts as opened/.test(e.message))
			return WORDS.photoFailed;
	}
	return errorMessage('me', e, { minAge: 0, mode: 'open' });
}
