// Tapping the Home entry while the home feed is already showing scrolls it to the top and looks
// for new posts, as phone apps do. The shell calls homeTap(); the home page, while mounted, is the
// one listener. homeTap returns false when no page listens, so the link navigates as usual.

let listener: (() => void) | null = null;

export function onHomeTap(fn: () => void): () => void {
	listener = fn;
	return () => {
		if (listener === fn) listener = null;
	};
}

export function homeTap(): boolean {
	if (!listener) return false;
	listener();
	return true;
}
