// What the Instants screens say. One place, so the honest sentences stay the same wherever they
// show and a test can pin them.
import { QUOTE_LINE } from './quote.ts';

// Said once, plainly, before the first send and in the help text. Never a claim that a screenshot
// is blocked: a browser cannot promise that.
export const SCREENSHOT = 'People who open this can still capture their screen.';

export const NOT_ENCRYPTED =
	'Instants and reactions to them are not end to end encrypted. The server stores them in a form it can read. Your mutual followers can each open this once within 24 hours.';

// What a send takes: the camera as it is now.
export const CAMERA_ONLY = 'The app sends only a photo its camera takes now.';

// When a photo leaves the server, the same for every Instant: the hourly collection takes a file an
// hour after nothing refers to it, so within two hours, except that a photo someone reported is kept
// for moderators for the evidence days the server publishes, counted from the report. Nothing here tells whether this one
// was reported.
function photoLeaves(evidenceDays: number | null): string {
	const kept =
		evidenceDays === null
			? 'a limited time'
			: `up to ${evidenceDays} ${evidenceDays === 1 ? 'day' : 'days'}`;
	return `The photo leaves the server within two hours, except that a photo someone reported is kept for moderators for ${kept} after it was reported.`;
}

export const WORDS = {
	title: 'Instants',
	entry: 'Instants',
	help: 'An Instant is a photo you take now with the camera and send to the people who follow you and whom you follow back. Each of them can open it once, within 24 hours of sending. You can unsend it until they open it. You keep it in Your instants for the time the server is set to keep it.',
	entryEmpty: 'No new Instants.',
	empty: 'No new Instants. When someone you follow back sends one, it shows here.',
	loading: 'Loading Instants.',
	offline: 'You are offline. Instants need a connection.',
	loadFailed: 'The Instants could not be loaded. Try again.',
	retry: 'Try again',
	capture: 'Send an Instant',
	yours: 'Your instants',
	hidden: 'Instants are hidden. You can show them again in the settings.',
	showSettings: 'Settings',
	unopened: (n: number): string => (n === 1 ? '1 unopened Instant' : `${n} unopened Instants`),
	tile: (name: string, age: string): string => `Instant from ${name}, sent ${age}. Tap to open.`,
	openIt: 'Open',
	openWarning:
		'You can open this once. Then it is gone for you. The sender sees that you opened it, when, and your reaction.',
	opened: 'Opened',
	gone: 'This Instant is not available any more.',
	mayHaveCounted:
		'If the connection dropped after the Instant was sent to you, it may already count as opened.',
	photoLoading: 'Loading the photo.',
	photoUnavailable: 'The photo is not available.',
	photoFailed: 'The photo could not be loaded. This Instant counts as opened.',
	close: 'Close',
	hiddenWhileAway: 'Hidden while this page is not in view.',
	react: 'React',
	reactionSent: 'Reaction sent. The sender sees it. Reactions are not end to end encrypted.',
	reply: 'Reply',
	replyHint: QUOTE_LINE,
	report: 'Report',
	reportName: 'Report this Instant',
	sendTitle: 'Send an Instant',
	sendLimit: 'You can send at most 30 Instants in 24 hours.',
	camera: 'Use the camera',
	take: 'Take photo',
	retake: 'Take another',
	send: 'Send',
	sending: 'Sending.',
	processing: 'The photo is being prepared. Sending as soon as it is ready.',
	sent: 'Sent. Your mutual followers can open it for 24 hours.',
	caption: 'Caption (optional)',
	captionCount: (n: number): string => `${n} of 100`,
	captionTooLong: 'The caption can have at most 100 characters.',
	captionBad: 'The caption has a character that cannot be sent. Remove it.',
	rateLimited: (wait: string | null): string =>
		wait === null
			? 'You can send at most 30 Instants in 24 hours.'
			: `You can send at most 30 Instants in 24 hours. You can send again in ${wait}.`,
	archiveEmpty: 'You have not sent an Instant yet.',
	archiveOpened: (n: number): string => (n === 1 ? 'Opened by 1 person' : `Opened by ${n} people`),
	archiveNotOpened: 'Not opened yet',
	reactions: (n: number): string => (n === 1 ? '1 reaction' : `${n} reactions`),
	states: {
		sent: 'Open for 24 hours',
		expired: 'No longer open to others',
		unsent: 'Unsent'
	} as Record<string, string>,
	unsend: 'Unsend',
	unsendConfirm: 'Unsend this Instant? People who have not opened it will never be able to.',
	delete: 'Delete',
	deleteConfirm: (evidenceDays: number | null): string =>
		`Delete this Instant? ${photoLeaves(evidenceDays)}`,
	whoOpened: 'Who opened it',
	nobodyOpened: 'Nobody has opened it.',
	truncated: 'More people opened it than are listed here.',
	settingsTitle: 'Instants',
	hideLabel: 'Hide Instants',
	hideHelp:
		'Hides the Instants entry and stops showing Instants from other people. They still count as never opened, and their 24 hours still run.',
	settingsFailed: 'The setting could not be saved. Try again.',
	retention: (days: number, evidenceDays: number | null): string =>
		`Your sent Instants stay in Your instants for ${days} ${days === 1 ? 'day' : 'days'}, then they are deleted. ${photoLeaves(evidenceDays)}`
};

// The reactions an Instant takes: the server's names, a symbol and a plain name for each.
export const REACTIONS = [
	{ id: 'heart', symbol: '❤️', name: 'Heart' },
	{ id: 'laugh', symbol: '😂', name: 'Laugh' },
	{ id: 'wow', symbol: '😮', name: 'Surprised' },
	{ id: 'sad', symbol: '😢', name: 'Sad' },
	{ id: 'fire', symbol: '🔥', name: 'Fire' },
	{ id: 'thumbs_up', symbol: '👍', name: 'Thumbs up' }
] as const;

export function reactionOf(id: string | null): (typeof REACTIONS)[number] | null {
	return REACTIONS.find((r) => r.id === id) ?? null;
}

// Seconds as a short phrase: "2 hours 5 minutes", "40 seconds".
export function waitPhrase(seconds: number): string {
	const s = Math.max(1, Math.ceil(seconds));
	const h = Math.floor(s / 3600);
	const m = Math.floor((s % 3600) / 60);
	const unit = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`;
	if (h > 0) return m > 0 ? `${unit(h, 'hour')} ${unit(m, 'minute')}` : unit(h, 'hour');
	if (m > 0) return unit(m, 'minute');
	return unit(s, 'second');
}

// How long ago an Instant was sent, in words.
export function agePhrase(iso: string, now: number = Date.now()): string {
	const s = Math.max(0, Math.floor((now - Date.parse(iso)) / 1000));
	if (s < 60) return 'just now';
	const m = Math.floor(s / 60);
	if (m < 60) return `${m} minute${m === 1 ? '' : 's'} ago`;
	const h = Math.floor(m / 60);
	return `${h} hour${h === 1 ? '' : 's'} ago`;
}
