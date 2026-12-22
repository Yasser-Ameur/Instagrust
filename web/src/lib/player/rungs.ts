// The rungs of the video ladder (DESIGN 4.9.4) and where the player starts: at the 480 rung in
// reels and at the 360 rung in the home feed, capped at 480 on screens narrower than 600 CSS
// pixels.

export type Rung = 720 | 480 | 360;
export type Surface = 'reels' | 'feed';
export type Level = { width?: number; height?: number; bitrate: number };

// The boxes of the ladder, short side and long side, largest first.
const BOXES: [Rung, number, number][] = [
	[720, 720, 1280],
	[480, 480, 854],
	[360, 360, 640]
];
// Video maxrate plus audio of each rung, in bit/s: 1,760k + 96k, 880k + 64k, 495k + 48k.
const BITRATES: [Rung, number][] = [
	[720, 1_856_000],
	[480, 944_000]
];
export const NARROW_PX = 600;

// A level's rung: the smallest box that holds it, the src rung of a small source counting as 360.
// A level the playlist gave no resolution is placed by its bitrate.
export function rungOf(
	width: number | undefined,
	height: number | undefined,
	bitrate: number
): Rung {
	if (width && height) {
		const short = Math.min(width, height);
		const long = Math.max(width, height);
		let rung: Rung = 720;
		for (const [r, s, l] of BOXES) if (short <= s && long <= l) rung = r;
		return rung;
	}
	for (const [r, b] of BITRATES) if (bitrate >= (b * 3) / 4) return r;
	return 360;
}

// The level to start at and the highest level allowed (-1: none), as indices into `levels`. The
// wanted rung, or failing it the highest rung under it, or failing that the lowest level.
export function levelPlan(
	levels: Level[],
	surface: Surface,
	viewportWidth: number
): { start: number; cap: number } {
	if (levels.length === 0) return { start: -1, cap: -1 };
	const narrow = viewportWidth < NARROW_PX;
	const rungs = levels.map((l) => rungOf(l.width, l.height, l.bitrate));
	// The best level at or under a rung: the highest rung, then the highest bitrate.
	const atOrUnder = (limit: Rung): number => {
		let best = -1;
		rungs.forEach((r, i) => {
			if (r > limit) return;
			if (
				best === -1 ||
				r > rungs[best] ||
				(r === rungs[best] && levels[i].bitrate > levels[best].bitrate)
			)
				best = i;
		});
		if (best !== -1) return best;
		// Every level is above the limit: the lowest.
		let lowest = 0;
		rungs.forEach((r, i) => {
			if (r < rungs[lowest] || (r === rungs[lowest] && levels[i].bitrate < levels[lowest].bitrate))
				lowest = i;
		});
		return lowest;
	};
	const wanted: Rung = surface === 'reels' ? 480 : 360;
	return { start: atOrUnder(wanted), cap: narrow ? atOrUnder(480) : -1 };
}
