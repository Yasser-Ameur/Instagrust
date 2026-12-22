// Keeps one chat upkeep for the signed in user of the app layout. `sync` is told the user id the
// layout sees (null when signed out) and brings the upkeep to match: the same user changes
// nothing, a sign out or another user stops the old upkeep and waits for its stop before
// anything else starts. Calls are served one after the other, so a sign out never overtakes a
// start that is still loading.
import type { Upkeep } from './upkeep.ts';

export class UpkeepHost {
	private running: { userId: string; upkeep: Upkeep } | null = null;
	private queue: Promise<void> = Promise.resolve();

	constructor(private readonly start: (userId: string) => Promise<Upkeep>) {}

	sync(userId: string | null): Promise<void> {
		const turn = this.queue.then(() => this.apply(userId));
		this.queue = turn.catch(() => {});
		return turn;
	}

	private async apply(userId: string | null): Promise<void> {
		if (this.running?.userId === userId) return;
		const old = this.running;
		this.running = null;
		await old?.upkeep.stop();
		if (userId !== null) this.running = { userId, upkeep: await this.start(userId) };
	}
}
