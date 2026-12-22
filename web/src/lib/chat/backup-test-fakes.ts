// Helpers for the backup tests: a second tab of one browser, a request held until
// the test lets it go, and a question the real module answers (which kit opens the server's copy).
import { Chat } from './conversations.ts';
import { ALICE } from './chat-world.ts';
import { fromBase64 } from './mls.ts';
import type { RotatingWorld } from './backup-rotation-fakes.ts';

const tabs: Chat[] = [];

// Another tab of the same browser: a second `Chat` over the same store, as a second page would have.
export async function secondTab(w: RotatingWorld): Promise<Chat> {
	const chat = await Chat.open({
		userId: ALICE,
		store: w.store,
		module: w.module,
		sleep: async () => {}
	});
	tabs.push(chat);
	return chat;
}

export async function closeTabs(): Promise<void> {
	await Promise.all(tabs.splice(0).map((c) => c.close()));
}

// Holds the first request the test names until `release` is called; `hit` settles when it is held.
export function holdRequest(
	w: RotatingWorld,
	match: (method: string, path: string) => boolean
): { hit: Promise<void>; release: () => void } {
	let release!: () => void;
	const open = new Promise<void>((r) => (release = r));
	let reached!: () => void;
	const hit = new Promise<void>((r) => (reached = r));
	let taken = false;
	w.link.before = async (method, path) => {
		if (taken || !match(method, path)) return;
		taken = true;
		reached();
		await open;
	};
	return { hit, release };
}

export const isBackupPut = (method: string, path: string): boolean =>
	method === 'PUT' && path === '/me/backup';

// Whether the copy the server holds now opens with the backup key of this recovery kit.
export function copyOpensWith(w: RotatingWorld, recoveryKeyText: string): boolean {
	const stored = w.link.backup;
	if (!stored) return false;
	const key = w.mod.archive_backup_key(w.mod.recovery_key_parse(recoveryKeyText));
	try {
		w.mod.archive_open_backup(key, fromBase64(stored.kdf_salt), w.link.blobs.get(stored.blob)!);
		return true;
	} catch {
		return false;
	}
}

export const pause = (ms: number): Promise<void> => new Promise((r) => setTimeout(r, ms));

// A lock manager as a browser has it for the tabs of one origin: one holder per name at a time.
export function fakeLocks() {
	const queues = new Map<string, Promise<unknown>>();
	const names: string[] = [];
	return {
		names,
		// As `navigator.locks.request`: the callback is the second argument, or the third after options.
		request<T>(name: string, a: object | (() => Promise<T>), b?: () => Promise<T>): Promise<T> {
			const work: () => Promise<T> = typeof a === 'function' ? (a as () => Promise<T>) : b!;
			names.push(name);
			const run: Promise<T> = (queues.get(name) ?? Promise.resolve()).then(() => work());
			queues.set(
				name,
				run.then(
					() => undefined,
					() => undefined
				)
			);
			return run;
		}
	};
}
