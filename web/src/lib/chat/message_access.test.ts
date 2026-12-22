import { afterEach, describe, expect, it, vi } from 'vitest';

vi.mock('#lib/api/client.ts', () => ({ api: vi.fn() }));

import { api } from '#lib/api/client.ts';
import { liveDevices, offerMessage } from './message_access.ts';

const device = (state: 'pending' | 'active' | 'revoked') => ({ id: 'd', state });

afterEach(() => vi.mocked(api).mockReset());

describe('the Message button on a profile', () => {
	it('shows when chat is served and the viewer has a device', () => {
		expect(offerMessage(true, 1)).toBe(true);
		expect(offerMessage(true, 3)).toBe(true);
	});

	it('hides when the server does not serve chat', () => {
		expect(offerMessage(false, 2)).toBe(false);
	});

	it('hides when the viewer has no device', () => {
		expect(offerMessage(true, 0)).toBe(false);
	});

	it('stays away until both answers are in', () => {
		expect(offerMessage(null, 2)).toBe(false);
		expect(offerMessage(true, null)).toBe(false);
	});

	it('counts the devices that are not revoked', async () => {
		vi.mocked(api).mockResolvedValue([device('active'), device('pending'), device('revoked')]);
		expect(await liveDevices()).toBe(2);
	});

	it('counts none when every device is revoked', async () => {
		vi.mocked(api).mockResolvedValue([device('revoked')]);
		expect(await liveDevices()).toBe(0);
	});

	it('says nothing when the list cannot be read', async () => {
		vi.mocked(api).mockRejectedValue(new Error('offline'));
		expect(await liveDevices()).toBeNull();
	});
});
