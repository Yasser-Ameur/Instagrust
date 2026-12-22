// Whether the device has a network connection, as the browser reports it. The browser can say
// online while the server is out of reach, so a failed request still says so on its own; this
// state only lets a screen that needs the server say at once that the device is offline.

export const OFFLINE_SIGN_IN = 'You are offline. Signing in needs a connection.';

export const network: { online: boolean } = $state({ online: true });

type OnlineSource = {
	navigator: { onLine: boolean };
	addEventListener(type: 'online' | 'offline', listener: () => void): void;
	removeEventListener(type: 'online' | 'offline', listener: () => void): void;
};

// Reads the state now and follows the browser's online and offline events. Returns a function
// that stops following.
export function watchOnline(win: OnlineSource): () => void {
	const update = () => {
		network.online = win.navigator.onLine;
	};
	update();
	win.addEventListener('online', update);
	win.addEventListener('offline', update);
	return () => {
		win.removeEventListener('online', update);
		win.removeEventListener('offline', update);
	};
}

if (typeof window !== 'undefined') watchOnline(window);
