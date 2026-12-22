// The moderators' routes of DESIGN 4.4.3 and DECISIONS Revision 48, as sn-safety answers them. The
// code of the server is the contract: where DESIGN and the code differ, this file follows the
// code (DECISIONS Revision 51). Every id travels in the path or the body, and the only query
// values are the page cursor the server handed out and the page size.

import { ApiFailure, api } from '#lib/api/client.ts';
import { revoke } from './access.ts';
import type { CommentView, Id, Page, PostView, Timestamp, UserBrief } from '#lib/api/types.ts';
import type { Category } from '#lib/api/types.ts';

export type TargetType = 'post' | 'comment' | 'note' | 'user' | 'message' | 'instant' | 'unknown';

// A reported note as the queue shows it: the text that was reported, and whether the note still
// stands.
export type NoteTarget = { id: Id; author_id: Id | null; text: string; live: boolean };
export type Decision = 'dismiss' | 'remove' | 'restrict' | 'suspend_user' | 'close_gone';
export type Ground = 'illegal_content' | 'terms';

// The unverified text of a reported message. `plaintext_verified` is false on every answer of the
// server today; the screen shows the warning whenever it is not true.
export type ReportedMessage = {
	conversation_id: Id;
	seq: number;
	sender_device_id: Id | null;
	plaintext: string;
	ciphertext_retained: boolean;
	plaintext_verified: boolean;
};

export type ModReport = {
	id: Id;
	source: 'user_report' | 'notice';
	category: Category;
	explanation: string;
	target_type: TargetType;
	target_id: Id | null;
	target_url: string | null;
	message: ReportedMessage | null;
	created_at: Timestamp;
};

// A reported Instant as the moderators see it, in any state a hold keeps it in. `photo` comes only
// on the route of the one Instant, in base 64 and no-store, and is null when its file is gone.
// `reporters_opened` holds the times those who reported it opened it, never who they are.
export type ModInstant = {
	id: Id;
	author_id: Id;
	author: UserBrief | null;
	caption: string;
	state: 'sent' | 'unsent' | 'removed' | 'expired' | 'deleted_by_author';
	created_at: Timestamp;
	width: number;
	height: number;
	held: boolean;
	reporters_opened: { opened_at: Timestamp }[];
	photo?: { content_type: string; data: string } | null;
};

// One entry of the queue. The reporter is never in it. `decided_by` says who may decide (a report
// about a moderator or an admin is an admin's), and `no_eligible_decider` flags one nobody may
// decide now.
export type ModItem = {
	report: ModReport;
	target: PostView | CommentView | NoteTarget | UserBrief | ModInstant | null;
	open_reports_on_target: number;
	decided_by: 'moderator' | 'admin';
	no_eligible_decider: boolean;
};

export type ActionBody = {
	target_type: TargetType;
	target_id: Id;
	action: Decision;
	ground: Ground;
	reference: string;
	facts: string;
	report_ids: Id[];
	block_reupload: boolean;
	preserve: boolean;
};

export type ActionDone = { action_id: Id; statement_id: Id | null };

export type AuditRow = {
	id: Id;
	at: Timestamp;
	actor_id: Id | null;
	action: string;
	object_type: string;
	object_id: Id;
	detail: unknown;
};

// The page size of every list: the server's own default is 20 and its largest 50.
export const PAGE_SIZE = 20;

function pagePath(route: string, cursor: string | null): string {
	const query = new URLSearchParams({ limit: String(PAGE_SIZE) });
	if (cursor !== null) query.set('cursor', cursor);
	return `${route}?${query}`;
}

export type ModApi = {
	queue(cursor: string | null): Promise<Page<ModItem>>;
	post(id: Id): Promise<PostView>;
	instant(id: Id): Promise<ModInstant>;
	mapTarget(reportId: Id, type: 'post' | 'comment' | 'user', targetId: Id): Promise<void>;
	act(body: ActionBody): Promise<ActionDone>;
	audit(cursor: string | null): Promise<Page<AuditRow>>;
};

// A 403 on a read means the person is not staff any more (the server answers 403 to a non-moderator on every route of the section).
function read<T>(call: Promise<T>): Promise<T> {
	return call.catch((e: unknown) => {
		if (e instanceof ApiFailure && e.status === 403) revoke();
		throw e;
	});
}

export const modApi: ModApi = {
	queue: (cursor) => read(api<Page<ModItem>>('GET', pagePath('/mod/queue', cursor))),
	post: (id) => read(api<PostView>('GET', `/mod/posts/${encodeURIComponent(id)}`)),
	instant: (id) => read(api<ModInstant>('GET', `/mod/instants/${encodeURIComponent(id)}`)),
	mapTarget: (reportId, type, targetId) =>
		api<void>('POST', `/mod/reports/${encodeURIComponent(reportId)}/target`, {
			target_type: type,
			target_id: targetId
		}),
	act: (body) => api<ActionDone>('POST', '/mod/actions', body),
	audit: (cursor) => read(api<Page<AuditRow>>('GET', pagePath('/mod/audit', cursor)))
};
