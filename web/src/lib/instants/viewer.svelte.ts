// The state of one Instant being opened. Opening is a call the reader makes, never a side effect
// of arriving: the server records the open before it returns the photo, and the photo is sent that
// once. This holds the phases so that a second tap, a close and a return cannot ask again, and so
// the photo is shown only while the page is in view and is forgotten when the view ends.
import { ApiFailure } from '#lib/api/client.ts';
import type { Opened } from './client.ts';
import { WORDS } from './words.ts';

export type Phase = 'loading' | 'ready' | 'opening' | 'viewing' | 'opened' | 'gone' | 'failed';

export type ViewerApi = {
	open: (id: string) => Promise<Opened>;
	url: (o: Opened) => string;
	revoke: (url: string) => void;
	sentence: (e: unknown) => string;
};

export class Viewer {
	phase = $state<Phase>('loading');
	failure = $state('');
	caption = $state('');
	url = $state('');
	// The page is out of view: the photo is hidden until it is back. A courtesy, not a security
	// feature: a screenshot, a second camera or a screen recording is not stopped by it.
	away = $state(false);
	calls = 0;

	constructor(
		private readonly id: string,
		private readonly api: ViewerApi
	) {}

	// The tray listed it, so it can be opened; or it did not and it is gone.
	listed(found: boolean): void {
		this.phase = found ? 'ready' : 'gone';
		if (!found) this.failure = WORDS.gone;
	}

	// The tray no longer lists it, but this reader opened it: it shows Opened, and the photo is
	// not there to ask for again.
	alreadyOpened(): void {
		this.phase = 'opened';
	}

	loadFailed(sentence: string): void {
		this.failure = sentence;
		this.phase = 'failed';
	}

	// Only a viewer that is ready asks the server, and only once: a second tap while the call runs,
	// or after it, asks nothing.
	async open(): Promise<void> {
		if (this.phase !== 'ready') return;
		this.phase = 'opening';
		this.failure = '';
		this.calls++;
		let got: Opened;
		try {
			got = await this.api.open(this.id);
		} catch (e) {
			// Only an answer says the server settled it: no such Instant, or a photo that could not be
			// sent after the open was recorded, which counts as opened. A refusal to answer in time
			// (429) or a connection that dropped may have come after the server recorded the open, or
			// before it saw the call, and cannot be told apart from here, so the reader may try again
			// and is told it may already have counted.
			const settled = e instanceof ApiFailure && (e.status === 404 || e.status === 503);
			if (settled) {
				this.failure = this.api.sentence(e);
				this.phase = 'gone';
			} else {
				this.failure = `${this.api.sentence(e)} ${WORDS.mayHaveCounted}`;
				this.phase = 'ready';
			}
			return;
		}
		this.caption = got.caption;
		this.url = this.api.url(got);
		this.phase = 'viewing';
	}

	close(): void {
		this.forget();
		if (this.phase === 'viewing') this.phase = 'opened';
	}

	forget(): void {
		if (this.url) this.api.revoke(this.url);
		this.url = '';
		this.caption = '';
	}

	// The page is leaving, into the back and forward cache or for good: the photo goes with it, and
	// a viewer that was showing it is closed, so coming back never shows it again.
	pageHidden(): void {
		this.forget();
		if (this.phase === 'viewing') this.phase = 'opened';
	}

	// The page is back. From the cache it is the page as it was left, so a photo that was showing
	// is not: it says Opened.
	pageShown(persisted: boolean): void {
		if (persisted && this.phase === 'viewing') this.pageHidden();
	}

	visible(inView: boolean): void {
		this.away = !inView;
	}
}
