// A reply to an Instant is an ordinary encrypted chat message. Its first line says what it
// replies to; the photo is never part of it. The line is plain text inside the sealed message, so
// the message format is unchanged and the server never sees it.
// The first line of a reply to an Instant.
export const QUOTE_LINE = 'Replied to your instant';

export const QUOTE_PARAM = 'quote';
export const QUOTE_VALUE = 'instant';

export function quoted(text: string): string {
	return `${QUOTE_LINE}\n${text}`;
}

export function asksForQuote(search: Pick<URLSearchParams, 'get'>): boolean {
	return search.get(QUOTE_PARAM) === QUOTE_VALUE;
}
