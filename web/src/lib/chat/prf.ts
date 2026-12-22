// The WebAuthn PRF wrap of the chat store (store.ts): a credential made on this device for no
// server at all, whose PRF output is the key material of a second layer over the store's records.
// The credential never leaves the browser and the server never sees its challenge; it only has to
// answer the same PRF input with the same output every time. Browsers and authenticators that do
// not support the PRF extension make `enroll` answer null, and the store stays in one layer.

import type { PrfProvider } from './store.ts';

const INPUT = new TextEncoder().encode('sn chat store v1');
const INFO = new TextEncoder().encode('sn chat store layer');

// The two calls of navigator.credentials this file makes, so a test can stand in for them.
export type CredentialsHost = {
	create(options: CredentialCreationOptions): Promise<Credential | null>;
	get(options: CredentialRequestOptions): Promise<Credential | null>;
};

type PrfResults = { enabled?: boolean; results?: { first?: ArrayBuffer } };

function resultsOf(credential: Credential | null): PrfResults | null {
	const results = (credential as PublicKeyCredential | null)?.getClientExtensionResults?.() as
		{ prf?: PrfResults } | undefined;
	return results?.prf ?? null;
}

async function derive(output: ArrayBuffer): Promise<CryptoKey> {
	const material = await crypto.subtle.importKey('raw', output, 'HKDF', false, ['deriveKey']);
	return crypto.subtle.deriveKey(
		{ name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(32), info: INFO },
		material,
		{ name: 'AES-GCM', length: 256 },
		false,
		['encrypt', 'decrypt']
	);
}

const prfInput = { prf: { eval: { first: INPUT } } } as AuthenticationExtensionsClientInputs;

async function unlockWith(
	host: CredentialsHost,
	credentialId: ArrayBuffer
): Promise<CryptoKey | null> {
	try {
		const got = await host.get({
			publicKey: {
				challenge: crypto.getRandomValues(new Uint8Array(32)),
				allowCredentials: [{ type: 'public-key', id: credentialId }],
				userVerification: 'required',
				extensions: prfInput
			}
		});
		const first = resultsOf(got)?.results?.first;
		return first ? await derive(first) : null;
	} catch {
		return null;
	}
}

// The provider for this browser, or null where WebAuthn is missing altogether.
export function browserPrf(
	host: CredentialsHost | null = typeof navigator === 'object' && navigator.credentials
		? navigator.credentials
		: null
): PrfProvider | null {
	if (!host || typeof PublicKeyCredential === 'undefined') return null;
	return {
		async enroll(userId) {
			try {
				const made = await host.create({
					publicKey: {
						challenge: crypto.getRandomValues(new Uint8Array(32)),
						rp: { name: 'Chat storage' },
						user: {
							id: new TextEncoder().encode(userId),
							name: 'chat-storage',
							displayName: 'Chat storage'
						},
						pubKeyCredParams: [
							{ type: 'public-key', alg: -7 },
							{ type: 'public-key', alg: -257 }
						],
						authenticatorSelection: { residentKey: 'discouraged', userVerification: 'required' },
						extensions: prfInput
					}
				});
				const prf = resultsOf(made);
				if (!made || !prf || (!prf.enabled && !prf.results?.first)) return null;
				const credentialId = (made as PublicKeyCredential).rawId;
				// Most authenticators answer the PRF only on a later assertion.
				const key = prf.results?.first
					? await derive(prf.results.first)
					: await unlockWith(host, credentialId);
				return key ? { credentialId, key } : null;
			} catch {
				return null;
			}
		},
		unlock: (credentialId) => unlockWith(host, credentialId)
	};
}
