// The sn-mls WebAssembly module, which `npm run build:wasm` writes to web/static/wasm/ and the
// app serves at /wasm/. It is imported only when a page asks for it, so pages that create no
// identity never load it. The service worker never caches /wasm/ (#lib/sw/shell.ts).

// The functions sign up calls, with the encodings of the crate's table (DESIGN 4.2.14):
// generate_identity and new_identity_escrow answer JSON, recovery_key_generate the 52 bare
// characters, recovery_key_parse the 32 key bytes.
export type IdentityModule = {
	generate_identity(): string;
	recovery_key_generate(): string;
	recovery_key_parse(text: string): Uint8Array;
	new_identity_escrow(seed: Uint8Array, recoveryKey: Uint8Array): string;
};

const MODULE_URL = '/wasm/sn_mls.js';
const WASM_URL = '/wasm/sn_mls_bg.wasm';

export function wasmSupported(): boolean {
	return typeof WebAssembly === 'object' && typeof WebAssembly.instantiate === 'function';
}

let loading: Promise<IdentityModule> | null = null;

// Loads and starts the module once per page; a failed load is tried again on the next call.
export function loadIdentityModule(): Promise<IdentityModule> {
	loading ??= (async () => {
		const mod = await import(/* @vite-ignore */ MODULE_URL);
		await mod.default({ module_or_path: WASM_URL });
		return mod as IdentityModule;
	})();
	loading.catch(() => {
		loading = null;
	});
	return loading;
}
