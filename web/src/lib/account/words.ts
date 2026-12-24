// Every sentence of the export, deletion and restore screens, written from what the server does
// (DESIGN 4.4.3 "Privacy", 6.2, DECISIONS Revision 66), and the sentence for each failure. The
// server's own message is never shown. A claim that the server does not make is not made here:
// the wait is the one GET /meta publishes (`deletion_grace_days`), and what is kept afterwards is
// the list of DESIGN 6.2.

import { ApiFailure } from '#lib/api/client.ts';
import { GENERIC } from '#lib/auth/errors.ts';
import { duration } from '#lib/legal/tokens.ts';
import { exportLinkDays } from '#lib/limits.ts';

const pad = (n: number) => String(n).padStart(2, '0');

// A date in words, in the zone asked for (the person's own by default).
export function day(at: string, timeZone?: string): string {
	return new Intl.DateTimeFormat('en-GB', {
		timeZone,
		day: 'numeric',
		month: 'long',
		year: 'numeric'
	}).format(new Date(at));
}

// A date and a time in words, in the zone asked for.
export function when(at: string, timeZone?: string): string {
	const time = new Intl.DateTimeFormat('en-GB', {
		timeZone,
		hour: '2-digit',
		minute: '2-digit',
		hourCycle: 'h23'
	}).formatToParts(new Date(at));
	const part = (type: string) => time.find((p) => p.type === type)?.value ?? '00';
	return `${day(at, timeZone)} at ${pad(Number(part('hour')))}:${pad(Number(part('minute')))}`;
}

// The wait before erasure as a sentence with its date, from the days the server reports, in the
// person's own language. Null when the server gave no usable figure, so the screen keeps its
// wording without a date.
export function erasureLine(
	days: number | null | undefined,
	now: Date,
	locale?: string,
	timeZone?: string
): string | null {
	if (typeof days !== 'number' || !Number.isInteger(days) || days < 1) return null;
	const at = new Date(now.getTime() + days * 86_400_000);
	if (Number.isNaN(at.getTime())) return null;
	const date = new Intl.DateTimeFormat(locale, { timeZone, dateStyle: 'long' }).format(at);
	return `Your account will be erased on ${date}, or a little later if the server is busy.`;
}

// What is kept after erasure: the list of the privacy notice, and, where the operator ranks with
// models (the server publishes the days its files are kept), the profile and the training rows,
// which stay until the files are rebuilt without the account.
export function keptItems(rankDays: number | null | undefined): readonly string[] {
	if (typeof rankDays !== 'number' || !Number.isInteger(rankDays) || rankDays < 1) {
		return DELETE_WORDS.kept.items;
	}
	return [
		...DELETE_WORDS.kept.items,
		`Where this instance ranks with models, your profile made from the posts you watched and your rows in the training files stay until the operator rebuilds the files without you. The server stops using every file at most ${duration(rankDays)} after they were built.`
	];
}

const plural = (n: number, unit: string) => `${n} ${unit}${n === 1 ? '' : 's'}`;

// A wait in whole units, rounded up so the person never comes back too early.
export function span(seconds: number): string {
	if (seconds < 60) return plural(Math.max(1, Math.ceil(seconds)), 'second');
	// Rounded up to the minute, a wait of 59 minutes and a bit is an hour, not 60 minutes.
	if (Math.ceil(seconds / 60) < 60) return plural(Math.ceil(seconds / 60), 'minute');
	return plural(Math.ceil(seconds / 3600), 'hour');
}

// As the server compares the name: ASCII letters in either case, nothing trimmed, never empty.
export function usernameMatches(typed: string, username: string): boolean {
	const lower = (s: string) => s.replace(/[A-Z]/g, (c) => c.toLowerCase());
	return typed !== '' && lower(typed) === lower(username);
}

// The maintainers and the heading of the wait, with the server's number of days where it is known.
export const graceLead = (days: number | null | undefined): string =>
	typeof days === 'number' && Number.isInteger(days) && days >= 1
		? `Deleting your account hides it at once and erases it after a wait of ${plural(days, 'day')}. You can change your mind during the wait.`
		: DELETE_WORDS.lead;
