// When a card of a feed page was seen, for the view reports (DESIGN 4.8.2): a client reports an
// item once, when the viewer leaves it, with the dwell and watch time of that stay.
//
// A stay runs while at least half the card shows, or the card fills at least half the screen (a
// card taller than the screen never shows half of itself), and the page is visible. It ends when
// the card falls below that, goes away, or the page is hidden; the first stay that ends is
// reported and later ones are not. Hiding the page also sends the reports at once.
//
// Watch time adds up the steps of the play head of a video inside the card during the stay, from
// its timeupdate events (caught on the way down, as media events do not bubble); a step back (a
// loop) or one longer than 1.5 s (a seek) adds nothing, so a loop watched twice counts twice. A
// video is complete once its play head came within 0.5 s of its end, or it ended. One observer
// serves every card.

import { flushViews, reportView } from './views.ts';

export type SeenCard = {
	postId: string;
	requestId: string | undefined;
	position: number | undefined;
	video: boolean;
	durationMs: number | null;
};

type Watched = {
	card: SeenCard;
	onVisible: (visible: boolean) => void;
	visible: boolean;
	since: number | null;
	done: boolean;
	watched: number;
	head: number | null;
	duration: number;
	completed: boolean;
};

const MAX_STEP_S = 1.5;
const END_S = 0.5;

const watched = new Map<Element, Watched>();
let observer: IntersectionObserver | null = null;

function seenNow(e: IntersectionObserverEntry): boolean {
	if (!e.isIntersecting) return false;
	const screen = e.rootBounds?.height ?? 0;
	return e.intersectionRatio >= 0.5 || (screen > 0 && e.intersectionRect.height >= screen / 2);
}

function onEntries(entries: IntersectionObserverEntry[]): void {
	for (const e of entries) {
		const w = watched.get(e.target);
		if (!w) continue;
		const visible = e.isIntersecting && e.intersectionRatio > 0;
		if (visible !== w.visible) {
			w.visible = visible;
			w.onVisible(visible);
		}
		if (seenNow(e)) {
			if (w.since === null && !w.done && document.visibilityState !== 'hidden')
				w.since = Date.now();
		} else end(w);
	}
}

// Ends the stay, if one runs, and reports it.
function end(w: Watched): void {
	if (w.since === null) return;
	const dwell = Date.now() - w.since;
	w.since = null;
	w.done = true;
	const { card } = w;
	if (card.requestId === undefined || card.position === undefined) return;
	reportView({
		request_id: card.requestId,
		post_id: card.postId,
		position: card.position,
		dwell_ms: dwell,
		watch_ms: card.video ? w.watched * 1000 : null,
		video_duration_ms: card.video
			? (card.durationMs ?? (w.duration > 0 ? w.duration * 1000 : null))
			: null,
		completed: card.video && w.completed
	});
}

function onHidden(): void {
	if (document.visibilityState !== 'hidden') return;
	for (const w of watched.values()) end(w);
	flushViews(true);
}

// Watches `el`, the card, until the function it returns is called. onVisible is told whenever
// the card starts or stops showing at all.
export function watchSeen(
	el: HTMLElement,
	card: SeenCard,
	onVisible: (visible: boolean) => void = () => {}
): () => void {
	if (!observer) {
		observer = new IntersectionObserver(onEntries, { threshold: [0, 0.25, 0.5, 0.75, 1] });
		document.addEventListener('visibilitychange', onHidden);
	}
	const w: Watched = {
		card,
		onVisible,
		visible: false,
		since: null,
		done: false,
		watched: 0,
		head: null,
		duration: 0,
		completed: false
	};
	const onTime = (e: Event) => {
		const video = e.target as HTMLMediaElement;
		const t = video.currentTime;
		if (Number.isFinite(video.duration)) w.duration = video.duration;
		if (w.since !== null) {
			const step = w.head === null ? 0 : t - w.head;
			if (step > 0 && step <= MAX_STEP_S) w.watched += step;
			if (w.duration > 0 && t >= w.duration - END_S) w.completed = true;
		}
		w.head = t;
	};
	const onEnded = () => {
		if (w.since !== null) w.completed = true;
	};
	if (card.video) {
		el.addEventListener('timeupdate', onTime, true);
		el.addEventListener('ended', onEnded, true);
	}
	watched.set(el, w);
	observer.observe(el);
	return () => {
		end(w);
		observer?.unobserve(el);
		watched.delete(el);
		el.removeEventListener('timeupdate', onTime, true);
		el.removeEventListener('ended', onEnded, true);
	};
}
