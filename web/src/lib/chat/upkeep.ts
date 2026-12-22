// What a signed in device does at app start and then daily while the app is open (DESIGN 4.10.2,
// 4.10.5): rotate the identity when the directory shows it due, renew its certificate, and keep
// its key packages stocked. The chat screens start it once and pass the count the
// server reports on the socket's connection to `reportStock`, so the refill does not spend the
// `device` rate rule on a count read.

import type { DueIO, DeviceIO } from './device.ts';
import { readDevice, renewCertificates, rotateWhenDue, startCertificateUpkeep } from './device.ts';
import { upkeepKeyPackages } from './keypackages.ts';
import { ChatStoreError, openStore, type ChatStore, type PrfProvider } from './store.ts';

export type UpkeepIO = DueIO & {
	prf?: PrfProvider | null;
	// Told after each rotation check whether the server serves an own key this browser does not
	// trust (true), so the settings page can say so. The upkeep asks the user for nothing itself.
	onKeyWarning?: (foreign: boolean) => void;
};

export type Upkeep = {
	// Ends the upkeep; answers once the round under way has ended and written nothing more.
	stop(): Promise<void>;
	// The one-time key package count the server reported to this device.
	reportStock(count: number): Promise<void>;
};

export function startChatUpkeep(io: UpkeepIO): Upkeep {
	const base: DeviceIO = { userId: io.userId, module: io.module, name: io.name, now: io.now };
	let stopped = false;
	const open = new Set<ChatStore>();
	const reports = new Set<Promise<void>>();
	// Every store this upkeep opens is closed by stop(), so a round that is still going cannot
	// write after the user signed out or another user signed in.
	async function opened(): Promise<ChatStore> {
		const store = await openStore(io.userId, { prf: io.prf });
		if (stopped) {
			store.close();
			throw new ChatStoreError('closed');
		}
		open.add(store);
		return store;
	}
	async function round(): Promise<void> {
		const store = await opened();
		const rec = await readDevice(store);
		if (!rec?.deviceId || stopped) return;
		const due = await rotateWhenDue(store, io);
		if (stopped) return;
		io.onKeyWarning?.(due === 'foreign_key');
		// Nothing is certified or uploaded under a key the server made up.
		if (due === 'foreign_key') return;
		await renewCertificates(store, base);
		if (stopped) return;
		await upkeepKeyPackages(store, { ...base, deviceId: rec.deviceId });
	}
	const stopRounds = startCertificateUpkeep(round);
	return {
		async stop() {
			stopped = true;
			for (const store of open) store.close();
			await stopRounds();
			await Promise.allSettled([...reports]);
		},
		reportStock(count) {
			const work = (async () => {
				const store = await opened();
				const rec = await readDevice(store);
				if (!rec?.deviceId) return;
				await upkeepKeyPackages(store, { ...base, deviceId: rec.deviceId }, { reported: count });
			})();
			reports.add(work);
			const forget = () => reports.delete(work);
			work.then(forget, forget);
			return work;
		}
	};
}
