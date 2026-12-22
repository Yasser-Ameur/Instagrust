// A linked world for the backup after an identity rotation: the backup calls of the real sn-mls
// module (web/static/wasm, as archive_real_module.test.ts loads it) over the fake chat, an escrow
// answer that follows each rotation, and a rotation run through rotateIdentity itself.
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import type { ChangeKit } from '#lib/identity/change.ts';
import { rotateIdentity } from '#lib/identity/rotate.ts';
import { ALICE } from './chat-world.ts';
import type { Chat } from './conversations.ts';
import { sealEscrow } from './chat-fakes.ts';
import { toBase64 } from './mls.ts';
import { linkWorld, recoveredBrowser, type LinkWorld } from './link-fakes.ts';
import type { ArchiveModule } from './history.ts';

const dir = fileURLToPath(new URL('../../../static/wasm/', import.meta.url));
export const wasmBuilt = existsSync(dir + 'sn_mls.js') && existsSync(dir + 'sn_mls_bg.wasm');

const KEYS = [
	'archive_backup_key',
	'archive_new_backup_salt',
	'archive_seal_backup',
	'archive_open_backup'
] as const;

export async function loadRealArchive(): Promise<Pick<ArchiveModule, (typeof KEYS)[number]>> {
	const mod = (await import(/* @vite-ignore */ pathToFileURL(dir + 'sn_mls.js').href)) as Record<
		string,
		unknown
	> & { initSync(o: { module: BufferSource }): unknown };
	mod.initSync({ module: readFileSync(dir + 'sn_mls_bg.wasm') });
	return Object.fromEntries(KEYS.map((k) => [k, mod[k]])) as never;
}

type Answer = { status: number; body?: unknown };

export async function rotatingWorld() {
	const w = await linkWorld();
	Object.assign(w.mod, await loadRealArchive());
	// The escrow the server serves is the one of the identity it holds now, which a rotation moves.
	let held = (w.server.base.escrow as Answer).body as Record<string, unknown>;
	w.server.base.escrow = () => ({
		status: 200,
		body: { ...held, identity_key: w.server.key, seq: w.server.seq }
	});
	const landed = w.server.base.rotate as (body: never) => Answer;
	w.server.base.rotate = (body: { new_identity: { escrow: string; escrow_salt: string } }) => {
		const answer = landed(body as never);
		if (answer.status === 204)
			held = {
				...held,
				escrow: body.new_identity.escrow,
				escrow_salt: body.new_identity.escrow_salt
			};
		return answer;
	};
	return w;
}

export type RotatingWorld = Awaited<ReturnType<typeof rotatingWorld>>;

// The identity rotation of the holder's own browser, with its recovery kit.
export async function rotate(
	w: LinkWorld,
	on: {
		deviceId: string;
		openChat?: (userId: string) => Promise<Chat>;
		onKit?: () => void;
	} = { deviceId: w.chat.deviceId }
): Promise<ChangeKit> {
	let kit: ChangeKit | null = null;
	await rotateIdentity(on.deviceId, {
		openChat: on.openChat,
		userId: ALICE,
		password: null,
		// The escrow of the chat fake: the identity fake seals one the chat fake cannot open.
		module: (async () => ({
			...w.mod,
			new_identity_escrow: (seed: Uint8Array, key: Uint8Array) =>
				JSON.stringify({
					escrow: toBase64(sealEscrow(seed, key)),
					escrow_salt: toBase64(new Uint8Array(16))
				})
		})) as never,
		showKit: async (k) => {
			kit = k;
			on.onKit?.();
			return true;
		}
	});
	return kit!;
}

export { recoveredBrowser };
