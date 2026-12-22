<script lang="ts">
	import '#lib/auth/forms.css';
	import { onMount } from 'svelte';
	import { GENERIC } from '#lib/auth/errors.ts';
	import { DeviceError } from '#lib/chat/device.ts';
	import StepUp from '../security/StepUp.svelte';
	import type { StepUpOffer } from '../security/stepup.ts';
	import type { DeviceRow } from './devices.ts';
	import { DEVICES_TEXT } from './words.ts';

	// The confirmation before a device is removed: it says what is lost. This browser's own device
	// is removed with the session alone; any other needs the password or a passkey (DESIGN 4.2.12).
	// A modal dialog in the top layer, at the top of the screen so the keyboard never covers it.
	let {
		row,
		offer,
		onconfirm,
		onclose
	}: {
		row: DeviceRow;
		offer: StepUpOffer;
		onconfirm: (password: string | null) => Promise<void>;
		onclose: () => void;
	} = $props();

	let dialog: HTMLDialogElement | undefined = $state();
	let busy = $state(false);
	let failure = $state('');
	const uid = $props.id();

	onMount(() => dialog?.showModal());

	async function confirmOwn(): Promise<void> {
		if (busy) return;
		busy = true;
		failure = '';
		try {
			await onconfirm(null);
		} catch (e) {
			failure = e instanceof DeviceError ? e.message : GENERIC;
		} finally {
			busy = false;
		}
	}
</script>

<dialog class="revoke" aria-labelledby="{uid}-title" bind:this={dialog} onclose={() => onclose()}>
	<h2 id="{uid}-title">{DEVICES_TEXT.removeTitle}</h2>
	<p class="which"><bdi>{row.name}</bdi></p>
	<p>{row.own ? DEVICES_TEXT.removeOwn : DEVICES_TEXT.removeOther}</p>
	{#if row.own}
		<p class="alert" role="alert">{failure}</p>
		<div class="acts">
			<button type="button" class="plain" disabled={busy} onclick={() => dialog?.close()}>
				{DEVICES_TEXT.keep}
			</button>
			<button type="button" disabled={busy} onclick={confirmOwn}>
				{DEVICES_TEXT.removeConfirm}
			</button>
		</div>
	{:else}
		<div class="auth flat">
			<StepUp
				{offer}
				idBase="{uid}-step-up"
				{onconfirm}
				oncancel={() => dialog?.close()}
				message={(e) => (e instanceof DeviceError ? e.message : GENERIC)}
			/>
		</div>
	{/if}
</dialog>

<style>
	.revoke {
		inline-size: min(100% - 2 * var(--gutter), var(--column));
		max-block-size: calc(100dvh - 2 * var(--space-4));
		margin: max(var(--space-4), env(safe-area-inset-top)) auto auto;
		padding: var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--surface);
		color: var(--text);
		overflow-y: auto;
		overscroll-behavior: contain;
	}
	.revoke::backdrop {
		background: var(--scrim);
	}
	h2 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	p {
		margin: 0 0 var(--space-3);
		overflow-wrap: anywhere;
	}
	.flat {
		max-inline-size: none;
		margin: 0;
		padding: 0;
	}
	.which {
		font-weight: 600;
	}
	.alert {
		min-block-size: 1.5em;
		color: var(--accent);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	.acts {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: var(--space-2);
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: 7rem;
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--accent);
		color: var(--bg);
		font: inherit;
		font-weight: 600;
		touch-action: manipulation;
		cursor: pointer;
	}
	button.plain {
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text);
	}
	button:disabled {
		opacity: 0.55;
		cursor: not-allowed;
	}
</style>
