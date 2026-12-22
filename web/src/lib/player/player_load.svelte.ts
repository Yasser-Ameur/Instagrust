// The player's code as a slide loads it (LazyPlayer.svelte): the import, what Try again does and
// what the return of the connection does, driven without a browser by its tests.
import { againAt, loadPlayer, tryAgainStep, type LoadFailure } from './lazy.ts';

type Marks = Pick<Storage, 'getItem' | 'setItem'>;
type Got<T> = { player: T } | { failure: LoadFailure };

// What the slides of one page share. The browser keeps a failed import failed for the page's
// life, so the attempts are counted once per page: every new address is one no slide has tried.
// One import runs at a time, and a slide that asks while it runs waits for it; its success is kept
// here whatever became of the slides that asked, so a slide that comes later takes that player
// with no request, and the page never runs two copies. Each slide checks a failure itself, so none
// waits on another's check.
export class PlayerPage<T> {
	player: T | null = $state.raw(null);
	attempt = 0;
	private inFlight: Promise<{ default: T }> | null = null;

	import(load: () => Promise<{ default: T }>): Promise<{ default: T }> {
		this.inFlight ??= load()
			.then((got) => {
				this.player ??= got.default;
				return got;
			})
			.finally(() => (this.inFlight = null));
		return this.inFlight;
	}
}

// The page's own, for LazyPlayer.
export const playerPage = new PlayerPage<unknown>();

export type PlayerLoadDeps<T> = {
	// The usual import, and the same file under another address.
	importPlayer: () => Promise<{ default: T }>;
	importAt: (url: string) => Promise<{ default: T }>;
	online: () => boolean;
	fetch: (url: string, init: RequestInit) => Promise<Response>;
	timeout: () => AbortSignal;
	marks: () => Marks | null;
	reload: () => void;
	page: PlayerPage<T>;
};

export class PlayerLoad<T> {
	private failed: LoadFailure | null = $state.raw(null);
	// This slide's presses and retries, for the rule that a press after a failed one reloads.
	private tries = 0;
	// Only the latest import may set the failure.
	private run = 0;
	private deps: PlayerLoadDeps<T>;

	constructor(deps: PlayerLoadDeps<T>) {
		this.deps = deps;
	}

	get player(): T | null {
		return this.deps.page.player;
	}

	get failure(): LoadFailure | null {
		return this.player === null ? this.failed : null;
	}

	// Through the page: the file a failure named under the page's next address, else the usual
	// import.
	private importing(failed: LoadFailure | null): Promise<Got<T>> {
		const { importPlayer, importAt, page } = this.deps;
		const url = failed?.url ?? null;
		const load = url === null ? importPlayer : () => importAt(againAt(url, ++page.attempt));
		return loadPlayer(() => page.import(load), this.deps);
	}

	private async settle(got: Promise<Got<T>>): Promise<void> {
		const run = ++this.run;
		this.failed = null;
		const g = await got;
		if (run === this.run && 'failure' in g) this.failed = g.failure;
	}

	start(): Promise<void> {
		return this.player === null ? this.settle(this.importing(null)) : Promise.resolve();
	}

	tryAgain(): Promise<void> | undefined {
		const f = this.failure;
		if (f === null) return;
		const step = tryAgainStep(f, this.tries + 1, this.deps.marks(), this.deps.online());
		if ('reload' in step) {
			this.deps.reload();
			return;
		}
		this.tries += 1;
		return this.settle(this.importing(f));
	}

	// When the connection comes back, the import is asked for again, shared with every other slide:
	// in place when the style sheet failed, under a new address when the error named the code. One
	// that named nothing is left to the next press, which reloads: the browser keeps the failed
	// import, so asking for it again could not recover.
	backOnline(): Promise<void> | undefined {
		const f = this.failure;
		if (f === null || (f.url === null && !f.fresh)) return;
		this.tries += 1;
		return this.settle(this.importing(f));
	}

	stop(): void {
		this.run += 1;
	}

	// Starts the slide and hears the connection come back on `target` (the window), until the
	// function it gives ends both.
	connect(target: Pick<EventTarget, 'addEventListener' | 'removeEventListener'>): () => void {
		void this.start();
		const online = () => void this.backOnline();
		target.addEventListener('online', online);
		return () => {
			target.removeEventListener('online', online);
			this.stop();
		};
	}
}
