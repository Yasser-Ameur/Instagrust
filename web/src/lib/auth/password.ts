// The password rule of the server (crates/sn-accounts/src/routes.rs): 12 to 128 bytes of UTF-8.
// The client counts the same bytes and says it in words: a letter outside the basic Latin alphabet
// takes two bytes or more and an emoji four, so a password of fewer characters can pass and one of
// more can be refused.

const MIN_BYTES = 12;
const MAX_BYTES = 128;

export const PASSWORD_HINT =
	'12 to 128 characters. Letters outside the basic Latin alphabet and emoji count as more than one.';

// What a person is told when the password is refused, in the same words as the hint.
const SHORT = `Too short. Use ${PASSWORD_HINT}`;
const LONG = `Too long. Use ${PASSWORD_HINT}`;

// The sentence for a password the server would refuse, or '' when it would take it. An empty one
// is `empty` (a form may word it for its own field).
export function passwordProblem(value: string, empty = ''): string {
	if (value === '') return empty;
	const bytes = new TextEncoder().encode(value).length;
	if (bytes < MIN_BYTES) return SHORT;
	if (bytes > MAX_BYTES) return LONG;
	return '';
}
