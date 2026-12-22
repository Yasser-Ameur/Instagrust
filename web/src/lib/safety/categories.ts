// The reasons of a report or a notice: the 13 categories of DESIGN 4.4.3, in the order the server
// stores them, each with the words the reader sees. The first seven are about content the law
// forbids, the others about content the terms forbid.

export type Category =
	| 'illegal_csam'
	| 'illegal_terrorism'
	| 'illegal_hate'
	| 'illegal_threat'
	| 'illegal_privacy'
	| 'illegal_ip'
	| 'illegal_other'
	| 'terms_nudity'
	| 'terms_harassment'
	| 'terms_spam'
	| 'terms_self_harm'
	| 'terms_impersonation'
	| 'terms_other';

export const CATEGORIES: { value: Category; label: string; illegal: boolean }[] = [
	{ value: 'illegal_csam', label: 'Sexual images of a child', illegal: true },
	{ value: 'illegal_terrorism', label: 'Terrorism', illegal: true },
	{ value: 'illegal_hate', label: 'Hate against a group of people', illegal: true },
	{ value: 'illegal_threat', label: 'A threat of violence', illegal: true },
	{
		value: 'illegal_privacy',
		label: 'Private images or details shared without consent',
		illegal: true
	},
	{ value: 'illegal_ip', label: 'Copyright or trademark infringement', illegal: true },
	{ value: 'illegal_other', label: 'Another illegal thing', illegal: true },
	{ value: 'terms_nudity', label: 'Nudity or sexual content', illegal: false },
	{ value: 'terms_harassment', label: 'Harassment or bullying', illegal: false },
	{ value: 'terms_spam', label: 'Spam or a scam', illegal: false },
	{ value: 'terms_self_harm', label: 'Self harm', illegal: false },
	{ value: 'terms_impersonation', label: 'Pretending to be someone else', illegal: false },
	{ value: 'terms_other', label: 'Something else that breaks the terms', illegal: false }
];

export function isCategory(value: unknown): value is Category {
	return CATEGORIES.some((c) => c.value === value);
}
