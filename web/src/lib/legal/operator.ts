import type { OperatorMeta } from '#lib/api/types.ts';

// The operator of an instance writes these details in the server's configuration, so they are text
// from outside the app: they are shown as text, and a link is made only from an address this file
// accepts.

const NO_BLANK = /^\S+$/u;

// An https address with a host and no space. A name or password before the host is refused: the
// text would show one host and the link would lead to another.
export function webHref(value: string | null | undefined): string | null {
	const text = (value ?? '').trim();
	if (!NO_BLANK.test(text) || !text.startsWith('https://')) return null;
	const host = text.slice('https://'.length).split(/[/?#]/u)[0];
	return host === '' || host.includes('@') ? null : text;
}

// A link for a contact: an https address, a mailto address, or a bare email address.
export function contactHref(value: string | null | undefined): string | null {
	const text = (value ?? '').trim();
	const web = webHref(text);
	if (web !== null) return web;
	const address = text.startsWith('mailto:') ? text.slice('mailto:'.length) : text;
	const parts = address.split('@');
	// A colon in the local part is how a refused address such as https://name@host would slip into a
	// mailto link, and the server refuses it too.
	if (
		parts.length !== 2 ||
		parts[0] === '' ||
		parts[0].includes(':') ||
		parts[1] === '' ||
		!NO_BLANK.test(address)
	) {
		return null;
	}
	return `mailto:${address}`;
}

export type OperatorRow = {
	label: string;
	text: string;
	// Set only when the text may be a link.
	href: string | null;
	// Kept as lines: a postal address.
	lines: boolean;
};

// A value is given when it holds a letter or a digit in any script, the rule of the server: spaces,
// zero width characters, direction controls and punctuation alone show nothing.
const SOMETHING = /[\p{L}\p{N}]/u;
const given = (value: string | null | undefined): string | null =>
	value !== null && value !== undefined && SOMETHING.test(value) ? value : null;

// What the operator wrote for transfers: the word none, in any case, stands for the sentence.
export const NO_TRANSFERS =
	'The operator states that your data is not sent outside the European Economic Area.';
const transfersText = (value: string | null): string | null =>
	value !== null && value.trim().toLowerCase() === 'none' ? NO_TRANSFERS : value;

// Whether every row the server calls required would show something.
export function requiredShown(operator: OperatorMeta): boolean {
	return [
		operator.name,
		operator.privacy_contact,
		operator.supervisory_authority_name,
		operator.country,
		operator.transfers,
		operator.contact_languages
	].every((value) => given(value) !== null);
}

// The details that were given, in the order a person looks for them. Nothing given, no row.
export function operatorRows(operator: OperatorMeta): OperatorRow[] {
	const rows: OperatorRow[] = [];
	const add = (label: string, value: string | null, href: string | null, lines = false) => {
		if (value !== null) rows.push({ label, text: value, href, lines });
	};
	add('Operator', given(operator.name), null);
	add('Postal address', given(operator.postal_address), null, true);
	add('Country', given(operator.country), null);
	add('Privacy requests', given(operator.privacy_contact), contactHref(operator.privacy_contact));
	add('Data protection officer', given(operator.dpo_contact), contactHref(operator.dpo_contact));
	add('Representative in the European Union', given(operator.eu_representative), null, true);
	add(
		'Supervisory authority',
		given(operator.supervisory_authority_name),
		webHref(operator.supervisory_authority_url)
	);
	add(
		'Transfers outside the European Economic Area',
		transfersText(given(operator.transfers)),
		null,
		true
	);
	add('Languages', given(operator.contact_languages), null);
	add('Providers that handle data for the operator', given(operator.processors), null, true);
	return rows;
}
