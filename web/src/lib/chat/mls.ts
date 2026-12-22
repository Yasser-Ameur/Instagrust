// The part of the sn-mls module the chat store, devices, key packages and pins call, as a typed
// interface of our own (DESIGN 4.2.14), so the bindings the sn-mls module adds slot in without these
// files changing. Nothing here is imported by a page until it needs the module: the loader is the
// one of the identity code, which imports /wasm/sn_mls.js only when asked.

import type { ChangeModule } from '#lib/identity/change.ts';
import { loadIdentityModule } from '#lib/identity/wasm.ts';

// The calls of MlsClient these files make. `new_key_packages` answers a JSON array of base64
// key packages, `new_last_resort_key_package` a JSON string, one quoted base64 package, `save` the whole state, which
// holds the private halves of every package made so far.
export type ChatClient = {
	new_key_packages(count: number): string;
	new_last_resort_key_package(): string;
	save(): Uint8Array;
	free?(): void;
	create_group(): string;
	add_devices(
		groupId: string,
		keyPackagesJson: string,
		directoriesJson: string,
		pinsJson: string,
		nowMs: bigint
	): string;
	remove_devices(groupId: string, devicesJson: string): string;
	readd_device(
		groupId: string,
		deviceJson: string,
		keyPackageB64: string,
		directoriesJson: string,
		pinsJson: string,
		nowMs: bigint
	): string;
	self_update(groupId: string): string;
	merge_pending_commit(groupId: string): void;
	clear_pending_commit(groupId: string): void;
	// expectedEpoch is a canonical decimal string; the two device lists are JSON arrays.
	join(
		welcomeB64: string,
		expectedGroupId: string,
		expectedEpoch: string,
		expectedDevicesJson: string,
		addedDevicesJson: string,
		directoriesJson: string,
		pinsJson: string,
		nowMs: bigint
	): string;
	forget_group(groupId: string): void;
	encrypt(groupId: string, plaintext: Uint8Array): string;
	process(
		messageB64: string,
		declaredAddsJson: string,
		declaredRemovesJson: string,
		directoriesJson: string,
		pinsJson: string,
		nowMs: bigint
	): string;
	members(groupId: string): string;
	epoch(groupId: string): bigint;
	security_code(
		groupId: string,
		userA: string,
		userB: string,
		directoriesJson: string,
		pinsJson: string,
		nowMs: bigint
	): string;
};

// The JSON the calls answer (DESIGN 4.2.14).
export type Dev = { user_id: string; device_id: string };
export type Member = Dev & { signature_key: string };
export type CommitOut = {
	commit: string;
	welcome: string | null;
	epoch: number;
	added: Dev[];
	removed: Dev[];
};
export type Joined = { group_id: string; epoch: number; members: Member[] };
export type Processed =
	| { kind: 'application'; sender: Dev; plaintext: string }
	| { kind: 'commit'; group_id: string; epoch: number; added: Member[]; removed: Member[] }
	| { kind: 'own'; group_id: string; epoch: number }
	| { kind: 'evicted'; group_id: string; epoch: number };

export type ChatModule = ChangeModule & {
	open_identity_escrow(escrow: Uint8Array, recoveryKey: Uint8Array, salt: Uint8Array): Uint8Array;
	verify_device_certificate(
		identityKey: Uint8Array,
		userId: string,
		deviceId: string,
		signatureKey: Uint8Array,
		issuedAtMs: bigint,
		expiresAtMs: bigint,
		certificate: Uint8Array,
		nowMs: bigint
	): boolean;
	generate_signature_keypair(): Uint8Array;
	signature_public_key(keypair: Uint8Array): Uint8Array;
	// {"pins":{"<user id>":{"identity_key","seq"}},"changed":[{"user_id","kind"}]}
	update_pins(directoriesJson: string, pinsJson: string): string;
	MlsClient: {
		create(keypair: Uint8Array, userId: string, deviceId: string): ChatClient;
		load(state: Uint8Array): ChatClient;
	};
};

export function chatModule(): Promise<ChatModule> {
	return loadIdentityModule() as unknown as Promise<ChatModule>;
}

export { fromBase64, toBase64 } from './b64.ts';
