// The decision a moderator makes on a report (POST /mod/actions). The rules here mirror the server's
// `check_combination` so a decision the server would refuse with 422 is not offered; the server
// still decides, and every refusal it gives has its sentence (messages.ts). The statement the
// owner will receive is built from the very fields the request carries, by the function the
// owner's own statements page uses, so the preview and the statement cannot differ.

import type { Id, StatementView, UserBrief } from '#lib/api/types.ts';
import { isModerator, revoke } from './access.ts';
import { ActionGuard, QUIET_MS } from './guard.ts';
import type { StatementShown } from '#lib/safety/statements.ts';
import { retryWait } from '#lib/auth/errors.ts';
import {
	modApi,
	type ActionBody,
	type ActionDone,
	type Decision,
	type Ground,
	type ModApi,
	type ModItem,
	type TargetType
} from './api.ts';
import { isolated } from './reveal.ts';
import { REFUSAL, refusal, type RefusalKind } from './messages.ts';
import { MOD_TEXT, SHOWN, cannotSend, tooLong } from './sentences.ts';

// The limits of the server (sn-safety mod_routes.rs): the rule or law at most 500 characters, the
// facts at most 5,000, counted in code points.
export const REFERENCE_MAX = 500;
export const FACTS_MAX = 5_000;

export const codePoints = (text: string): number => Array.from(text).length;

// What each kind of target takes (sn-safety `check_combination`): a post every decision; a comment, a note or an instant
// no restriction; an account or a message no removal; a notice not yet mapped only a dismissal.
// Closing as gone is offered once the content is known to be gone (and never for an unmapped
// notice, which the server refuses).
export function decisionsFor(type: TargetType, gone: boolean): Decision[] {
	const out: Decision[] = ['dismiss'];
	if (type === 'post') out.push('remove', 'restrict', 'suspend_user');
	else if (type === 'comment' || type === 'note' || type === 'instant')
		out.push('remove', 'suspend_user');
	else if (type === 'user' || type === 'message') out.push('restrict', 'suspend_user');
	if (gone && type !== 'unknown') out.push('close_gone');
	return out;
}

// A decision that restricts the owner and so sends a statement.
export const restricts = (d: Decision | ''): boolean =>
	d === 'remove' || d === 'restrict' || d === 'suspend_user';

// Whether the evidence hold can go with the decision: not with closing as gone, not for an
// unmapped notice or a message, which have no files here, and not for an instant, whose report
// holds its photo already and which a decision does not hold for longer.
export const canPreserve = (type: TargetType, d: Decision | ''): boolean =>
	d !== '' && d !== 'close_gone' && type !== 'unknown' && type !== 'message' && type !== 'instant';

// Blocking the same files again goes with the removal of a post only.
export const canBlock = (type: TargetType, d: Decision | ''): boolean =>
	type === 'post' && d === 'remove';

export type Fields = {
	decision: Decision | '';
	ground: Ground | '';
	reference: string;
	facts: string;
	preserve: boolean;
	blockReupload: boolean;
	// Also settle the other open reports about the same content that are in the queue.
	withOthers: boolean;
};

export const emptyFields = (ground: Ground | ''): Fields => ({
	decision: '',
	ground,
	reference: '',
	facts: '',
	preserve: false,
	blockReupload: false,
	withOthers: true
});

// The ground the report's category suggests; the moderator may change it.
export const groundFor = (category: string): Ground =>
	category.startsWith('illegal_') ? 'illegal_content' : 'terms';

// What the server refuses in a written field: a control or bidirectional character but line feed
// and tab, a lone surrogate. U+0000 is a control character.
const REFUSED = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f؜‎‏‪-‮⁦-⁩]|[\ud800-\udfff]/u;

function written(text: string, max: number, missing: string): string | null {
	if (text.trim() === '') return missing;
	const n = codePoints(text);
	if (n > max) return tooLong(max, n);
	if (REFUSED.test(text)) {
		let place = 0;
		for (const ch of text) {
			place++;
			if (REFUSED.test(ch)) return cannotSend(place);
		}
	}
	return null;
}

export type Problems = Partial<Record<'decision' | 'ground' | 'reference' | 'facts', string>>;

export function problems(f: Fields): Problems {
	const out: Problems = {};
	if (f.decision === '') out.decision = MOD_TEXT.chooseDecision;
	if (f.ground === '') out.ground = MOD_TEXT.chooseGround;
	const reference = written(f.reference, REFERENCE_MAX, MOD_TEXT.referenceRequired);
	if (reference) out.reference = reference;
	const facts = written(f.facts, FACTS_MAX, MOD_TEXT.factsRequired);
	if (facts) out.facts = facts;
	return out;
}

