// The form that unlocks this browser's chat key with the recovery key. The key lives in the field
// and in `key` only until the attempt ends, whether it worked or not: a typed recovery key is
// never left sitting in the page after a failure.

import { GENERIC } from '#lib/auth/errors.ts';
import { DeviceError } from '#lib/chat/device.ts';

export class UnlockForm {
	key = $state('');
	working = $state(false);
	failure = $state('');

	// Runs `unlock` with the typed key. False when it failed or one is already running.
	async submit(unlock: (key: string) => Promise<void>): Promise<boolean> {
		if (this.working) return false;
		this.working = true;
		this.failure = '';
		const typed = this.key;
		try {
			await unlock(typed);
			return true;
		} catch (e) {
			this.failure = e instanceof DeviceError ? e.message : GENERIC;
			return false;
		} finally {
			this.key = '';
			this.working = false;
		}
	}
}
