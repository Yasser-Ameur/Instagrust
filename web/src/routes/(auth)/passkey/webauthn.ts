// The browser side of a passkey ceremony. The server sends the WebAuthn Level 3 JSON options with
// binary fields in unpadded base64url (DECISIONS Revision 26); the browser wants buffers, and the
// answer goes back as JSON with the same encoding. Browsers that have the Level 3 helpers
// (parseCreationOptionsFromJSON, parseRequestOptionsFromJSON, toJSON) use them; the others get the
// same conversion done here.

type Json = Record<string, unknown>;

// What a ceremony needs of the window, so tests can hand in a stub.
export type WebAuthnHost = {
	PublicKeyCredential?: unknown;
	navigator?: { credentials?: Pick<CredentialsContainer, 'create' | 'get'> };
};

type CredentialStatics = {
	parseCreationOptionsFromJSON?: (o: unknown) => PublicKeyCredentialCreationOptions;
	parseRequestOptionsFromJSON?: (o: unknown) => PublicKeyCredentialRequestOptions;
};

// The browser has no WebAuthn: the page offers the password way instead.
export class PasskeyUnsupported extends Error {
	constructor() {
		super('this browser has no WebAuthn');
		this.name = 'PasskeyUnsupported';
	}
}

// The user closed the prompt, or it timed out: nothing happened.
export class PasskeyCancelled extends Error {
	constructor() {
		super('the passkey prompt was cancelled or timed out');
		this.name = 'PasskeyCancelled';
	}
}

// The authenticator refused for another reason. `exists`: it already holds a passkey listed in
// the options' exclude list, that is, one already on this account.
export class PasskeyDeviceError extends Error {
	kind: 'exists' | 'other';
	constructor(kind: 'exists' | 'other') {
		super(kind === 'exists' ? 'the authenticator holds this passkey already' : 'passkey failed');
		this.name = 'PasskeyDeviceError';
		this.kind = kind;
	}
}

const host = (): WebAuthnHost => globalThis as unknown as WebAuthnHost;

export function passkeySupported(win: WebAuthnHost = host()): boolean {
	const c = win.navigator?.credentials;
	return (
		typeof win.PublicKeyCredential === 'function' &&
		typeof c?.create === 'function' &&
		typeof c.get === 'function'
	);
}

export function fromB64url(text: string): ArrayBuffer {
	const b64 = text.replace(/-/g, '+').replace(/_/g, '/');
	const bytes = Uint8Array.from(atob(b64 + '='.repeat((4 - (b64.length % 4)) % 4)), (c) =>
		c.charCodeAt(0)
	);
	return bytes.buffer;
}

export function toB64url(data: ArrayBuffer | ArrayBufferView): string {
	const bytes =
		data instanceof ArrayBuffer
			? new Uint8Array(data)
			: new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
	let text = '';
	for (const b of bytes) text += String.fromCharCode(b);
	return btoa(text).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function withIds(list: unknown): unknown {
	return Array.isArray(list)
		? list.map((d: Json) => ({ ...d, id: fromB64url(String(d.id)) }))
		: list;
}

function creationOptions(json: Json, win: WebAuthnHost): PublicKeyCredentialCreationOptions {
	const parse = (win.PublicKeyCredential as CredentialStatics).parseCreationOptionsFromJSON;
	if (typeof parse === 'function') return parse(json);
	const user = json.user as Json;
	return {
		...json,
		challenge: fromB64url(String(json.challenge)),
		user: { ...user, id: fromB64url(String(user.id)) },
		excludeCredentials: withIds(json.excludeCredentials)
	} as unknown as PublicKeyCredentialCreationOptions;
}

function requestOptions(json: Json, win: WebAuthnHost): PublicKeyCredentialRequestOptions {
	const parse = (win.PublicKeyCredential as CredentialStatics).parseRequestOptionsFromJSON;
	if (typeof parse === 'function') return parse(json);
	return {
		...json,
		challenge: fromB64url(String(json.challenge)),
		allowCredentials: withIds(json.allowCredentials)
	} as unknown as PublicKeyCredentialRequestOptions;
}

type AnyCredential = {
	toJSON?: () => unknown;
	id: string;
	rawId: ArrayBuffer;
	type: string;
	authenticatorAttachment?: string | null;
	response: Record<string, unknown> & { getTransports?: () => string[] };
	getClientExtensionResults?: () => unknown;
};

// The JSON form of a credential, for browsers without toJSON: every buffer as unpadded base64url.
function credentialJson(c: AnyCredential): unknown {
	if (typeof c.toJSON === 'function') return c.toJSON();
	const response: Json = {};
	for (const key of [
		'clientDataJSON',
		'attestationObject',
		'authenticatorData',
		'signature',
		'userHandle'
	]) {
		const value = c.response[key];
		if (value instanceof ArrayBuffer || ArrayBuffer.isView(value))
			response[key] = toB64url(value as ArrayBuffer);
	}
	if (typeof c.response.getTransports === 'function')
		response.transports = c.response.getTransports();
	return {
		id: c.id,
		rawId: toB64url(c.rawId),
		type: c.type,
		authenticatorAttachment: c.authenticatorAttachment ?? undefined,
		response,
		clientExtensionResults: c.getClientExtensionResults?.() ?? {}
	};
}

function refusal(e: unknown): Error {
	if (e instanceof Error && (e.name === 'NotAllowedError' || e.name === 'AbortError'))
		return new PasskeyCancelled();
	if (e instanceof Error && e.name === 'InvalidStateError') return new PasskeyDeviceError('exists');
	return new PasskeyDeviceError('other');
}

async function ceremony(
	win: WebAuthnHost,
	run: (c: Pick<CredentialsContainer, 'create' | 'get'>) => Promise<Credential | null>
): Promise<unknown> {
	if (!passkeySupported(win)) throw new PasskeyUnsupported();
	let made: Credential | null;
	try {
		made = await run(win.navigator!.credentials!);
	} catch (e) {
		throw refusal(e);
	}
	if (made === null) throw new PasskeyCancelled();
	return credentialJson(made as unknown as AnyCredential);
}

// Makes a passkey from the server's creation options; answers its RegistrationResponseJSON.
export function createCredential(
	options: Json,
	win: WebAuthnHost = host(),
	signal?: AbortSignal
): Promise<unknown> {
	return ceremony(win, (c) => c.create({ publicKey: creationOptions(options, win), signal }));
}

// Asks for an assertion from the server's request options; answers its AuthenticationResponseJSON.
export function getAssertion(
	options: Json,
	win: WebAuthnHost = host(),
	signal?: AbortSignal
): Promise<unknown> {
	return ceremony(win, (c) => c.get({ publicKey: requestOptions(options, win), signal }));
}

// The user id a passkey sign up start minted: the WebAuthn user handle is a UUID holding it in
// its low 64 bits, big endian (DECISIONS Revision 26). Null for a handle of another shape.
export function userIdFromOptions(options: Json): string | null {
	const user = options.user as Json | undefined;
	if (typeof user?.id !== 'string') return null;
	let bytes: Uint8Array;
	try {
		bytes = new Uint8Array(fromB64url(user.id));
	} catch {
		return null;
	}
	if (bytes.length !== 16) return null;
	const low = new DataView(bytes.buffer).getBigUint64(8);
	return BigInt.asIntN(64, low).toString();
}
