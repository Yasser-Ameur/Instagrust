<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { resolve } from '$app/paths';
	import type { StepUpOffer } from '../security/stepup.ts';
	import ResetConfirm from './ResetConfirm.svelte';
	import { onRestore } from './restore.ts';
	import { HISTORY_LOSS, ONLY_IF, RESET_EFFECTS } from './words.ts';

	// The reset before its kit: the history loss warning first and alone, then, once the user
	// accepted it, the step up with the recovery code when the session is young.
	let {
		young,
		offer,
		onreset
	}: {
		young: boolean | null;
		offer: StepUpOffer;
		onreset: (password: string | null, code: string | null) => Promise<void>;
	} = $props();

	let accepted = $state(false);

	// A page restored from the back forward cache starts again at the warning.
	onMount(() => onRestore(window, () => (accepted = false)));

	async function accept(): Promise<void> {
		accepted = true;
		await tick();
		document.getElementById('reset-confirm-title')?.focus();
	}
</script>

{#if !accepted}
	<div class="warning" role="group" aria-labelledby="reset-warning-title">
		<h2 id="reset-warning-title">Before you reset</h2>
		<p class="auth-alert loss">{HISTORY_LOSS}</p>
		<p>{ONLY_IF}</p>
		<p>{RESET_EFFECTS}</p>
		<div class="actions">
			<button class="auth-button" type="button" onclick={accept}>I understand, continue</button>
			<a class="auth-link" href={resolve('/(app)/settings/security')}>
				Back to security settings
			</a>
		</div>
	</div>
{:else}
	<ResetConfirm {young} {offer} {onreset} oncancel={() => (accepted = false)} />
{/if}

<style>
	h2 {
		margin: var(--space-4) 0 var(--space-2);
		font-size: var(--text-lg);
	}
	.loss {
		font-weight: 600;
	}
	.actions {
		display: flex;
		flex-direction: column;
		align-items: stretch;
		gap: var(--space-3);
		margin-block-start: var(--space-4);
	}
	.actions a {
		align-self: flex-start;
	}
	button {
		touch-action: manipulation;
	}
</style>
