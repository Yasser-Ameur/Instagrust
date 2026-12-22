// The signed in layout keeps one upkeep per signed in user: started once, not again on a
// navigation, stopped and awaited on a sign out and before another user's starts, and never
// started for a signed out visitor.
import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { UpkeepHost } from './upkeep_host.ts';

function fake() {
	const log: string[] = [];
	let finishStop: () => void = () => {};
	let slow = false;
	const host = new UpkeepHost(async (userId) => {
		log.push(`start ${userId}`);
		return {
			async stop() {
				log.push(`stopping ${userId}`);
				if (slow) await new Promise<void>((r) => (finishStop = r));
				log.push(`stopped ${userId}`);
			},
			reportStock: async () => {}
		};
	});
	return {
		host,
		log,
		slowStops: () => (slow = true),
		finishStop: () => finishStop()
	};
}

describe('the upkeep of the signed in layout', () => {
	it('starts once for a signed in user, however often the layout asks again', async () => {
		const { host, log } = fake();
		await host.sync('1');
		await host.sync('1');
		await host.sync('1');
		expect(log).toEqual(['start 1']);
	});

	it('starts nothing for a signed out visitor', async () => {
		const { host, log } = fake();
		await host.sync(null);
		await host.sync(null);
		expect(log).toEqual([]);
	});

	it('stops and awaits the upkeep on a sign out', async () => {
		const { host, log, slowStops, finishStop } = fake();
		await host.sync('1');
		slowStops();
		let done = false;
		const out = host.sync(null).then(() => (done = true));
		await new Promise((r) => setTimeout(r, 20));
		expect(done).toBe(false);
		finishStop();
		await out;
		expect(log).toEqual(['start 1', 'stopping 1', 'stopped 1']);
	});

	it('stops the first user before the second one starts', async () => {
		const { host, log, slowStops, finishStop } = fake();
		await host.sync('1');
		slowStops();
		const next = host.sync('2');
		await new Promise((r) => setTimeout(r, 20));
		expect(log).toEqual(['start 1', 'stopping 1']);
		finishStop();
		await next;
		expect(log).toEqual(['start 1', 'stopping 1', 'stopped 1', 'start 2']);
	});

	it('ends an upkeep that was still loading when the user signed out', async () => {
		const log: string[] = [];
		let loaded: () => void = () => {};
		const host = new UpkeepHost(async (userId) => {
			await new Promise<void>((r) => (loaded = r));
			log.push(`start ${userId}`);
			return { stop: async () => void log.push('stop'), reportStock: async () => {} };
		});
		const first = host.sync('1');
		const out = host.sync(null);
		await new Promise((r) => setTimeout(r, 20));
		loaded();
		await Promise.all([first, out]);
		expect(log).toEqual(['start 1', 'stop']);
	});

	it('is what the signed in layout runs once the session is known, and stops on leaving', () => {
		const layout = readFileSync(
			new URL('../../routes/(app)/+layout.svelte', import.meta.url),
			'utf8'
		);
		expect(layout).toContain('new UpkeepHost(');
		expect(layout).toMatch(/\$effect\(\(\) => \{[^}]*checked[^}]*upkeep\.sync\(/s);
		expect(layout).toMatch(/return \(\) => \{[^}]*void upkeep\.sync\(null\)/);
	});
});
