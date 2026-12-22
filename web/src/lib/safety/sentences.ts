// Every sentence the safety screens show the reader, in one place. Nothing here holds a dash as
// sentence punctuation; a failure's words come from `safetyMessage` (messages.ts), which falls
// back to the shared table of the feed screens. Server text is never shown.

// A name placed inside a sentence is wrapped in the isolate marks of Unicode, so a bidi override or
// isolate character inside the name cannot reorder anything outside it.
export const isolate = (name: string): string => `\u2068${name}\u2069`;

// The words of a text field's own checks (text.ts).
export const SAFETY_TEXT = {
	explanationRequired: 'Say what is wrong.',
	nameBlank: 'Enter a name, or leave this empty.',
	emailInvalid: 'Enter an email address like name@example.org, or leave this empty.',
	urlRequired: 'Enter the address of the content.',
	urlInvalid: 'Enter a full address that starts with http:// or https://.',
	urlCredentials: 'Leave out any username or password in the address.'
};

// The report dialog (ReportDialog.svelte).
export const REPORT_TEXT = {
	anonymous: 'The person you report is not told that you reported them, or who you are.',
	intro: 'Choose the closest reason. Details help us decide.',
	reason: 'Reason',
	choose: 'Choose a reason',
	illegalGroup: 'Against the law',
	termsGroup: 'Against the terms',
	chooseReason: 'Choose a reason.',
	explanation: 'Tell us more (optional)',
	send: 'Send report',
	sending: 'Sending…',
	cancel: 'Cancel',
	close: 'Close',
	sent: 'Report sent. Thank you. You will get a notification when we have decided.',
	gone: 'This is not here any more, or you cannot see it. Nothing was sent.',
	button: 'Report',
	notLoaded: 'The report form could not be loaded. Try again.'
};

export const reportTitle = (noun: string): string => `Report this ${noun}`;

// The public notice form (/report).
export const NOTICE_TEXT = {
	title: 'Report illegal content',
	lead: 'Use this form to tell us about content that breaks the law. You do not need an account.',
	address: 'Address of the content',
	addressHint: 'Copy it from the address bar of your browser.',
	category: 'What is wrong?',
	choose: 'Choose a reason',
	explanation: 'Explain what is wrong',
	explanationHint: 'Say what you saw and why you think it breaks the law.',
	name: 'Your name (optional)',
	email: 'Your email address (optional)',
	emailHint: 'We never send anything to this address. A reviewer may read it.',
	goodFaith: 'I believe in good faith that this notice is accurate and complete.',
	goodFaithRequired: 'Confirm this to send the notice.',
	chooseReason: 'Choose a reason.',
	send: 'Send notice',
	sending: 'Sending…',
	fix: 'Some fields need a change. Each one says what to fix.',
	rejected: 'The notice was not accepted. Check each field and try again.',
	received: 'Notice received',
	keep: 'Keep the link below. It is the only way to follow this notice, and it cannot be recovered if you lose it.',
	noEmail: 'We do not send email. Open the link later to see whether we decided.',
	linkLabel: 'Link to the status of your notice',
	copy: 'Copy link',
	copied: 'Link copied.',
	copyFailed: 'Copying did not work here. Select the link and copy it by hand.',
	another: 'Send another notice',
	noLink: 'Your notice was sent, but its link could not be shown. Send the notice again.'
};

// The status page of a notice (/notices/{id}).
export const STATUS_TEXT = {
	title: 'Notice status',
	notFound: 'We could not find a notice for this link. Check that you opened the whole link.',
	open: 'Received. Nobody has decided yet.',
	actioned: 'We acted on this notice.',
	dismissed: 'We decided not to act on this notice.',
	received: 'Received',
	decided: 'Decided',
	decision: 'Decision',
	again: 'Check again',
	loading: 'Loading the status',
	missing: 'This page needs the whole link you were given when you sent the notice.'
};

