// Going to the top of the feed on the reader's request (Home tapped again, Refresh, "New posts").
// A change of the list keeps the post on screen in place by scrolling once the change has
// rendered, some ticks after the store's answer; run after the jump, it sent the new posts above
// the screen. While a jump is held the page keeps no place for a change (`held`), and the jump
// itself waits for the change to render (`settle`) before it scrolls.
export function topJump(toTop: () => void) {
	let holds = 0;
	return {
		get held(): boolean {
			return holds > 0;
		},
		async run<T>(
			work: () => Promise<T>,
			settle: () => Promise<void>,
			goes: (result: T) => boolean
		): Promise<T> {
			holds++;
			try {
				const result = await work();
				await settle();
				if (goes(result)) toTop();
				return result;
			} finally {
				holds--;
			}
		}
	};
}
