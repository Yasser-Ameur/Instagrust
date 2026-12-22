// The public notice of DESIGN 4.4.3 (POST /notices, DSA Article 16): anyone may send one, signed
// in or not. The client checks what the server checks, to save a round trip; the server decides.
// The answer holds the status link, which carries the only token that ever opens the notice's
// status page; it is shown once and kept nowhere.

import { ApiFailure, api } from '#lib/api/client.ts';
import { retryWait } from '#lib/auth/errors.ts';
import { isCategory, type Category } from './categories.ts';
import { NOTICE_FAILURES, safetyMessage } from './messages.ts';
import { NOTICE_TEXT } from './sentences.ts';
import { emailProblem, explanationProblem, nameProblem, urlProblem } from './text.ts';

export type NoticeFields = {
	url: string;
	category: Category | '';
	explanation: string;
	name: string;
	email: string;
	goodFaith: boolean;
};

export type NoticeBody = {
	target_url: string;
	category: Category;
	explanation: string;
	reporter_name: string | null;
	reporter_email: string | null;
	good_faith: true;
};

export type NoticeReceipt = { id: string; status_url: string };

export type NoticeErrors = Partial<Record<keyof NoticeFields, string>>;

export function validateNotice(f: NoticeFields): { body: NoticeBody | null; errors: NoticeErrors } {
	const errors: NoticeErrors = {};
	const url = f.url.trim();
	const urlError = urlProblem(url);
	if (urlError) errors.url = urlError;
	if (!isCategory(f.category)) errors.category = NOTICE_TEXT.chooseReason;
	const explanation = explanationProblem(f.explanation, true);
	if (explanation) errors.explanation = explanation;
	const name = nameProblem(f.name);
	if (name) errors.name = name;
	const email = emailProblem(f.email);
	if (email) errors.email = email;
	if (!f.goodFaith) errors.goodFaith = NOTICE_TEXT.goodFaithRequired;
	if (Object.keys(errors).length > 0 || !isCategory(f.category)) return { body: null, errors };
	return {
		errors,
		body: {
			target_url: url,
			category: f.category,
			explanation: f.explanation,
			reporter_name: f.name === '' ? null : f.name,
			reporter_email: f.email === '' ? null : f.email,
			good_faith: true
		}
	};
}

const FRAGMENT = /^#[A-Za-z0-9_-]{43}$/;

// The status link of a receipt, when it names that notice and carries a token in its fragment (43
// characters of base64url, DECISIONS Revision 40); otherwise none, and the form says so.
export function receiptLink(receipt: NoticeReceipt): string | null {
	let url: URL;
	try {
		url = new URL(receipt.status_url);
	} catch {
		return null;
	}
	if (url.protocol !== 'https:' && url.protocol !== 'http:') return null;
	if (url.pathname !== `/notices/${receipt.id}` || url.search !== '') return null;
	return FRAGMENT.test(url.hash) ? url.href : null;
}

export type NoticeSend = (body: NoticeBody) => Promise<NoticeReceipt>;

export const sendNotice: NoticeSend = (body) => api<NoticeReceipt>('POST', '/notices', body);

const DEFAULT_WAIT_S = 10;

export class NoticeControl {
	fields: NoticeFields = {
		url: '',
		category: '',
		explanation: '',
		name: '',
		email: '',
		goodFaith: false
	};
	phase: 'editing' | 'sending' | 'sent' = 'editing';
	errors: NoticeErrors = {};
	// The sentence above the form for a field problem or a refusal.
	summary = '';
	error = '';
	// The status link, once sent; null when the answer carried none the page can trust.
	link: string | null = null;
	private waitUntil = -Infinity;

	constructor(
		private readonly send: NoticeSend = sendNotice,
		private readonly onChange: () => void = () => {},
		private readonly now: () => number = Date.now
	) {}

	waiting(): boolean {
		return this.now() < this.waitUntil;
	}

	holdMs(): number {
		return Math.max(0, this.waitUntil - this.now());
	}

	async submit(): Promise<void> {
		if (this.phase !== 'editing' || this.waiting()) return;
		this.error = '';
		const { body, errors } = validateNotice(this.fields);
		this.errors = errors;
		this.summary = body ? '' : NOTICE_TEXT.fix;
		if (!body) {
			this.onChange();
			return;
		}
		this.phase = 'sending';
		this.onChange();
		try {
			const receipt = await this.send(body);
			this.link = receiptLink(receipt);
			this.phase = 'sent';
		} catch (e) {
			this.phase = 'editing';
			this.error = safetyMessage(NOTICE_FAILURES, e);
			if (e instanceof ApiFailure && retryWait(e)) {
				const seconds = e.retryAfter !== null && e.retryAfter > 0 ? e.retryAfter : DEFAULT_WAIT_S;
				this.waitUntil = this.now() + seconds * 1000;
			}
		}
		this.onChange();
	}
}
