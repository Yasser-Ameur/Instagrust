// Every sentence of the moderator screens, in one place. Short, plain, no dash as sentence
// punctuation. The server's own message is never shown, and neither is any text a user wrote
// except as inert text (reveal.ts).

export const MOD_TEXT = {
	// The queue.
	queueTitle: 'Reports to review',
	queueLead:
		'Open reports and notices, urgent ones first, then the oldest. Each row is one report.',
	urgent: 'Urgent',
	others: 'Other reports',
	empty: 'No open reports.',
	loading: 'Loading…',
	more: 'Load more',
	refresh: 'Refresh',
	refreshing: 'Refreshing…',
	refreshed: 'Updated. Nothing moved.',
	showNew: 'Show new reports',
	open: 'Open',
	tryAgain: 'Try again',
	settled: 'Already decided',
	settledNote: 'Decided or closed by someone else. This row goes at the next refresh.',
	adminDecides: 'An admin decides this.',
	adminOnly: 'This report is about staff, so an admin decides it. You can read it here.',
	nobodyDecides: 'Nobody can decide this now. It stays in the queue.',
	audit: 'Audit log',
	// The report view.
	back: 'Back to the queue',
	reportTitle: 'Report',
	notFoundReport:
		'This report is not in the queue. It may have been decided. Go back and refresh the queue.',
	searchStopped:
		'This report is not in the first 60 reports of the queue, so the search stopped there. Go back and open it from the list.',
	content: 'Reported content',
	reason: 'Reason',
	source: 'Source',
	sourceNotice: 'Notice',
	sourceReport: 'Report from a person',
	received: 'Received',
	explanation: 'What the report says',
	noExplanation: 'The report has no text.',
	address: 'Address in the notice',
	noAddress: 'No address.',
	notMapped: 'The notice is not mapped to anything yet.',
	hiddenNote: 'Hidden characters are shown as markers such as U+202E.',
	targetMissing: 'The content is not there any more.',
	author: 'Author',
	caption: 'Caption',
	comment: 'Comment',
	account: 'Account',
	state: 'State',
	noText: 'No text.',
	note: 'Note',
	noteGone: 'This note has expired, been replaced or been deleted.',
	// A reported Instant.
	sentAt: 'Sent',
	showPhoto: 'Show photo',
	hidePhoto: 'Hide photo',
	photoHidden: 'The photo stays hidden until you choose Show photo.',
	noPhoto: 'The photo is not kept any more.',
	heldNote: 'Kept as evidence for a report. The author and the recipients no longer see it.',
	reporterOpened: 'The reporter opened it',
	reporterNotOpened: 'The reporter did not open it.',
	instantStates: {
		sent: 'Sent',
		unsent: 'Unsent by the author',
		removed: 'Removed by a moderator',
		expired: 'No longer open to others',
		deleted_by_author: 'Deleted by the author'
	} as Record<string, string>,
	// A reported message.
	unverified: 'Plaintext not verified',
	unverifiedWhy:
		'The person who reported wrote this text. The server cannot check that it matches the message.',
	verified: 'Plaintext verified',
	messageIn: 'Message position',
	kept: 'The encrypted message is kept.',
	notKept: 'The encrypted message is not kept.',
	// Media.
	showMedia: 'Show',
	hideMedia: 'Hide',
	mediaHidden: 'Media stays hidden until you choose Show.',
	noMedia: 'No file to show.',
	mediaFailed: 'The file could not be loaded.',
	// The target mapping of a notice.
	mapTitle: 'Map this notice',
	mapLead:
		'The notice names an address the server could not match. Say what it points to, then check what the server found.',
	mapType: 'It points to',
	mapId: 'Number',
	mapIdHint: 'The number of the post, the comment or the account.',
	mapPost: 'A post',
	mapComment: 'A comment',
	mapUser: 'An account',
	mapSuggest: 'The address looks like this. Use it',
	mapLook: 'Look it up',
	mapFound: 'This is what the server found. Check it, then confirm.',
	mapNotChecked:
		'The server checks that it exists when you confirm. Only a post can be looked up first.',
	mapConfirm: 'Confirm the mapping',
	mapDone: 'The notice is mapped. This is what the server resolved.',
	mapNeedId: 'Enter the number.',
	mapBadId: 'Use digits only.',
	// The decision form.
	decide: 'Decide',
	decision: 'Decision',
	ground: 'Ground',
	reference: 'Rule or law',
	referenceHint: 'Name the rule or the law this decision rests on.',
	facts: 'Facts',
	factsHint: 'Say what happened. The owner reads this in the statement.',
	chooseDecision: 'Choose a decision.',
	chooseGround: 'Choose a ground.',
	referenceRequired: 'Name the rule or the law.',
	factsRequired: 'Say what happened.',
	preserve: 'Keep the files as evidence',
	preserveHint: 'Holds the files of this content for a while, so nothing erases them.',
	block: 'Block the same files from being uploaded again',
	review: 'Review the decision',
	justDismiss: 'Only a dismissal is possible here, because the content is not known.',
	// The two steps before sending.
	previewTitle: 'Check the decision',
	statementTitle: 'The owner will receive this statement',
	noStatement: 'Nobody gets a statement for this decision.',
	reportersTold: 'The people who reported are told the result.',
	closedGone: 'The reports are closed because the content is no longer available.',
	duration: 'How long',
	untilFurther: 'Until further notice',
	continue: 'Continue',
	send: 'Send the decision',
	cancel: 'Cancel',
	sending: 'Sending…',
	sure: 'Are you sure?',
	done: 'Decision recorded. The reports are decided.',
	doneStatement: 'The owner was sent the statement.',
	close: 'Close',
	// What the server's own wording of a statement says for the owner (DECISIONS Revision 48).
	redress:
		'You can ask for this decision to be reviewed by replying to the contact address in the legal notice, refer it to an out of court dispute settlement body certified under Article 21 of the Digital Services Act, or take it to a court.',
	// The audit view.
	auditTitle: 'Audit log',
	auditLead: 'What moderators and the system did, newest first. Read only.',
	auditEmpty: 'The audit log is empty.',
	by: 'By',
	nobody: 'The system',
	on: 'On',
	detail: 'Detail',
	// A decision's own words.
	dismiss: 'Dismiss',
	dismissHint: 'No action on the content. The people who reported are told it was reviewed.',
	remove: 'Remove',
	removeHint: 'Takes the content down. The owner gets a statement.',
	restrict: 'Restrict',
	restrictHint: 'Limits the content or the account. The owner gets a statement.',
	suspend_user: 'Suspend the account',
	suspend_userHint: 'Suspends the account of the owner. The owner gets a statement.',
	close_gone: 'Close as gone',
	close_goneHint: 'The content is gone. Closes the reports and sends no statement.',
	illegal_content: 'Illegal content',
	terms: 'Breaks the terms'
};

