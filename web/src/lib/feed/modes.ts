// The feed modes (PRD R26, DESIGN 4.7.3): home offers ranked and chronological, reels ranked and
// popular. Ranked is the default the server stores for adults; minors get only chronological and
// popular, so nothing here ever offers a minor the ranked mode, whatever a setting says. Nor is
// ranked offered while the server does not serve it: GET /meta says so (`ranked_enabled`), and an
// unknown answer counts as off (DESIGN 4.2.17).

import { ApiFailure, api } from '#lib/api/client.ts';
import type { FeedPage, Me, Meta } from '#lib/api/types.ts';
import { loadMeta } from '#lib/meta.ts';

export type Surface = 'home' | 'reels';
export type Mode = 'ranked' | 'chronological' | 'popular';

export const MODE_LABEL: Record<Mode, string> = {
	ranked: 'Ranked',
	chronological: 'Newest first',
	popular: 'Popular'
};

// The terms say what each mode uses and records (PRD R29). The legal pages are built in a later
// track; the section carries this id.
export const TERMS_FEED_HREF = '/legal/terms#feed-modes';

// The mode of a surface that profiles nothing.
export const plainMode = (surface: Surface): Mode =>
	surface === 'home' ? 'chronological' : 'popular';

// Whether ranked may be offered: to an adult, while the server serves it. Without an account or
// an answer of GET /meta it is not.
export function rankedOffered(me: Me | null, meta: Meta | null): boolean {
	return !!me && !me.is_minor && meta?.ranked_enabled === true;
}

// The same, once GET /meta has answered or failed.
export async function rankedAllowed(me: Me | null): Promise<boolean> {
	if (!me || me.is_minor) return false;
	return rankedOffered(me, await loadMeta());
}

// The modes offered: both while ranked may be offered, else the plain one alone.
export function modeOptions(surface: Surface, ranked: boolean): Mode[] {
	return ranked ? ['ranked', plainMode(surface)] : [plainMode(surface)];
}

// `mode` when the surface offers it, else the plain mode.
export function allowedMode(surface: Surface, ranked: boolean, mode: unknown): Mode {
	return modeOptions(surface, ranked).find((m) => m === mode) ?? plainMode(surface);
}

// The default GET /me says the server holds, a mode of the surface, else the plain mode.
export function savedMode(surface: Surface, me: Me | null): Mode {
	return allowedMode(
		surface,
		true,
		surface === 'home' ? me?.settings.feed_mode_default : me?.settings.reels_mode_default
	);
}

// The saved default as it may be shown: lowered when ranked is not offered.
export function storedMode(surface: Surface, me: Me | null, ranked: boolean): Mode {
	return allowedMode(surface, ranked, savedMode(surface, me));
}

// A ranked or popular cursor is `<request id>.<offset>` into a snapshot the server keeps for 10
// minutes (DESIGN 4.7.3). A page that answers it under another request id is the fresh first page
// of an expired snapshot: its posts start the list again, they do not follow the old ones.
export function snapshotExpired(cursor: string | null, page: FeedPage): boolean {
	const dot = cursor?.indexOf('.') ?? -1;
	return dot > 0 && cursor!.slice(0, dot) !== page.request_id;
}

// The first run explanation is shown once per account. GET /me carries no field for it, so the
// mark is kept in this browser's storage, under the account's id; another browser shows it once
// more. Storage that cannot be used (some private modes) falls back to this page load.
type MarkStore = Pick<Storage, 'getItem' | 'setItem'>;
const seenThisLoad = new Set<string>();

function browserStorage(): MarkStore | null {
	try {
		return globalThis.localStorage ?? null;
	} catch {
		return null;
	}
}

function seen(key: string, storage: MarkStore | null): boolean {
	try {
		if (!storage) throw new Error('no storage');
		return storage.getItem(key) !== null;
	} catch {
		return seenThisLoad.has(key);
	}
}

const introKey = (me: Me) => `ranked-intro-seen:${me.user.id}`;

// Whether the explanation is to be shown now: the page in front of an adult who has not seen it
// was served ranked. A page served in another mode neither shows it nor spends it.
export function introDue(
	me: Me | null,
	served: Mode | null,
	storage: MarkStore | null = browserStorage()
): boolean {
	return served === 'ranked' && !!me && !me.is_minor && !seen(introKey(me), storage);
}

// True once while the explanation is due, and marks it seen at once: it is shown at most once
// even when the page is left before it is closed.
export function claimIntro(
	me: Me | null,
	served: Mode | null,
	storage: MarkStore | null = browserStorage()
): boolean {
	if (!me || !introDue(me, served, storage)) return false;
	const key = introKey(me);
	try {
		if (!storage) throw new Error('no storage');
		storage.setItem(key, '1');
	} catch {
		seenThisLoad.add(key);
	}
	return true;
}

export type SaveState = 'idle' | 'saving' | 'saved' | 'failed';
type Patch = (body: unknown) => Promise<Me>;

// Saves the chosen mode as the surface's default with PATCH /me. Requests run one at a time:
// choices made while one runs only change what is wanted, and the answer sends one more request
// when the server holds something else, so the server ends on the last choice. A failure keeps
// what the server last confirmed and is never shown as saved.
export class ModeSave {
	state: SaveState = 'idle';
	failure: ApiFailure | null = null;
	confirmed: Mode;
	private want: Mode;
	private running: Promise<void> | null = null;

	constructor(
		private readonly surface: Surface,
		stored: Mode,
		private readonly patch: Patch = (body) => api<Me>('PATCH', '/me', body),
		private readonly onSaved: (me: Me) => void = () => {},
		private readonly onChange: () => void = () => {}
	) {
		this.confirmed = stored;
		this.want = stored;
	}

	choose(mode: Mode): void {
		this.want = mode;
		if (!this.running) this.start();
	}

	retry(): void {
		if (!this.running) this.start();
	}

	// Resolves when no request runs.
	async settled(): Promise<void> {
		while (this.running) await this.running;
	}

	private start(): void {
		if (this.want === this.confirmed) {
			this.state = this.state === 'failed' ? 'idle' : this.state;
			this.onChange();
			return;
		}
		this.running = this.pump().finally(() => {
			this.running = null;
			this.onChange();
		});
	}

	private async pump(): Promise<void> {
		this.failure = null;
		while (this.want !== this.confirmed) {
			const sent = this.want;
			this.state = 'saving';
			this.onChange();
			const field = this.surface === 'home' ? 'feed_mode_default' : 'reels_mode_default';
			try {
				const me = await this.patch({ settings: { [field]: sent } });
				this.confirmed = sent;
				this.onSaved(me);
			} catch (e) {
				this.failure = e instanceof ApiFailure ? e : new ApiFailure('internal', 0, String(e));
				this.state = 'failed';
				return;
			}
		}
		this.state = 'saved';
	}
}
