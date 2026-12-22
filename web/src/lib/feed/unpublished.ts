// The author's own posts still processing or failed (DESIGN 6.5, PRD section 6). The server sends
// them only to the author, in `unpublished` of their own first grid page; the profile shows them
// as tiles before the published ones, a failed one with its cause in words and Delete.
import { ApiFailure, api } from '#lib/api/client.ts';
import type { ImageRef, MediaView, PostView } from '#lib/api/types.ts';
import { mediaFailureMessage } from '#lib/media/failure_words.ts';

const MAX_DESCRIPTION = 120;

// The caption describes a tile when there is one; DESIGN has no alt text field of its own.
export function describePost(p: PostView): string {
	const caption = p.caption.trim();
	if (caption === '') return p.kind === 'photo' ? 'Photo post' : 'Video post';
	return caption.length > MAX_DESCRIPTION ? `${caption.slice(0, MAX_DESCRIPTION)}…` : caption;
}

// What a tile shows of a post: its first medium's renditions (a video's poster) once ready.
export function tileCover(m: MediaView | undefined): ImageRef | null {
	if (!m || m.state !== 'ready') return null;
	const renditions = m.kind === 'image' ? m.renditions : m.poster ? [m.poster] : [];
	if (renditions.length === 0) return null;
	return {
		thumbhash: m.thumbhash ?? '',
		width: m.width ?? renditions[0].width,
		height: m.height ?? renditions[0].height,
		renditions
	};
}

// The words for the code of the post's first failed medium; a post the server failed without one,
// such as one swept after waiting a day, failed on the server.
export function failureWords(p: PostView): string {
	const m = p.media.find((x) => x.state === 'failed' && x.failure !== null);
	return mediaFailureMessage(m?.failure ?? 'internal', m?.kind ?? 'image');
}

// DELETE /posts/{post_id}: 204, or 404 for a post already gone, which counts as deleted.
export async function deleteUnpublished(id: string): Promise<void> {
	try {
		await api<void>('DELETE', `/posts/${id}`);
	} catch (e) {
		if (!(e instanceof ApiFailure && e.status === 404)) throw e;
	}
}

// "No posts yet." is said only once the grid ended empty and no unpublished tile shows.
export function noPostsYet(
	loaded: boolean,
	ended: boolean,
	posts: number,
	unpublished: number
): boolean {
	return loaded && ended && posts === 0 && unpublished === 0;
}

// While a processing tile is on screen the profile asks again: first after 2 s, doubling while
// nothing changed up to 30 s, back to 2 s after a change. Nothing is sent while the page is hidden
// or the browser offline; coming back asks at once. It stops once no post is processing. On a 401
// it asks GET /me (`signedOut`): signed out, it stops and the ended session sends the reader to
// sign in as every 401 does; still signed in, or no answer within 10 s, the 401 counts as a failed
// check. A 429 makes the next wait at least its Retry-After.
export const POLL_FIRST_MS = 2_000;
export const POLL_MAX_MS = 30_000;
export const ME_TIMEOUT_MS = 10_000;

// A check that saw a change and then failed: the watch starts again at 2 s, no sooner than the
// failure's Retry-After, and a 401 among them is handled as any 401.
export class ChangedThenFailed extends Error {
	constructor(readonly failure: unknown) {
		super('the check saw a change, then failed');
	}
}

export type PollDeps = {
	pending: () => boolean;
	// Reads the first page again; true when the unpublished posts or the grid changed.
	check: () => Promise<boolean>;
	signedOut: () => Promise<boolean>;
	visible: () => boolean;
	online: () => boolean;
	later: (fn: () => void, ms: number) => () => void;
	on: (type: 'visible' | 'online', fn: () => void) => () => void;
};

// The parts of a watch the browser gives: the page's visibility, the connection, timers and the
// events that bring either back. `signedOut` reads GET /me (refreshMe) for a 401.
export function browserWatch(
	signedOut: () => Promise<boolean>
): Omit<PollDeps, 'pending' | 'check'> {
	return {
		signedOut,
		visible: () => document.visibilityState === 'visible',
		online: () => navigator.onLine,
		later: (fn, ms) => {
			const t = setTimeout(fn, ms);
			return () => clearTimeout(t);
		},
		on: (type, fn) => {
			const target = type === 'visible' ? document : window;
			const event = type === 'visible' ? 'visibilitychange' : 'online';
			target.addEventListener(event, fn);
			return () => target.removeEventListener(event, fn);
		}
	};
}

