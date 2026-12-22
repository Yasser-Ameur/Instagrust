// Which of several reads of one picture may still use its answer: a read that was overtaken by a
// newer one, or by the page going away, must make no picture, so none is left without an owner.
export class Latest {
	private n = 0;

	// A new read: every earlier one is out of date.
	start(): number {
		return ++this.n;
	}

	// The page drops its picture or goes away: every read under way is out of date.
	cancel(): void {
		this.n++;
	}

	is(token: number): boolean {
		return token === this.n;
	}
}
