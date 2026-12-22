// Capture, reels and stories are left out of the service worker's precache until they are first
// opened (lib/sw/shell.ts), so offline, a page whose code was never fetched cannot open: its
// style sheet or import fails, and kit shows the error page. That page then says why.
export const PAGE_NOT_OFFLINE =
	'This page is not available offline yet. Connect to the internet and open it once.';
// The browser says it is online, but the page's file got no answer.
export const SERVER_UNREACHABLE = 'Check your connection and try again.';

// The error page's heading for a status and the message the hook gave.
export function errorHeading(status: number, message: string): string {
	if (status === 404) return 'Page not found';
	if (message === PAGE_NOT_OFFLINE) return 'You are offline';
	if (message === SERVER_UNREACHABLE) return 'The server could not be reached';
	return 'Something went wrong';
}

// The bundler's preload of a page's style sheet fails first; Chromium, Safari and Firefox word a
// failed import each their own way.
const FAILED_LOAD =
	/unable to preload css|dynamically imported module|importing a module script failed/i;
const FILE = /(https?:\/\/[^\s'"]+\.(?:js|css))/;

type Deps = {
	online: () => boolean;
	fetch: (url: string, init: RequestInit) => Promise<Response>;
	// Ends the check of the file: a network that answers nothing must not hold the page.
	timeout: () => AbortSignal;
	// Where an unknown error left to the error page is logged, as the framework's own hook does.
	log: (error: unknown) => void;
	// The address being opened.
	target: string;
};

// The addresses whose page's file a check found gone, a tab opened before a deploy asking for a
// file the new build no longer has. One entry per address, so checks that overlap (a navigation
// and a preload of another page) never erase or replace each other's. The error page takes its own
// address out when it loads it afresh (reloadsAfterDeploy). Within this document a navigation to
// an address whose file failed cannot succeed, as the browser keeps the failed import; the fresh
// load is a new document, which starts with none.
const gone = new Set<string>();

// Whether the error page now showing loads its address afresh with a full page load, so the new
// build serves it: only when its file was found gone, the reader opened it (a link, a form, back
// or forward; the type afterNavigate gives) and the browser is online. Offline the load would show
// the browser's own offline page, so the address stays marked and the error page asks again when
// the connection comes back. A preload's error never shows the error page, and so never loads.
// The fresh load is a page's first load (`enter`), which never loads again, so this cannot loop,
// and a later deploy in the same tab is met the same way.
export function reloadsAfterDeploy(
	href: string,
	navigation: string | null,
	online: boolean
): boolean {
	if (!online || !gone.has(href) || !['link', 'form', 'popstate'].includes(navigation ?? ''))
		return false;
	gone.delete(href);
	return true;
}

// The error kit shows for a page whose files could not be fetched, or undefined to keep kit's
// own. Offline by the browser's flag, the page is not available offline yet. Online, the file the
// error names is asked for again, within a time limit; when that check fails or times out, the
// server could not be reached. Safari names no file, and only its flag decides.
// `kind` is kit's: unknown for an error thrown by code, framework for a page not found, app for
// an expected error. The framework's own hook logs unknown errors alone, and so does this one.
export async function offlinePageError(
	{ kind, error }: { kind: string; error: unknown },
	deps: Deps
): Promise<{ message: string } | undefined> {
	const explained = await explain(error, deps);
	if (explained === undefined && kind === 'unknown') deps.log(error);
	return explained;
}

async function explain(error: unknown, deps: Deps): Promise<{ message: string } | undefined> {
	if (!(error instanceof Error) || !FAILED_LOAD.test(error.message)) return undefined;
	if (!deps.online()) return { message: PAGE_NOT_OFFLINE };
	const file = FILE.exec(error.message)?.[1];
	if (file === undefined) return undefined;
	let answer: Response;
	try {
		answer = await deps.fetch(file, { method: 'HEAD', cache: 'no-store', signal: deps.timeout() });
	} catch {
		return { message: SERVER_UNREACHABLE };
	}
	if (answer.status === 404) gone.add(deps.target);
	return undefined;
}