export const hasProblems = (p: Problems): boolean => Object.keys(p).length > 0;

// What the decision is about: for a message or an unmapped notice `id` is the report's own id,
// as the server asks.
// `account` names the account a suspension reaches (the author of a post, a comment or a message,
// or the account itself) and `because` the content that is the reason, when there is one.
export type Subject = {
	type: TargetType;
	id: Id;
	name: string;
	account?: string;
	because?: string;
};

// What a decision does, as the check says it: a suspension reaches the author's account, the
// other decisions the content.
export function whatOf(decision: Decision, s: Subject): { verb: string; rest: string } {
	return decision === 'suspend_user'
		? { verb: 'Suspend', rest: s.account ?? s.name }
		: { verb: MOD_TEXT[decision], rest: s.name };
}

// The subject of the decision and the words that name it in a confirmation. For a message or a
// notice not mapped yet the report stands for it, as the server asks.
export function subjectOf(item: ModItem): Subject {
	const r = item.report;
	const who = (u: UserBrief | null | undefined): string =>
		u ? isolated(u.display_name.trim() || u.username) : '';
	const target = item.target;
	if (r.target_type === 'post' && target && 'author' in target)
		return {
			type: 'post',
			id: r.target_id ?? r.id,
			name: `the post by ${who(target.author)}`,
			account: `${who(target.author)}'s account`,
			because: 'This post'
		};
	if (r.target_type === 'comment' && target && 'author' in target)
		return {
			type: 'comment',
			id: r.target_id ?? r.id,
			name: `the comment by ${who(target.author)}`,
			account: `${who(target.author)}'s account`,
			because: 'This comment'
		};
	if (r.target_type === 'note' && target && 'text' in target)
		return {
			type: 'note',
			id: r.target_id ?? r.id,
			name: 'the note',
			account: "the note author's account",
			because: 'This note'
		};
	if (r.target_type === 'user' && target && 'username' in target)
		return {
			type: 'user',
			id: r.target_id ?? r.id,
			name: `the account of ${who(target)}`,
			account: `${who(target)}'s account`
		};
	const type = r.target_type;
	const id = type === 'message' || type === 'unknown' ? r.id : (r.target_id ?? r.id);
	return {
		type,
		id,
		...(type === 'message' ? { account: "the sender's account", because: 'This message' } : {}),
		...(type === 'instant' ? { account: "the sender's account", because: 'This instant' } : {}),
		name:
			type === 'message'
				? 'the sender of the reported message'
				: `the ${type === 'unknown' ? 'content' : type} in this report`
	};
}

export function buildBody(subject: Subject, f: Fields, reportIds: Id[]): ActionBody {
	const decision = f.decision as Decision;
	return {
		target_type: subject.type,
		target_id: subject.id,
		action: decision,
		ground: f.ground as Ground,
		reference: f.reference,
		facts: f.facts,
		report_ids: reportIds,
		block_reupload: canBlock(subject.type, decision) && f.blockReupload,
		preserve: canPreserve(subject.type, decision) && f.preserve
	};
}

// The owner's statement as the owner's own page words it: the same tables, the same fields. It is
// written out here and not imported from safety/statements.ts, which would take that module out of
// the chunk of the statements page (web/test/route_budget.json); a test holds the two equal.
export function describeShown(s: StatementView): StatementShown {
	return {
		id: s.id,
		decision: SHOWN.action[s.action] ?? String(s.action),
		about: SHOWN.target[s.target_type] ?? String(s.target_type),
		ground: SHOWN.ground[s.ground] ?? String(s.ground),
		reference: s.reference,
		facts: s.facts,
		redress: s.redress,
		maker: s.automated ? SHOWN.text.software : SHOWN.text.person,
		sent: s.created_at
	};
}

export type Preview = {
	// Whether the owner gets a statement.
	statement: StatementShown | null;
	duration: string | null;
	// What happens to the reports when there is no statement.
	notes: string[];
};

// The statement the owner will receive, as the owner's own page will show it, from the body the
// request carries. A dismissal and a closing send none.
export function previewOf(body: ActionBody, now: Date = new Date()): Preview {
	if (!restricts(body.action)) {
		return {
			statement: null,
			duration: null,
			notes: [
				MOD_TEXT.noStatement,
				body.action === 'close_gone' ? MOD_TEXT.closedGone : MOD_TEXT.reportersTold
			]
		};
	}
	const view: StatementView = {
		id: '0',
		action: body.action as StatementView['action'],
		target_type: body.target_type as StatementView['target_type'],
		target_id: null,
		ground: body.ground,
		reference: body.reference,
		facts: body.facts,
		automated: false,
		redress: MOD_TEXT.redress,
		created_at: now.toISOString()
	};
	const lasting = body.action === 'restrict' || body.action === 'suspend_user';
	return {
		statement: describeShown(view),
		duration: lasting ? MOD_TEXT.untilFurther : null,
		notes: []
	};
}

