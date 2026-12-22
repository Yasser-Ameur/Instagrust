// When a render removes the element that has focus, the browser drops focus to the body and a
// keyboard or screen reader user loses their place. A page asks `focusInside(region)` before such
// a render and calls `landFocus(had, ...targets)` after it: focus moves to the first target still
// in the document, only when it was inside the region and has been lost. Targets that are not
// controls carry tabindex="-1".

export function focusInside(region: Element | null | undefined): boolean {
	const active = typeof document === 'undefined' ? null : document.activeElement;
	return !!region && !!active && region.contains(active);
}

// Focus is lost on the body, on an element no longer in the document, or on the shell's holding
// place (the main content, marked data-focus-fallback) where the shell puts it meanwhile.
export function lost(): boolean {
	const active = document.activeElement;
	return (
		active === null ||
		active === document.body ||
		!active.isConnected ||
		active.hasAttribute('data-focus-fallback')
	);
}

export function landFocus(had: boolean, ...targets: (HTMLElement | null | undefined)[]): void {
	if (!had || !lost()) return;
	const target = targets.find((t) => t?.isConnected);
	target?.focus({ preventScroll: true });
}
