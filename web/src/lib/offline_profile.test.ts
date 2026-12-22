// The Profile entry of an unconfirmed session: a tap asks GET /me again, opens the profile once it
// names the account, and otherwise says the retry message again.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { Me } from '#lib/api/types.ts';
import { OFFLINE_RETRY } from '#lib/feed/messages.ts';
import { ANNOUNCE_GAP_MS, announcer, openOwnProfile } from './offline_profile.ts';

const unreachable = new ApiFailure('network', 0, 'x');
const ada = async () => ({ user: { username: 'ada' } }) as Me;

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

// A live region on fake timers: `text` is what it holds now, `shown` every value it held.
function liveRegion() {
	const region = { text: '', shown: [] as string[] };
	const live = announcer((text) => {
		region.text = text;
		region.shown.push(text);
	});
	const fire = () => vi.advanceTimersByTime(ANNOUNCE_GAP_MS);
	return { region, live, fire };
}

describe('a tap on Profile while the session is unconfirmed', () => {
	it('says the retry message again when the server still cannot be reached', async () => {
		vi.stubGlobal('navigator', { onLine: false });
		const { region, live, fire } = liveRegion();
		const went: string[] = [];
		await openOwnProfile({
			refresh: () => Promise.reject(unreachable),
			go: async (href) => void went.push(href),
			live
		});
		fire();
		expect(region.text).toBe(OFFLINE_RETRY);
		expect(went).toEqual([]);
	});

	it('opens the own profile once GET /me names the account', async () => {
		const { region, live, fire } = liveRegion();
		const went: string[] = [];
		await openOwnProfile({ refresh: ada, go: async (href) => void went.push(href), live });
		fire();
		expect(went).toEqual(['/u/ada']);
		expect(region.text).toBe('');
	});

	it('says nothing on the opened profile after a failed tap just before', async () => {
		vi.stubGlobal('navigator', { onLine: false });
		const { region, live, fire } = liveRegion();
		const go = async () => {};
		await openOwnProfile({ refresh: () => Promise.reject(unreachable), go, live });
		// The second tap answers before the first one's words are due.
		await openOwnProfile({ refresh: ada, go, live });
		fire();
		expect(region.text).toBe('');
		expect(region.shown).not.toContain(OFFLINE_RETRY);
	});
});

describe('the live region of the shell', () => {
	it('empties itself before the same words, so they are announced again', () => {
		const { region, live, fire } = liveRegion();
		for (let i = 0; i < 2; i++) {
			live.say(OFFLINE_RETRY);
			fire();
		}
		expect(region.shown).toEqual(['', OFFLINE_RETRY, '', OFFLINE_RETRY]);
	});

	it('announces once for two taps before the words are due', () => {
		const { region, live, fire } = liveRegion();
		live.say(OFFLINE_RETRY);
		live.say(OFFLINE_RETRY);
		fire();
		expect(region.shown.filter((t) => t === OFFLINE_RETRY)).toHaveLength(1);
	});

	it('empties itself and drops words still due when cleared', () => {
		const { region, live, fire } = liveRegion();
		live.say(OFFLINE_RETRY);
		live.clear();
		fire();
		expect(region.text).toBe('');
	});

	it('waits a moment between emptying and the words, so they are heard again', () => {
		const { region, live } = liveRegion();
		live.say(OFFLINE_RETRY);
		vi.advanceTimersByTime(ANNOUNCE_GAP_MS - 1);
		expect(region.text).toBe('');
		vi.advanceTimersByTime(1);
		expect(region.text).toBe(OFFLINE_RETRY);
		expect(ANNOUNCE_GAP_MS).toBe(100);
	});
});
