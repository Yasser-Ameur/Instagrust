// What a moderator screen says when a call fails: one sentence per kind of refusal, chosen by the
// status and code of the answer, never by the server's own words. The one exception is a 422,
// which has two causes the status cannot tell apart (a report another moderator decided first, and
// a message whose sender is not known); there the fixed start of the server's message names the
// cause, and any other 422 gets the plain sentence for a decision the server did not accept.

import { ApiFailure } from '#lib/api/client.ts';
import { GENERIC, retryWait } from '#lib/auth/errors.ts';

export type Where = 'load' | 'decide' | 'map' | 'post';

export type RefusalKind =
	| 'offline'
	| 'unreachable'
	| 'signed_out'
	| 'forbidden'
	| 'hidden'
	| 'not_found'
	| 'gone'
	| 'decided'
	| 'sender_unknown'
	| 'invalid'
	| 'limited'
	| 'server';

export const REFUSAL: Record<RefusalKind, string> = {
	offline: 'You are offline. Check your connection and try again. What you typed is kept.',
	unreachable: 'The server could not be reached. Check your connection and try again.',
	signed_out: 'You are signed out. Sign in again.',
	forbidden:
		'You cannot make this decision. An admin decides about moderators and admins, and nobody decides about their own account or content.',
	// A moderator whose role ended meanwhile sees what anyone else sees.
	hidden: 'There is nothing at this address.',
	not_found: 'This report or its content is not here any more. Nothing was changed.',
	gone: 'The content is gone, so this decision cannot be applied. You can close the reports as gone.',
	decided: 'Someone else already decided this report. Your decision was not applied.',
	sender_unknown: 'The sender of this message is not known, so the only decision is to dismiss.',
	invalid: 'The server did not accept this decision. Check each field and try again.',
	limited: GENERIC,
	server:
		'The server had a problem. The decision may not have been saved. Open the queue to check, then try again.'
};

// The sentences that differ by the place of the call.
const BY_PLACE: Partial<Record<Where, Partial<Record<RefusalKind, string>>>> = {
	map: {
		forbidden: 'You cannot map this notice.',
		not_found: 'Nothing has that number, or the report is not in the queue any more.',
		invalid:
			'This notice cannot be mapped now. It may be decided already, or it already has a target.',
		server:
			'The server had a problem. The notice may not have been mapped. Refresh the queue to check.'
	},
	post: {
		not_found: 'This post is not there any more.',
		server: 'The server had a problem. Try again in a moment.'
	},
	load: {
		not_found: 'There is nothing at this address.',
		server: 'The server had a problem. Try again in a moment.'
	}
};

export type Refusal = { kind: RefusalKind; words: string };

const DECIDED_START = 'report_ids must name open reports';
const SENDER_START = 'the sender of this message is not known';

export function classify(failure: unknown, where: Where): RefusalKind {
	if (!(failure instanceof ApiFailure)) return 'server';
	if (failure.status === 0) {
		return globalThis.navigator?.onLine === false ? 'offline' : 'unreachable';
	}
	if (retryWait(failure)) return 'limited';
	switch (failure.status) {
		case 401:
			return 'signed_out';
		case 403:
			// Only a decision tells the person why; everywhere else a refusal is "not found", so
			// the section does not show itself to a person who may not use it.
			return where === 'decide' || where === 'map' ? 'forbidden' : 'hidden';
		case 404:
			return 'not_found';
		case 409:
			return failure.extra?.reason === 'target_gone' ? 'gone' : 'decided';
		case 422:
			// The server names this refusal with a reason, as it does target_gone; its words are the
			// fallback for a server that does not yet.
			if (failure.extra?.reason === 'already_decided') return 'decided';
			if (failure.message.startsWith(DECIDED_START)) return 'decided';
			if (failure.message.startsWith(SENDER_START)) return 'sender_unknown';
			return 'invalid';
		default:
			return failure.status >= 500 ? 'server' : 'invalid';
	}
}

export function refusal(failure: unknown, where: Where): Refusal {
	const kind = classify(failure, where);
	const wait = retryWait(failure);
	const words = wait ? wait.words : (BY_PLACE[where]?.[kind] ?? REFUSAL[kind]);
	return { kind, words };
}