// Privacy settings and follow requests.
export const PRIVACY_TEXT = {
	title: 'Privacy',
	switchLabel: 'Private account',
	on: 'Only people you approve can see your posts. New followers need your approval. People who already follow you stay and keep seeing your posts.',
	off: 'Anyone can see your posts and follow you at once. Follow requests that are waiting stay in your list until you approve or deny them.',
	minor: 'Accounts under 18 are private, so this stays on.',
	savedOn: 'Your account is now private.',
	hideNotes: 'Hide notes',
	hideNotesWords:
		"You do not see other people's notes. Your own note stays in the row, so you can read who liked it and delete it, and it stays up for the people who can see it.",
	notesHidden: 'Notes are hidden.',
	notesShown: 'Notes are shown.',
	savedOff: 'Your account is now public.',
	requests: 'Follow requests',
	noRequests: 'No follow requests.',
	approve: 'Approve',
	deny: 'Deny',
	more: 'Load more',
	loading: 'Loading…',
	gone: 'This request is no longer there.',
	settled: { approved: 'Approved', denied: 'Request removed', gone: 'No longer there' },
	people: 'People',
	blocks: 'Blocked accounts',
	mutes: 'Muted accounts',
	statements: 'Statements of reasons'
};

export const requestCount = (n: number, more: boolean): string =>
	n === 0 ? PRIVACY_TEXT.noRequests : `${n}${more ? ' or more' : ''} waiting`;
export const approved = (name: string): string => `${name} can now see your posts.`;
export const denied = (name: string): string => `The request from ${name} was denied.`;

// A profile's menu: block, mute, report.
export const MENU_TEXT = {
	more: 'More',
	mute: 'Mute',
	unmute: 'Unmute',
	block: 'Block',
	report: 'Report profile',
	gone: 'This account is not available, so nothing changed.'
};

export const moreFor = (name: string): string => `More actions for ${name}`;
export const muted = (name: string): string => `${name} is muted. Their posts leave your feeds.`;
export const unmuted = (name: string): string => `${name} is unmuted.`;
export const confirmBlock = (name: string): string =>
	`Block ${name}? You will not see each other's profiles or posts. Any follow between you ends. ${name} is not told. You can unblock in Settings, but that does not bring the follows back.`;

// The lists of blocked and muted accounts.
export const BLOCKS_TEXT = {
	title: 'Blocked accounts',
	lead: 'Blocked people cannot see you, and you cannot see them. They are not told.',
	empty: 'You have not blocked anyone.',
	unblock: 'Unblock',
	settled: 'Unblocked',
	again: 'Block again'
};
export const MUTES_TEXT = {
	title: 'Muted accounts',
	lead: 'Posts by muted accounts do not show in your feeds. Everything else stays as it is.',
	empty: 'You have not muted anyone.',
	unmute: 'Unmute',
	settled: 'Unmuted',
	again: 'Mute again'
};
export const reblocked = (name: string): string => `${name} is blocked.`;
export const unblocked = (name: string): string =>
	`${name} is unblocked. The follows between you did not come back.`;

// Removing a follower from the own list of followers.
export const FOLLOWERS_TEXT = { remove: 'Remove', settled: 'Removed' };
export const confirmRemoveFollower = (name: string): string =>
	`Remove ${name} from your followers? They are not told. They can follow you again, and if your account is private they must ask first.`;
export const removedFollower = (name: string): string => `${name} no longer follows you.`;

// Statements of reasons.
export const STATEMENTS_TEXT = {
	title: 'Statements of reasons',
	lead: 'When we remove or limit something of yours, or suspend your account, we send a statement that says why and how to object.',
	empty: 'You have no statements.',
	decision: 'Decision',
	about: 'About',
	ground: 'Ground',
	reference: 'Rule or law',
	facts: 'What happened',
	redress: 'How to object',
	maker: 'Made by',
	software: 'Software',
	person: 'A person',
	received: 'Sent'
};
export const STATEMENT_ACTION: Record<string, string> = {
	remove: 'Removed',
	restrict: 'Restricted',
	suspend_user: 'Account suspended'
};
export const STATEMENT_TARGET: Record<string, string> = {
	post: 'A post of yours',
	comment: 'A comment of yours',
	note: 'A note of yours',
	instant: 'An instant you sent',
	user: 'Your account',
	message: 'A message of yours'
};
export const STATEMENT_GROUND: Record<string, string> = {
	illegal_content: 'The content is illegal',
	terms: 'The content breaks the terms'
};

// Navigation entries.
export const LINK_TEXT = {
	terms: 'Terms',
	privacy: 'Privacy',
	imprint: 'Imprint',
	contact: 'Contact',
	report: 'Report illegal content'
};
