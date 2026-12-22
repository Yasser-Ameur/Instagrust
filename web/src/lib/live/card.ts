// What a card watches once it has painted: the view report of its stay (events/seen.ts) and,
// while any of it shows, its live counts (watch.ts). One module, so the action row loads both in
// one file after the first paint rather than with the page.

import { watchSeen, type SeenCard } from '#lib/events/seen.ts';
import type { Counts } from './counters.ts';
import { followCounts } from './watch.ts';

// Watches `el` until the function it returns is called.
export function watchCard(
	el: HTMLElement,
	card: SeenCard,
	onCounts: (c: Counts) => void
): () => void {
	let unfollow: (() => void) | null = null;
	const stop = watchSeen(el, card, (visible) => {
		unfollow?.();
		unfollow = visible ? followCounts(card.postId, onCounts) : null;
	});
	return () => {
		stop();
		unfollow?.();
	};
}
