<script lang="ts">
	// The device list (DESIGN 4.10.2): the devices that read the user's chats, with a removal that
	// says what is lost; the change of the chat key a removal makes due; and, on a browser that has
	// no device, unlocking the chat key with the recovery key and adding the browser. The kit of a
	// rotation lives only in this page's memory, as on the identity page.
	import '#lib/auth/forms.css';
	import { onMount } from 'svelte';
	import { resolve } from '$app/paths';
	import { GENERIC } from '#lib/auth/errors.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import {
		DeviceError,
		ensureDevice,
		ownDirectory,
		readDevice,
		rotateWhenDue,
		unlockFromEscrow
	} from '#lib/chat/device.ts';
	import { keyWarning, setKeyWarning } from '#lib/chat/own_key.svelte.ts';
	import { upkeepKeyPackages } from '#lib/chat/keypackages.ts';
	import { openStore, chatStoreSentence, ChatStoreError, type ChatStore } from '#lib/chat/store.ts';
	import SettingsBack from '#lib/components/SettingsBack.svelte';
	import RecoveryKit from '#lib/components/RecoveryKit.svelte';
	import { IdentityChangeError, type ChangeKit } from '#lib/identity/change.ts';
	import { identitySeed } from '#lib/identity/store.ts';
	import { passkeySupported } from '../../../(auth)/passkey/webauthn.ts';
	import { listPasskeys } from '../security/security.ts';
	import StepUp from '../security/StepUp.svelte';
	import { stepUpOffer } from '../security/stepup.ts';
	import { ROTATE_DONE } from '../identity/words.ts';
	import DeviceRows from './DeviceRows.svelte';
	import RevokeDialog from './RevokeDialog.svelte';
	import { DeviceList, askToRemove, type DeviceRow } from './devices.ts';
	import { UnlockForm } from './unlock.svelte.ts';
	import { DEVICES_TEXT } from './words.ts';

	const supported = passkeySupported();
	let passkeys = $state(0);
	let ownId: string | null = $state(null);
	let store: ChatStore | null = null;
	// What this browser holds: whether its seed is stored, and whether it has a device.
	let local: { seed: boolean; device: boolean } | null = $state(null);
	let storeNote = $state('');
	let asking: DeviceRow | null = $state(null);
	let due = $state(false);
	let kit: ChangeKit | null = $state(null);
	let kitClosed: ((confirmed: boolean) => void) | null = null;
	let rotated = $state(false);
	const unlockForm = new UnlockForm();
	let working = $state(false);
	let formFailure = $state('');
	let formDone = $state('');
	let unlockTimer: ReturnType<typeof setTimeout> | undefined;

	const list = new DeviceList(
		() => (view = list.view()),
		() => ownId
	);
	let view = $state(list.view());
	const userId = $derived(me.value?.user.id ?? null);
	const offer = $derived(stepUpOffer(me.value ?? { has_password: false }, passkeys, supported));

	function showKit(next: ChangeKit): Promise<boolean> {
		kit = next;
		window.scrollTo(0, 0);
		return new Promise((resolve) => (kitClosed = resolve));
	}

	function kitConfirmed(): void {
		kit = null;
		rotated = true;
		due = false;
		kitClosed?.(true);
		kitClosed = null;
	}

	// The row buttons wake up when the guard's quiet time is over.
	function holdUntilUnlocked(): void {
		clearTimeout(unlockTimer);
		const wait = list.remaining();
		if (wait > 0 && Number.isFinite(wait)) {
			unlockTimer = setTimeout(() => (view = list.view()), wait + 5);
		}
	}

	async function readLocal(): Promise<void> {
		if (!userId) return;
		try {
			store ??= await openStore(userId);
			const rec = await readDevice(store);
			ownId = rec?.deviceId ?? null;
			const seed = await identitySeed(userId).catch(() => null);
			local = { seed: seed !== null, device: (rec?.deviceId ?? null) !== null };
			seed?.fill(0);
		} catch (e) {
			storeNote = e instanceof ChatStoreError ? chatStoreSentence(e.kind) : '';
			local = { seed: false, device: false };
		}
	}

	async function checkDue(): Promise<void> {
		// Only an active device of this user can change the key, and the directory answers 404 to a
		// user with none.
		if (!userId || ownId === null) return;
		try {
			const directory = await ownDirectory(userId);
			due =
				!!directory?.rotation_due &&
				ownId !== null &&
				directory.devices.some((d) => d.id === ownId);
		} catch {
			due = false;
		}
	}

	async function refresh(): Promise<void> {
		await readLocal();
		await list.load();
		await checkDue();
	}

	onMount(() => {
		listPasskeys().then(
			(passkeyList) => (passkeys = passkeyList.length),
			() => {}
		);
		void refresh();
		return () => {
			clearTimeout(unlockTimer);
			kit = null;
			kitClosed?.(false);
		};
	});

	function ask(row: DeviceRow): void {
		asking = askToRemove(list, row) ?? asking;
	}

	async function remove(password: string | null): Promise<void> {
		const row = asking;
		if (!row) return;
		const result = await list.remove(row.id, { password });
		holdUntilUnlocked();
		if (result === 'failed') throw new DeviceError('step_up', view.said);
		asking = null;
		await checkDue();
	}

	async function rotate(password: string | null): Promise<void> {
		if (!store || !userId) return;
		try {
			const result = await rotateWhenDue(store, {
				userId,
				stepUp: async () => ({ password }),
				showKit
			});
			setKeyWarning(userId, result === 'foreign_key');
		} catch (e) {
			if (e instanceof IdentityChangeError || e instanceof DeviceError) throw e;
			throw new DeviceError('unreachable', GENERIC);
		}
		await refresh();
	}

	async function addBrowser(): Promise<void> {
		if (!store || !userId || working) return;
		working = true;
		formFailure = '';
		formDone = '';
		try {
			const { device } = await ensureDevice(store, { userId });
			await upkeepKeyPackages(store, { userId, deviceId: device.deviceId });
			formDone = DEVICES_TEXT.added;
			await refresh();
		} catch (e) {
			formFailure = e instanceof DeviceError ? e.message : GENERIC;
		} finally {
			working = false;
		}
	}

	async function unlock(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (!userId) return;
		formFailure = '';
		formDone = '';
		const opened = await unlockForm.submit((key) =>
			unlockFromEscrow(key, { userId, store: store ?? undefined })
		);
		if (!opened) return;
		await addBrowser();
		if (!formFailure) formDone = DEVICES_TEXT.unlocked;
	}
