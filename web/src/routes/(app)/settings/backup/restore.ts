// Restoring on this browser (DECISIONS Revision 65, B5). A browser that holds nothing yet unlocks
// the chat key from the escrow with the recovery key, registers and certifies itself and stocks
// its key packages, as the device page does, and then restores. A browser that already has its
// chat open restores through it.

import type { Chat } from '#lib/chat/conversations.ts';
import { Chat as ChatClass } from '#lib/chat/conversations.ts';
import { ensureDevice, unlockFromEscrow } from '#lib/chat/device.ts';
import { restoreBackup, type Restored } from '#lib/chat/backup.ts';
import { upkeepKeyPackages } from '#lib/chat/keypackages.ts';
import { openStore } from '#lib/chat/store.ts';
import { identitySeed } from '#lib/identity/store.ts';

export async function restoreHere(
	userId: string,
	recoveryKey: string,
	overwrite: boolean,
	open: Chat | null
): Promise<Restored> {
	if (open) return restoreBackup(open, { recoveryKey, overwrite });
	const store = await openStore(userId);
	try {
		const seed = await identitySeed(userId).catch(() => null);
		const held = seed !== null;
		seed?.fill(0);
		if (!held) await unlockFromEscrow(recoveryKey, { userId, store });
		const { device } = await ensureDevice(store, { userId });
		await upkeepKeyPackages(store, { userId, deviceId: device.deviceId });
		const chat = await ChatClass.open({ userId, store });
		try {
			return await restoreBackup(chat, { recoveryKey, overwrite });
		} finally {
			await chat.close();
		}
	} finally {
		store.close();
	}
}