export type Stage = 'form' | 'preview' | 'sure' | 'sending' | 'done';

// One decision's state: the form, the check, the second confirmation for a removal or a
// suspension, the call, and what its failure means. The fields are frozen when the check opens, so
// what was shown is what is sent; a failure returns to the form with every field as it was.
export class ActionControl {
	stage: Stage = 'form';
	problems: Problems = {};
	error = '';
	kind: RefusalKind | null = null;
	// The server said the content is gone: closing as gone is then offered.
	gone = false;
	done: ActionDone | null = null;
	body: ActionBody | null = null;
	private readonly guard: ActionGuard;
	private readonly clock: () => number;
	// When the dialog of the final Yes opened.
	private sureAt = -Infinity;

	constructor(
		private readonly subject: Subject,
		private readonly reportIds: () => Id[],
		private readonly api: Pick<ModApi, 'act'> = modApi,
		private readonly onChange: () => void = () => {},
		private readonly onDecided: (ids: Id[]) => void = () => {},
		now: () => number = Date.now,
		// The role of the person now, read again after a 403 (undefined when it cannot be read).
		private readonly roleNow: () => Promise<string | undefined> = async () => undefined
	) {
		this.guard = new ActionGuard(now);
		this.clock = now;
	}

	locked(): boolean {
		return this.guard.locked();
	}

	holdMs(): number {
		return this.guard.remaining();
	}

	get needsSecond(): boolean {
		return this.body?.action === 'remove' || this.body?.action === 'suspend_user';
	}

	// Checks the fields; with none wrong, opens the check of the decision.
	review(f: Fields): boolean {
		if (this.stage !== 'form') return false;
		this.error = '';
		this.kind = null;
		this.problems = problems(f);
		if (hasProblems(this.problems)) {
			this.onChange();
			return false;
		}
		const ids = f.withOthers ? this.reportIds() : this.reportIds().slice(0, 1);
		this.body = buildBody(this.subject, f, ids);
		this.stage = 'preview';
		this.onChange();
		return true;
	}

	// From the check to the second confirmation (a removal or a suspension), or straight to sending.
	proceed(): Promise<void> {
		if (this.stage !== 'preview') return Promise.resolve();
		if (this.needsSecond) {
			this.stage = 'sure';
			this.sureAt = this.clock();
			this.onChange();
			return Promise.resolve();
		}
		return this.send();
	}

	// Back to the form; nothing is lost.
	back(): void {
		if (this.stage === 'preview' || this.stage === 'sure') {
			this.stage = 'form';
			this.onChange();
		}
	}

	// Milliseconds the final Yes still ignores taps: half a second after its dialog opens, so a
	// second tap meant for Continue cannot land on it.
	confirmHoldMs(): number {
		return this.stage === 'sure' ? Math.max(0, this.sureAt + QUIET_MS - this.clock()) : 0;
	}

	confirm(): Promise<void> {
		return this.stage === 'sure' && this.confirmHoldMs() === 0 ? this.send() : Promise.resolve();
	}

	private async send(): Promise<void> {
		if (!this.body || !this.guard.begin()) return;
		this.stage = 'sending';
		this.onChange();
		let hold = 0;
		try {
			this.done = await this.api.act(this.body);
			this.stage = 'done';
			this.error = '';
			this.kind = null;
		} catch (e) {
			const r = refusal(e, 'decide');
			this.error = r.words;
			this.kind = r.kind;
			this.stage = 'form';
			const wait = retryWait(e);
			if (wait) hold = wait.ms;
			if (r.kind === 'gone') this.gone = true;
			if (r.kind === 'forbidden') {
				// The same 403 answers a decision about staff and a person who is not staff any more;
				// the role says which, so the sentence about admins is never shown to the second.
				const role = await this.roleNow();
				if (role !== undefined && !isModerator(role)) {
					revoke();
					this.kind = 'hidden';
					this.error = REFUSAL.hidden;
				}
			}
			// A 404 on a decision is a report another moderator decided and the server no longer
			// shows this one: the queue refreshes and the row goes, as for a decision made first.
			if (r.kind === 'decided' || r.kind === 'not_found') this.onDecided(this.body.report_ids);
		} finally {
			this.guard.end(hold);
		}
		this.onChange();
	}
}
