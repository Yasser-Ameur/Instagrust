// How old a post or a notification is (DESIGN 6.5): under a minute "now", under an hour "N min",
// under a day "N h", under a week "N d", and older the short date, with the year only when it is
// not the current one. The machine time goes in the datetime attribute and the full local date
// and time in the title. A time ahead of the clock (a clock running behind) reads as now.

const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

export type ShownTime = { text: string; datetime: string; title: string };

// Built once: building a formatter per card was a part of every page of posts arriving on a slow
// phone.
let short: Intl.DateTimeFormat | undefined;
let shortYear: Intl.DateTimeFormat | undefined;
let full: Intl.DateTimeFormat | undefined;

export function postTime(at: string, now: number): ShownTime | null {
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- read once here, never stored or rendered
	const d = new Date(at);
	const t = d.getTime();
	if (Number.isNaN(t)) return null;
	const age = now - t;
	let text: string;
	if (age < MIN) text = 'now';
	else if (age < HOUR) text = `${Math.floor(age / MIN)} min`;
	else if (age < DAY) text = `${Math.floor(age / HOUR)} h`;
	else if (age < 7 * DAY) text = `${Math.floor(age / DAY)} d`;
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- read once here, never stored or rendered
	else if (d.getFullYear() === new Date(now).getFullYear())
		text = (short ??= new Intl.DateTimeFormat(undefined, {
			month: 'short',
			day: 'numeric'
		})).format(d);
	else
		text = (shortYear ??= new Intl.DateTimeFormat(undefined, {
			month: 'short',
			day: 'numeric',
			year: 'numeric'
		})).format(d);
	const title = (full ??= new Intl.DateTimeFormat(undefined, {
		dateStyle: 'full',
		timeStyle: 'short'
	})).format(d);
	return { text, datetime: at, title };
}

// The clock the shown times read: it ticks every 30 s, so a time is never more than a minute
// behind, and only while the page is visible; it ticks at once when the page shows again.
export const TICK_MS = 30_000;

export type TickDeps = {
	visible: () => boolean;
	every: (fn: () => void, ms: number) => () => void;
	onVisibility: (fn: () => void) => () => void;
};

export function tickWhileVisible(deps: TickDeps, tick: () => void): () => void {
	const beat = () => {
		if (deps.visible()) tick();
	};
	const stopEvery = deps.every(beat, TICK_MS);
	const stopListening = deps.onVisibility(beat);
	return () => {
		stopEvery();
		stopListening();
	};
}

const clock = $state({ now: Date.now() });

// The time now, for a derived or the markup: read again on every tick, and always the time of the
// read itself, so a reader that starts between ticks is not behind.
export function currentTime(): number {
	void clock.now;
	return Date.now();
}

if (typeof window !== 'undefined')
	tickWhileVisible(
		{
			visible: () => document.visibilityState === 'visible',
			every: (fn, ms) => {
				const id = setInterval(fn, ms);
				return () => clearInterval(id);
			},
			onVisibility: (fn) => {
				document.addEventListener('visibilitychange', fn);
				return () => document.removeEventListener('visibilitychange', fn);
			}
		},
		() => (clock.now = Date.now())
	);
