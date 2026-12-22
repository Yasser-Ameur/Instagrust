// A page restored from the back forward cache comes back with its state as it was left; the
// reset starts again at the history loss warning then (DECISIONS Revision 46). Returns the
// function that stops listening.
export function onRestore(target: EventTarget, restart: () => void): () => void {
	const restored = (event: Event) => {
		if ((event as PageTransitionEvent).persisted) restart();
	};
	target.addEventListener('pageshow', restored);
	return () => target.removeEventListener('pageshow', restored);
}
