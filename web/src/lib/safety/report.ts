// The report of a post, a comment, a user or a message (DESIGN 4.4.3: POST /reports). A message
// report carries the plaintext this device decrypted and the message's place; it is sent only by
// the reporter. The control keeps the draft: a refusal, a 429 included, changes the sentence and
// the phase and never the text.

import { ApiFailure, api } from '#lib/api/client.ts';
import { retryWait } from '#lib/auth/errors.ts';
import type { Category } from './categories.ts';
import { REPORT_FAILURES, safetyMessage } from './messages.ts';
import { REPORT_TEXT } from './sentences.ts';
import { EXPLANATION_MAX, counter, explanationProblem } from './text.ts';

export type ReportTarget =
	| { type: 'post' | 'comment' | 'user' | 'note' | 'instant'; id: string }
	| { type: 'message'; conversationId: string; seq: number; plaintext: string };

// The entry point chat uses to report a message once it exists: the conversation,
// the message's place and the plaintext this device decrypted. Null when the server would refuse
// it: a negative or fractional place, or a plaintext that is empty, only white space or over
// 20,000 characters.
export const PLAINTEXT_MAX = 20_000;

export function messageTarget(
	conversationId: string,
	seq: number,
	plaintext: string
): ReportTarget | null {
	if (!/^[0-9]{1,20}$/.test(conversationId)) return null;
	if (!Number.isSafeInteger(seq) || seq < 0) return null;
	if (plaintext.trim() === '' || Array.from(plaintext).length > PLAINTEXT_MAX) return null;
	if (plaintext.includes('\0')) return null;
	return { type: 'message', conversationId, seq, plaintext };
}

export type ReportBody = {
	target_type: 'post' | 'comment' | 'user' | 'note' | 'instant' | 'message';
	target_id?: string;
	category: Category;
	explanation: string;
	conversation_id?: string;
	message_seq?: number;
	message_plaintext?: string;
};

export function reportBody(
	target: ReportTarget,
	category: Category,
	explanation: string
): ReportBody {
	if (target.type === 'message')
		return {
			target_type: 'message',
			category,
			explanation,
			conversation_id: target.conversationId,
			message_seq: target.seq,
			message_plaintext: target.plaintext
		};
	return { target_type: target.type, target_id: target.id, category, explanation };
}

export type ReportSend = (body: ReportBody) => Promise<void>;

export const sendReport: ReportSend = async (body) => {
	await api<unknown>('POST', '/reports', body);
};

const DEFAULT_WAIT_S = 10;

// The sign in address that returns to `path` and `search` of this site.
export const signInHref = (path: string, search: string): string =>
	`/login?next=${encodeURIComponent(path + search)}`;

export class ReportControl {
	category: Category | null = null;
	explanation = '';
	phase: 'editing' | 'sending' | 'sent' = 'editing';
	// The sentence for the last refusal, and the sentences for the fields.
	error = '';
	errors: { category?: string; explanation?: string } = {};
	// True after a 401: the dialog then offers Sign in, which comes back to this place.
	signedOut = false;
	private waitUntil = -Infinity;

	constructor(
		private readonly target: ReportTarget,
		private readonly send: ReportSend = sendReport,
		private readonly onChange: () => void = () => {},
		private readonly now: () => number = Date.now
	) {}

	// "12 / 5,000", for the counter under the explanation.
	get count(): string {
		return counter(this.explanation, EXPLANATION_MAX);
	}

	// Whether a 429's wait is still running.
	waiting(): boolean {
		return this.now() < this.waitUntil;
	}

	clearError(): void {
		this.error = '';
		this.onChange();
	}

	async submit(): Promise<void> {
		if (this.phase !== 'editing' || this.waiting()) return;
		this.errors = {};
		this.error = '';
		this.signedOut = false;
		const explanation = explanationProblem(this.explanation, false);
		if (this.category === null) this.errors.category = REPORT_TEXT.chooseReason;
		if (explanation) this.errors.explanation = explanation;
		if (this.category === null || explanation) {
			this.onChange();
			return;
		}
		this.phase = 'sending';
		this.onChange();
		try {
			await this.send(reportBody(this.target, this.category, this.explanation));
			this.phase = 'sent';
		} catch (e) {
			this.phase = 'editing';
			this.error = safetyMessage(REPORT_FAILURES, e);
			this.signedOut = e instanceof ApiFailure && e.status === 401;
			if (e instanceof ApiFailure && retryWait(e)) {
				const seconds = e.retryAfter !== null && e.retryAfter > 0 ? e.retryAfter : DEFAULT_WAIT_S;
				this.waitUntil = this.now() + seconds * 1000;
			}
		}
		this.onChange();
	}

	// How long the send button stays held, in milliseconds.
	holdMs(): number {
		return Math.max(0, this.waitUntil - this.now());
	}
}