export const graceWaitTitle = (days: number | null | undefined): string =>
	typeof days === 'number' && Number.isInteger(days) && days >= 1
		? `During the wait of ${plural(days, 'day')}`
		: DELETE_WORDS.wait.title;

export const DELETE_WORDS = {
	title: 'Delete your account',
	lead: 'Deleting your account hides it at once and erases it after a wait. You can change your mind during the wait.',
	exportFirst:
		'Want a copy first? Download your data before you start. Once you confirm, an export you already made stops working, and you cannot ask for a new one until you restore the account.',
	exportLink: 'Download your data first',
	privacyLink: 'Read the privacy notice',
	now: {
		title: 'What happens at once',
		items: [
			'Every session of your account ends. Tabs of this browser are signed out within seconds. On other browsers and devices it shows the next time they are opened or talk to the server, and until then they may still show pages they already had. Your profile is hidden at once: nobody else can find it.',
			'Your name leaves other people’s lists of followers and following, search results, comments and chat member lists, until you restore the account.',
			'Any data export you already made stops working.',
			'Messages you sent stay with the people who received them, and your chats go on without you being listed.'
		]
	},
	wait: {
		title: 'During the wait',
		items: [
			'If you sign in during the wait, you see the date your account will be erased and a Restore button. Nothing else works until you restore or sign out.',
			'Restoring makes your account visible again, with your posts, followers and chats as they were. A data export you had already made is not kept, and you can ask for a new one at once.',
			'The erasing runs once an hour, so it usually comes within an hour after the date you are shown. A large backlog can take longer.'
		]
	},
	erased: {
		title: 'What is erased at the end',
		items: [
			'Your account, posts, comments, likes, follows, devices, chat identity, chat backup and sign in records, and the records of what you viewed.',
			'Your username becomes free, and anyone can register it afterwards.'
		]
	},
	kept: {
		title: 'What is kept afterwards, and why',
		items: [
			'Reports about you, the decisions moderators took about you and the statements of reasons you received are kept with your user number, for the time the privacy notice gives, because they are records of decisions.',
			'The security log, which records sign ins, password and device changes, exports and deletion requests, is kept with your user number, for the time the privacy notice gives.',
			'Records of what other people viewed that name you as the author are dropped within the time the privacy notice gives.',
			'Reports you made are kept without your name, for the time the privacy notice gives.',
			'The server’s own operating logs can contain your user number. The operator decides how long they are kept.'
		]
	},
	chats: {
		title: 'Your chats and your recovery key',
		items: [
			'Messages already delivered to other people’s devices cannot be deleted by the server.',
			'A direct chat stays for the other person. In a group you run, another member becomes its admin.',
			'Your recovery key stops being useful when the wait ends, because the chat identity and the backup it opens are erased with the account. Keep it until then if you may restore.'
		]
	},
	confirm: {
		title: 'Confirm with your username',
		label: 'Type your username to confirm',
		hint: (username: string) => `Type ${username} exactly. Capital letters do not matter.`,
		mismatch: 'That is not your username. Type it as shown above.',
		go: 'Continue to delete my account',
		stepUpNotice: (username: string) =>
			`You are about to delete the account ${username}. You are signed out as soon as you confirm.`,
		confirmLabel: 'Delete my account',
		passkeyLabel: 'Use a passkey and delete my account'
	},
	scheduled: (date: string) =>
		`Your account will be erased on ${date}, or a little later if the server is busy. Sign in before then to restore it.`
} as const;

