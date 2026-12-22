// The recovery key a user types is held in the page only while it is being used: it is cleared
// from the field and from the page's state after a failed unlock as well as a successful one.
import { describe, expect, it } from 'vitest';
import { GENERIC } from '#lib/auth/errors.ts';
import { DeviceError } from '#lib/chat/device.ts';
import { UnlockForm } from './unlock.svelte.ts';

describe('the unlock form', () => {
	it('clears the recovery key after a successful unlock', async () => {
		const form = new UnlockForm();
		form.key = 'ABCD';
		await expect(form.submit(async () => {})).resolves.toBe(true);
		expect(form.key).toBe('');
		expect(form.failure).toBe('');
	});

	it('clears the recovery key after a failed unlock, and says why', async () => {
		const form = new UnlockForm();
		form.key = 'ABCD';
		await expect(
			form.submit(async () => {
				throw new DeviceError('wrong_key');
			})
		).resolves.toBe(false);
		expect(form.key).toBe('');
		expect(form.failure).toContain('does not open your chat key');
	});

	it('gives the generic sentence for a failure that is not a device error', async () => {
		const form = new UnlockForm();
		form.key = 'ABCD';
		await form.submit(async () => {
			throw new Error('boom');
		});
		expect(form.key).toBe('');
		expect(form.failure).toBe(GENERIC);
	});

	it('passes the key to the unlock and ignores a second submit while one runs', async () => {
		const form = new UnlockForm();
		form.key = 'ABCD';
		const seen: string[] = [];
		let release!: () => void;
		const held = new Promise<void>((r) => (release = r));
		const first = form.submit(async (key) => {
			seen.push(key);
			await held;
		});
		expect(form.working).toBe(true);
		await expect(form.submit(async (key) => void seen.push(key))).resolves.toBe(false);
		release();
		await first;
		expect(seen).toEqual(['ABCD']);
		expect(form.working).toBe(false);
	});
});
