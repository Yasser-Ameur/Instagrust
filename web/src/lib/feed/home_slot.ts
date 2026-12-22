// Where the home feed is kept between visits, apart from the feed's own code: the app's layout
// drops it on a sign out or another sign in, and only this small module loads with every screen.

type Slot = { owner: string; abort: () => void };

let slot: Slot | null = null;

export function homeSlot<T extends Slot>(): T | null {
	return slot as T | null;
}

export function setHomeSlot(next: Slot): void {
	slot = next;
}

export function forgetHomeFeed(): void {
	slot?.abort();
	slot = null;
}
