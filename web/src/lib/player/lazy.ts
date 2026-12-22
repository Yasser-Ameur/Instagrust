// Loading the player's code, which comes in a chunk of its own and is left out of the service
// worker's precache. When it does not come, the slide says so instead of the page failing: the
// reader may be offline, or a deploy may have replaced the file the open page still asks for.
// What Try again does is tryAgainStep's to say.

// `url` is the player's code to import under a new address, when the error named it. `fresh` marks
// a failure of the player's style sheet: the bundler preloads it before importing the code, and
// imports nothing when it fails, so importing the usual way again is a new attempt.
export type LoadFailure = {
	kind: 'offline' | 'gone' | 'failed';
	url: string | null;
	fresh?: true;
};

type Deps = {
	online: () => boolean;
	fetch: (url: string, init: RequestInit) => Promise<Response>;
	// Ends the check of the file: a network that answers nothing must not hold the slide.
	timeout: () => AbortSignal;
};

// Chromium and Firefox name the file in the error; Safari does not. The bundler's own error for
// the style sheet reads the same in every browser.
const FILE = /(https?:\/\/[^\s'"]+\.(?:js|css))/;
const STYLE = /^Unable to preload CSS/;

// What became of the player's import. The file the error names is checked, so a deploy that
// replaced it is told apart from a network that failed.
export async function loadFailure(error: unknown, deps: Deps): Promise<LoadFailure> {
	const message = error instanceof Error ? error.message : String(error);
	const file = FILE.exec(message)?.[1] ?? null;
	const fresh = STYLE.test(message);
	const of = (kind: LoadFailure['kind']): LoadFailure =>
		fresh ? { kind, url: null, fresh } : { kind, url: file };
	if (!deps.online()) return of('offline');
	if (file === null) return of('failed');
	try {
		const answer = await deps.fetch(file, {
			method: 'HEAD',
			cache: 'no-store',
			signal: deps.timeout()
		});
		return of(answer.status === 404 ? 'gone' : 'failed');
	} catch {
		// No answer, or none in time: it cannot tell, and Try again is offered as for a network
		// failure.
		return of('offline');
	}
}

export async function loadPlayer<T>(
	load: () => Promise<{ default: T }>,
	deps: Deps
): Promise<{ player: T } | { failure: LoadFailure }> {
	try {
		return { player: (await load()).default };
	} catch (e) {
		return { failure: await loadFailure(e, deps) };
	}
}

// The address Try again imports: the browser keeps a failed import as failed for the page's
// life, so the same file is asked for under a new query. Null where the error named no file.
export function againUrl(failure: LoadFailure, attempt: number): string | null {
	return failure.url === null ? null : againAt(failure.url, attempt);
}

export function againAt(url: string, attempt: number): string {
	return `${url}?again=${attempt}`;
}

const RELOADED = 'player-reloaded';

type Marks = Pick<Storage, 'getItem' | 'setItem'>;

// Whether Try again reloads the page: only for a file a deploy replaced, once per file in this
// tab, so a page that still cannot find it after the reload imports again instead of reloading
// for ever. With no storage that can keep the mark (null, or one that throws), every press
// reloads: each reload is the reader's own press, so it never loops.
export function reloadsFor(failure: LoadFailure, storage: Marks | null): boolean {
	if (failure.kind !== 'gone') return false;
	const url = failure.url ?? '';
	try {
		if (storage === null) return true;
		if (storage.getItem(RELOADED) === url) return false;
		storage.setItem(RELOADED, url);
		return true;
	} catch {
		return true;
	}
}

// The session storage when it can be both read and written (private modes and blocked storage
// throw on one or the other), else null.
export function markStore(session: () => Marks): Marks | null {
	try {
		const s = session();
		s.setItem(RELOADED, s.getItem(RELOADED) ?? '');
		return s;
	} catch {
		return null;
	}
}

// What a press of Try again does, `attempt` counting this press. When the style sheet failed, the
// code was never asked for, and a press imports again in place, online or not. With a file named,
// it imports that file under a new address, or reloads once when a deploy replaced it. With no
// file named (Safari), the failed import cannot be asked for under a new address: online a press
// reloads the page, offline it keeps the page and asks for the import again. Online, a press
// after one whose import failed again reloads: a file the chunk imports may be what failed, and
// the browser keeps that failure, so no new address for the chunk can recover. Offline a press
// never reloads.
export function tryAgainStep(
	failure: LoadFailure,
	attempt: number,
	storage: Marks | null,
	online: boolean
): { reload: true } | { retry: true } | { load: string } {
	if (failure.fresh && failure.kind !== 'gone') return { retry: true };
	const url = againUrl(failure, attempt);
	if (online && (url === null || attempt > 1)) return { reload: true };
	if (url === null) return { retry: true };
	if (reloadsFor(failure, storage)) return { reload: true };
	return { load: url };
}