export const EXPORT_WORDS = {
	title: 'Download your data',
	lead: 'You can take a copy of what this service holds about you.',
	holds: {
		title: 'What is in it',
		items: [
			'Your profile and settings.',
			'Your posts, with the largest version of each photo and video.',
			'Your comments, likes, follows, blocks and mutes.',
			'Your devices and your sessions.',
			'The reports you made and the statements of reasons you received.',
			'For chats, only what the server knows, such as who was in them. Message text is not in it, because the server cannot read it.'
		]
	},
	rules: [
		'The copy is one archive file that holds JSON files and your photos and videos.',
		'You can ask for one export once every 24 hours. If you delete your account and restore it, you can ask for one more at once, but never for more than two in 24 hours. An export is usually ready within minutes, and the page shows the date its link stops working.',
		'The link is a secret address. Anyone who has it can open the file until it stops working, so keep it to yourself. If you ask to delete your account, the link stops working at once.'
	],
	ask: 'Ask for my data',
	building:
		'Your export is being built. This page checks again every few seconds while you can see it, and you can leave and come back.',
	ready: 'Your export is ready.',
	download: 'Download your data',
	until: (date: string) => `The link works until ${date}.`,
	failed:
		'Your export could not be built. It still counts as your request, and an export can be asked for once every 24 hours, so ask again later.',
	gone: 'Your last export is no longer there. You can ask for a new one.'
} as const;

// The span comes from GET /meta (`retention.export_link_days`); without it the sentence names none.
export const exportExpired = (days: number | null | undefined = exportLinkDays()): string =>
	`Your last export has expired.${
		typeof days === 'number' && days >= 1
			? ` An export link stops working after ${plural(days, 'day')}.`
			: ''
	} You can ask for a new one.`;

export const PENDING_WORDS = {
	title: 'Your account is scheduled for deletion',
	erased: (date: string) =>
		`It will be erased on ${date}, or a little later if the server is busy. Until then nobody else can see it.`,
	restoring: 'Restoring brings it back as it was. You can also sign out and leave it to be erased.',
	restore: 'Restore my account',
	restoringNow: 'Restoring…',
	signOut: 'Sign out'
} as const;

const STEP_UP_AGAIN = 'Your confirmation has run out. Confirm again to go on.';
const SIGNED_OUT = 'You are signed out. Sign in again.';
const UNREACHABLE = 'The server could not be reached. Check your connection and try again.';
const DEFAULT_WAIT_S = 600;

// The limit of 3 requests an hour per account answers with its own message and a wait of an hour;
// the limiter of the confirmation answers with a shorter wait and the plain message.
function accountLimit(failure: ApiFailure): boolean {
	return failure.message.includes('for this account') || failure.retryAfter === 3600;
}

function common(failure: ApiFailure): string | null {
	if (failure.code === 'unauthenticated') return SIGNED_OUT;
	if (failure.code === 'unavailable' || failure.status === 0) return UNREACHABLE;
	return null;
}

export function exportFailure(failure: unknown): string {
	if (!(failure instanceof ApiFailure)) return GENERIC;
	if (failure.code === 'conflict') {
		const at = failure.extra?.available_at;
		const next = typeof at === 'string' && !Number.isNaN(Date.parse(at)) ? at : null;
		return `You already asked for an export in the last 24 hours. An export can be asked for once every 24 hours.${next ? ` You can ask again on ${when(next)}.` : ''}`;
	}
	if (failure.code === 'rate_limited')
		return `Too many export requests. Try again in ${span(failure.retryAfter ?? 3600)}.`;
	return common(failure) ?? GENERIC;
}

export function deletionFailure(failure: unknown): string {
	if (!(failure instanceof ApiFailure)) return GENERIC;
	if (failure.code === 'rate_limited') {
		return accountLimit(failure)
			? `You asked to delete this account, or to restore it, 3 times in the last hour, which is the most allowed. Try again in at most ${span(failure.retryAfter ?? 3600)}.`
			: `Too many tries to confirm. Wait ${span(failure.retryAfter ?? DEFAULT_WAIT_S)} and try again.`;
	}
	if (failure.code === 'invalid_credentials') return 'Wrong password.';
	if (failure.code === 'step_up_required') return STEP_UP_AGAIN;
	if (failure.code === 'validation_failed')
		return 'The username does not match this account. Type your username as shown.';
	return common(failure) ?? GENERIC;
}

export function restoreFailure(failure: unknown): string {
	if (!(failure instanceof ApiFailure)) return GENERIC;
	if (failure.code === 'not_found') return 'This account is no longer scheduled for deletion.';
	if (failure.code === 'rate_limited')
		return `You restored this account, or asked to delete it, 3 times in the last hour, which is the most allowed. Try again in at most ${span(failure.retryAfter ?? 3600)}.`;
	return common(failure) ?? GENERIC;
}
