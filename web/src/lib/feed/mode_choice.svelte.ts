// The user's choice of mode on one surface, kept in memory per account across navigations, so a
// save still running or failed is not forgotten on the way back: what the save is doing, whether
// the server refused ranked, and the notice the switch shows about either.

import type { Me } from '#lib/api/types.ts';
import { feedMessage } from './messages.ts';
import { ModeSave, savedMode, type Mode, type SaveState, type Surface } from './modes.ts';

export type Notice = { text: string; detail?: string; retry?: boolean };
type Patch = ConstructorParameters<typeof ModeSave>[2];

export class ModeChoice {
	refused = $state(false);
	closed = $state(false);
	// Whether the line about a fallback was said in this session.
	told = false;
	saveState: SaveState = $state('idle');
	readonly save: ModeSave;

	constructor(
		readonly surface: Surface,
		readonly owner: string,
		saved: Mode,
		patch?: Patch,
		onSaved?: (me: Me) => void
	) {
		this.save = new ModeSave(
			surface,
			saved,
			patch,
			onSaved,
			() => (this.saveState = this.save.state)
		);
	}

	// A refused ranked page says what the surface shows instead; a failed save says the choice was
	// not saved, why, and offers Try again. Close hides either.
	get notice(): Notice | null {
		if (this.refused)
			return {
				text: 'Ranked is not available right now.',
				detail: this.surface === 'home' ? 'Your feed shows Newest first.' : 'Reels shows Popular.'
			};
		if (this.saveState === 'failed' && !this.closed)
			return {
				text: 'Your choice was not saved.',
				detail: feedMessage('feed', this.save.failure),
				retry: true
			};
		return null;
	}

	// The user picked `mode` while the surface shows `shown`. The pick is saved whenever the server
	// holds another mode, the shown one included (after the server fell back to it). Returns
	// whether the list must start again in the picked mode.
	pick(mode: Mode, shown: Mode): boolean {
		this.refused = false;
		this.closed = false;
		this.save.choose(mode);
		return mode !== shown;
	}

	// The server answered a ranked request with the plain feed: a quiet line the first time, then
	// nothing.
	fallback(): void {
		if (this.told) return;
		this.told = true;
		this.refused = true;
	}

	dismiss(): void {
		this.refused = false;
		this.closed = true;
	}
}

// eslint-disable-next-line svelte/prefer-svelte-reactivity -- never rendered
const kept = new Map<Surface, ModeChoice>();

// The choice of the signed in account on `surface`; another account starts afresh.
export function modeChoice(
	surface: Surface,
	me: Me | null,
	patch?: Patch,
	onSaved?: (me: Me) => void
): ModeChoice {
	const owner = me?.user.id ?? '';
	let choice = kept.get(surface);
	if (choice?.owner !== owner) {
		choice = new ModeChoice(surface, owner, savedMode(surface, me), patch, onSaved);
		kept.set(surface, choice);
	}
	return choice;
}
