// A read of the backup state that finished after a newer one started is ignored.
import { describe, expect, it } from 'vitest';
import { latestOnly } from './latest.ts';

describe('latestOnly', () => {
	it('drops the answer of an older call that finished last', async () => {
		const latest = latestOnly();
		let finishOld!: (v: string) => void;
		const old = latest(() => new Promise<string>((r) => (finishOld = r)));
		const fresh = latest(async () => 'new');
		expect(await fresh).toEqual({ value: 'new' });
		finishOld('old');
		expect(await old).toBeNull();
	});

	it('keeps the answer of the newest call', async () => {
		const latest = latestOnly();
		expect(await latest(async () => 1)).toEqual({ value: 1 });
		expect(await latest(async () => 2)).toEqual({ value: 2 });
	});
});