</script>

<svelte:head>
	<title>{kit ? 'Recovery kit' : DEVICES_TEXT.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

{#if kit}
	<RecoveryKit
		username={me.value?.user.username ?? ''}
		recoveryCodes={[]}
		recoveryKey={kit.recoveryKey}
		storeFailure={kit.storeFailure}
		codesKept
		onconfirmed={kitConfirmed}
	/>
{:else}
	<SettingsBack parent={resolve('/(app)/settings/security')} title={DEVICES_TEXT.title} />
	<section class="auth devices" aria-labelledby="devices-title">
		<h1 id="devices-title">{DEVICES_TEXT.title}</h1>
		<p class="auth-lead">{DEVICES_TEXT.lead}</p>
		{#if storeNote}<p class="auth-alert" role="alert">{storeNote}</p>{/if}
		<DeviceRows {view} onremove={ask} onretry={refresh} />

		<div class="after">
			{#if rotated}<p class="auth-lead" role="status">{ROTATE_DONE}</p>{/if}
			{#if due}
				<h2>{DEVICES_TEXT.rotateTitle}</h2>
				<p class="auth-hint">{DEVICES_TEXT.rotateLead}</p>
				<StepUp
					{offer}
					idBase="rotate-step-up"
					onconfirm={rotate}
					message={(e) =>
						e instanceof IdentityChangeError || e instanceof DeviceError ? e.message : GENERIC}
				/>
			{/if}
			{#if local && !local.seed}
				<h2>{DEVICES_TEXT.unlockTitle}</h2>
				<p class="auth-hint">{DEVICES_TEXT.unlockLead}</p>
				<form novalidate onsubmit={unlock}>
					<div class="auth-field">
						<label for="recovery-key">{DEVICES_TEXT.recoveryKey}</label>
						<input
							id="recovery-key"
							type="text"
							autocomplete="off"
							autocapitalize="characters"
							autocorrect="off"
							spellcheck="false"
							enterkeyhint="done"
							dir="ltr"
							bind:value={unlockForm.key}
						/>
					</div>
					<button class="auth-button" type="submit" disabled={unlockForm.working || working}>
						{unlockForm.working ? DEVICES_TEXT.unlocking : DEVICES_TEXT.unlock}
					</button>
				</form>
				<a class="auth-link" href={resolve('/(app)/link-device')}>
					Or link with a code from another device
				</a>
			{:else if local && !local.device}
				<h2>{DEVICES_TEXT.addTitle}</h2>
				<p class="auth-hint">{DEVICES_TEXT.addLead}</p>
				<button class="auth-button" type="button" disabled={working} onclick={addBrowser}>
					{working ? DEVICES_TEXT.adding : DEVICES_TEXT.add}
				</button>
			{/if}
			<div class="key-room">
				<p class="auth-alert" role="alert">{keyWarning(userId) ? DEVICES_TEXT.keyChanged : ''}</p>
			</div>
			<p class="auth-alert" role="alert">{unlockForm.failure || formFailure}</p>
			<p class="auth-hint" role="status">{formDone}</p>
		</div>
	</section>

	{#if asking}
		<RevokeDialog row={asking} {offer} onconfirm={remove} onclose={() => (asking = null)} />
	{/if}
{/if}

<style>
	.devices {
		max-width: 40rem;
	}
	h2 {
		margin: var(--space-4) 0 var(--space-2);
		font-size: var(--text-lg);
	}
	.after {
		min-block-size: var(--space-5);
	}
	/* The room of the key sentence, which arrives after a slow rotation check: its height and the
	   margin under it at 320 wide, from 360 wide and from 768 wide, so its arrival moves nothing. */
	.key-room {
		min-block-size: calc(9.125rem + var(--space-4));
	}
	@media (min-width: 360px) {
		.key-room {
			min-block-size: calc(7.625rem + var(--space-4));
		}
	}
	@media (min-width: 768px) {
		.key-room {
			min-block-size: calc(4.625rem + var(--space-4));
		}
	}
	.auth-alert:empty {
		display: none;
	}
</style>