export function pollUnpublished(deps: PollDeps): { kick(): void; stop(): void } {
	let wait = POLL_FIRST_MS;
	let cancel: (() => void) | null = null;
	let running = false;
	let stopped = false;

	const schedule = () => {
		if (stopped || cancel || running || !deps.pending()) return;
		cancel = deps.later(() => {
			cancel = null;
			void tick();
		}, wait);
	};
	const tick = async () => {
		if (stopped || !deps.pending() || !deps.visible() || !deps.online()) return;
		running = true;
		let changed = false;
		let floor = 0;
		try {
			changed = await deps.check();
		} catch (thrown) {
			let e = thrown;
			if (e instanceof ChangedThenFailed) {
				changed = true;
				e = e.failure;
			}
			// A 401: GET /me says whether the session ended. If it did, the watch stops and the ended
			// session sends the reader to sign in; if not, it counts as any failed check.
			if (e instanceof ApiFailure && e.status === 401 && (await signedOut())) {
				running = false;
				stop();
				return;
			}
			if (e instanceof ApiFailure && e.status === 429) floor = (e.retryAfter ?? 0) * 1000;
		} finally {
			running = false;
		}
		wait = Math.max(floor, changed ? POLL_FIRST_MS : Math.min(wait * 2, POLL_MAX_MS));
		schedule();
	};
	// GET /me within ME_TIMEOUT_MS; no answer or a failure counts as still signed in.
	const signedOut = () => {
		let cancelTimeout = () => {};
		const timeout = new Promise<boolean>((resolve) => {
			cancelTimeout = deps.later(() => resolve(false), ME_TIMEOUT_MS);
		});
		const answer = deps.signedOut().catch(() => false);
		return Promise.race([answer, timeout]).finally(() => cancelTimeout());
	};
	const back = () => {
		if (stopped || cancel || running) return;
		void tick();
	};
	const offs = [deps.on('visible', back), deps.on('online', back)];
	function stop(): void {
		stopped = true;
		cancel?.();
		cancel = null;
		for (const off of offs.splice(0)) off();
	}

	return {
		// A wait or a request already under way keeps its backoff: each answer that sets the list kicks.
		kick() {
			if (cancel || running) return;
			wait = POLL_FIRST_MS;
			schedule();
		},
		stop
	};
}

// How long a check waits for the posts of waiting tiles; one that answers later still lands, and
// is not asked for again while it runs.
export const ASK_WAIT_MS = 10_000;

// One check of the watch on the own profile: reads the first page again (its list reaches `tiles`
// through the grid), then asks for the post of each tile waiting for one, waiting at most
// ASK_WAIT_MS. `counts` hears that the profile's counts may have changed: the grid or the tiles
// changed, or a tile published. True when anything changed; a failure of the read or of an ask
// answered in time is thrown, so it counts as a failed check.
export async function checkOwnTiles(
	grid: { refresh(): Promise<number>; takeFailure(): unknown },
	tiles: {
		posts: PostView[];
		askWaiting(
			get: (id: string, signal: AbortSignal) => Promise<PostView>,
			published: () => void
		): Promise<void>;
	},
	get: (id: string, signal: AbortSignal) => Promise<PostView>,
	counts: () => void,
	later: (fn: () => void, ms: number) => () => void
): Promise<boolean> {
	// Which posts are tiles and in what state; a tile that starts waiting moves in `posts` only.
	const signature = () =>
		tiles.posts
			.map((p) => `${p.id}:${p.state}`)
			.sort()
			.join(',');
	const was = signature();
	const added = await grid.refresh();
	const failure = grid.takeFailure();
	if (failure) throw failure;
	const changed = added > 0 || signature() !== was;
	if (changed) counts();
	let cancelWait = () => {};
	const wait = new Promise<void>((resolve) => {
		cancelWait = later(resolve, ASK_WAIT_MS);
	});
	try {
		await Promise.race([tiles.askWaiting(get, counts), wait]).finally(() => cancelWait());
	} catch (e) {
		throw changed ? new ChangedThenFailed(e) : e;
	}
	return changed || signature() !== was;
}

// Orders the requests and the deletes of the page's life: a list sent at mark m was sent after
// every delete that finished before m.
let clock = 0;
export function mark(): number {
	return ++clock;
}
