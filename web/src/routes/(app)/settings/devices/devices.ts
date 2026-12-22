// The device list's behaviour, apart from its markup: loading, the rows, and a removal under the
// guard of the lists of the other settings screens. Rows keep their order and their size when a
// call settles: a removed device stays in its place, marked removed, until the page is opened
// again. While a call runs and for half a second after it, and after a 429 for the wait the
// server gave, a tap on a row does nothing.

import { api } from '#lib/api/client.ts';
import type { OwnDevice } from '#lib/api/types.ts';
import { DeviceError, deviceFailure, revokeDevice } from '#lib/chat/device.ts';
import { ActionGuard } from '#lib/safety/guard.ts';
import { DEVICES_TEXT, addedWords, confirmedWords } from './words.ts';

export type DeviceRow = {
	id: string;
	name: string;
	own: boolean;
	state: 'pending' | 'active' | 'removed';
	stateWords: string;
	added: string;
	confirmed: string;
};

export type ListStatus = 'loading' | 'ready' | 'error';

export type ListView = {
	status: ListStatus;
	rows: DeviceRow[];
	// The one sentence of the status line, empty when there is none.
	said: string;
	failed: boolean;
	locked: boolean;
	// A device was removed in this visit, so the identity needs to change.
	removedAny: boolean;
};

export function rowOf(
	d: OwnDevice,
	ownId: string | null,
	removed: boolean,
	now: number
): DeviceRow {
	const state = removed ? 'removed' : d.state === 'revoked' ? 'removed' : d.state;
	return {
		id: d.id,
		name: d.name,
		own: d.id === ownId,
		state,
		stateWords:
			state === 'removed'
				? DEVICES_TEXT.removed
				: state === 'pending'
					? DEVICES_TEXT.pending
					: DEVICES_TEXT.active,
		added: addedWords(d.created_at, now),
		// Every row has the same three lines in every state, so a removal changes no height.
		confirmed: state === 'removed' ? DEVICES_TEXT.signedOut : confirmedWords(d.expires_at_ms, now)
	};
}

// This browser's device first, then the newest. A device already revoked is not listed.
export function order(devices: OwnDevice[], ownId: string | null): OwnDevice[] {
	return devices
		.filter((d) => d.state !== 'revoked')
		.sort(
			(a, b) =>
				Number(b.id === ownId) - Number(a.id === ownId) ||
				Date.parse(b.created_at) - Date.parse(a.created_at)
		);
}

// A tap on a row's Remove button reaches the page's `ask`, which calls only this: the row to put in
// the confirmation, or null while the list is not holding still. It sends nothing; only a
// confirmed dialog removes.
export function askToRemove(list: { locked(): boolean }, row: DeviceRow): DeviceRow | null {
	return list.locked() ? null : row;
}

export class DeviceList {
	private status: ListStatus = 'loading';
	private devices: OwnDevice[] = [];
	private ids: string[] = [];
	private removed = new Set<string>();
	private said = '';
	private holdMs = 0;
	private removedAny = false;

	constructor(
		private readonly changed: () => void,
		private ownId: () => string | null,
		private readonly guard = new ActionGuard(),
		private readonly now: () => number = Date.now
	) {}

	view(): ListView {
		const own = this.ownId();
		const byId = new Map(this.devices.map((d) => [d.id, d]));
		return {
			status: this.status,
			rows: this.ids.flatMap((id) => {
				const d = byId.get(id);
				return d ? [rowOf(d, own, this.removed.has(id), this.now())] : [];
			}),
			said: this.said,
			failed: this.status === 'error',
			locked: this.guard.locked(),
			removedAny: this.removedAny
		};
	}

	locked(): boolean {
		return this.guard.locked();
	}

	// Milliseconds until taps work again, for the page to arm its unlock.
	remaining(): number {
		return this.guard.remaining();
	}

	async load(): Promise<void> {
		this.status = 'loading';
		this.said = '';
		this.changed();
		try {
			const list = await api<OwnDevice[]>('GET', '/me/devices');
			this.devices = list;
			this.ids = order(list, this.ownId()).map((d) => d.id);
			this.status = 'ready';
		} catch {
			this.status = 'error';
			this.said = DEVICES_TEXT.failed;
		}
		this.changed();
	}

	// Removes one device. 'ignored' when a tap came while the list holds still.
	async remove(
		id: string,
		options: { password: string | null }
	): Promise<'done' | 'failed' | 'ignored'> {
		if (!this.guard.begin()) return 'ignored';
		this.said = '';
		this.changed();
		let result: 'done' | 'failed' = 'done';
		let hold = 0;
		try {
			await revokeDevice(id, { own: id === this.ownId(), password: options.password });
			this.removed.add(id);
			this.removedAny = true;
			this.said = DEVICES_TEXT.removedDone;
		} catch (e) {
			const failure = e instanceof DeviceError ? e : deviceFailure(e);
			this.said = failure.message;
			if (failure.kind === 'rate') hold = 30_000;
			result = 'failed';
		}
		this.guard.end(hold);
		this.holdMs = hold;
		this.changed();
		return result;
	}

	holdFor(): number {
		return this.holdMs;
	}
}