export const TARGET_WORDS: Record<string, string> = {
	post: 'Post',
	comment: 'Comment',
	note: 'Note',
	user: 'Account',
	message: 'Message',
	instant: 'Instant',
	unknown: 'Not mapped yet'
};

export const counts = (n: number): string =>
	n === 1 ? '1 open report on this content' : `${n} open reports on this content`;
export const newWaiting = (n: number): string =>
	n === 1 ? '1 new report is waiting.' : `${n} new reports are waiting.`;
export const alsoSettle = (n: number): string =>
	n === 1
		? 'Settle the other open report about this content too'
		: `Settle the other ${n} open reports about this content too`;
export const settlesCount = (n: number): string =>
	n === 1 ? 'This decision settles 1 report.' : `This decision settles ${n} reports.`;
export const tooLong = (max: number, n: number): string =>
	`Use at most ${max.toLocaleString('en-US')} characters; this has ${n.toLocaleString('en-US')}.`;
export const cannotSend = (place: number): string =>
	`Character ${place} cannot be sent. Remove it.`;
export const sureTitle = (name: string): string =>
	`Remove ${name}? The owner is told, and this screen cannot undo it.`;
// A suspension reaches the account of the author, whatever it was reached through.
export const sureSuspend = (account: string, because: string | null): string =>
	`Suspend ${account}? ${because ? `${because} is the reason. ` : ''}The owner is told why, and this screen cannot undo it.`;
export const confirmLabel = (decision: 'remove' | 'suspend_user'): string =>
	decision === 'remove' ? 'Yes, remove it' : 'Yes, suspend the account';
export const noLongerOpen = (n: number): string =>
	n === 1 ? '1 report was decided meanwhile.' : `${n} reports were decided meanwhile.`;

// Time since something happened, in the words of a list.
export function ageWords(iso: string, now: number): string {
	const at = Date.parse(iso);
	if (Number.isNaN(at)) return '';
	const s = Math.max(0, Math.floor((now - at) / 1000));
	const unit = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'} ago`;
	if (s < 60) return 'Just now';
	if (s < 3600) return unit(Math.floor(s / 60), 'minute');
	if (s < 86_400) return unit(Math.floor(s / 3600), 'hour');
	return unit(Math.floor(s / 86_400), 'day');
}

// The reasons of a report, in the words of the report form (safety/categories.ts).
export const REASONS: Record<string, string> = {
	illegal_csam: 'Sexual images of a child',
	illegal_terrorism: 'Terrorism',
	illegal_hate: 'Hate against a group of people',
	illegal_threat: 'A threat of violence',
	illegal_privacy: 'Private images or details shared without consent',
	illegal_ip: 'Copyright or trademark infringement',
	illegal_other: 'Another illegal thing',
	terms_nudity: 'Nudity or sexual content',
	terms_harassment: 'Harassment or bullying',
	terms_spam: 'Spam or a scam',
	terms_self_harm: 'Self harm',
	terms_impersonation: 'Pretending to be someone else',
	terms_other: 'Something else that breaks the terms'
};

// A statement of reasons in the words of the owner's own page (safety/sentences.ts and
// safety/statements.ts), which the preview must match.
export const SHOWN = {
	action: {
		remove: 'Removed',
		restrict: 'Restricted',
		suspend_user: 'Account suspended'
	} as Record<string, string>,
	target: {
		post: 'A post of yours',
		comment: 'A comment of yours',
		note: 'A note of yours',
		instant: 'An instant you sent',
		user: 'Your account',
		message: 'A message of yours'
	} as Record<string, string>,
	ground: {
		illegal_content: 'The content is illegal',
		terms: 'The content breaks the terms'
	} as Record<string, string>,
	text: { person: 'A person', software: 'Software' },
	labels: {
		decision: 'Decision',
		about: 'About',
		ground: 'Ground',
		reference: 'Rule or law',
		facts: 'What happened',
		maker: 'Made by',
		redress: 'How to object'
	}
};

// "12 / 500": the characters typed against the limit, counted in code points.
export const counted = (text: string, max: number): string =>
	`${Array.from(text).length.toLocaleString('en-US')} / ${max.toLocaleString('en-US')}`;
