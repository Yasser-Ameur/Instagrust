// The prefix of the media host as GET /meta reported it, kept apart from the meta module so the
// chat code that builds attachment addresses does not import the shell's module and split it into
// a file of its own on every route. An empty string means none was reported.
let reported = '';

export const mediaPrefix = (): string => reported;

export function setMediaPrefix(prefix: unknown): void {
	reported = typeof prefix === 'string' ? prefix : '';
}
