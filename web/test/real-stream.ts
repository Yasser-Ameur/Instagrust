// The real sn-mls module that `npm run build:wasm` writes to web/static/wasm/, loaded in Node for
// the attachment tests. Where it is not built, `streamBuilt` is false and the tests that need it
// are skipped and say so, as the identity tests do.
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import type { StreamModule } from '#lib/chat/attachments.ts';

const dir = fileURLToPath(new URL('../static/wasm/', import.meta.url));
export const streamBuilt = existsSync(dir + 'sn_mls.js') && existsSync(dir + 'sn_mls_bg.wasm');

export async function realStream(): Promise<StreamModule> {
	const mod = (await import(/* @vite-ignore */ pathToFileURL(dir + 'sn_mls.js').href)) as {
		initSync(o: { module: BufferSource }): unknown;
	};
	mod.initSync({ module: readFileSync(dir + 'sn_mls_bg.wasm') });
	return mod as unknown as StreamModule;
}

// Counts how often the module opened a stream, so a test can show a refusal came first.
export function counting(mod: StreamModule): StreamModule & { opened: number; sealed: number } {
	const out = {
		opened: 0,
		sealed: 0,
		stream_random_key: () => mod.stream_random_key(),
		StreamSealer: class {
			constructor(key: Uint8Array) {
				out.sealed += 1;
				return new mod.StreamSealer(key);
			}
		} as unknown as StreamModule['StreamSealer'],
		StreamOpener: class {
			constructor(key: Uint8Array) {
				out.opened += 1;
				return new mod.StreamOpener(key);
			}
		} as unknown as StreamModule['StreamOpener']
	};
	return out;
}
