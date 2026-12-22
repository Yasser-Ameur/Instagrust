<script lang="ts">
	import { onMount } from 'svelte';
	import '#lib/auth/forms.css';
	import { ApiFailure } from '#lib/api/client.ts';
	import { restoreAccount } from '#lib/account/api.ts';
	import { PENDING_WORDS, restoreFailure, when } from '#lib/account/words.ts';
	import { GENERIC } from '#lib/auth/errors.ts';
	import { me, refreshMe, setMe, signOut } from '#lib/auth/session.svelte.ts';

	// What a signed in person sees while the account is scheduled for deletion: the date, Restore and
	// Sign out, and nothing else. The server answers every other route with 403 until the restore
	// (DESIGN 4.4.4), so the signed in pages are not shown at all.

	const date = $derived(me.value?.pending_deletion_at ? when(me.value.pending_deletion_at) : '');
	let busy = $state(false);
	let failure = $state('');
	let heading: HTMLElement | undefined = $state();

	onMount(() => heading?.focus({ preventScroll: true }));

	async function restore(): Promise<void> {
		if (busy) return;
		busy = true;
		failure = '';
		try {
			setMe(await restoreAccount());
		} catch (e) {
			failure = restoreFailure(e);
			// A date that has passed or a deletion cancelled elsewhere: the account says what it is now.
			if (e instanceof ApiFailure && e.code === 'not_found') void refreshMe().catch(() => {});
			document.getElementById('pending-alert')?.focus();
		} finally {
			busy = false;
		}
	}

	async function leave(): Promise<void> {
		if (busy) return;
		busy = true;
		failure = '';
		try {
			await signOut();
		} catch {
			failure = GENERIC;
			busy = false;
		}
	}
</script>

<section class="auth pending" aria-labelledby="pending-title">
	<h1 id="pending-title" tabindex="-1" bind:this={heading}>{PENDING_WORDS.title}</h1>
	<p class="auth-lead">{PENDING_WORDS.erased(date)}</p>
	<p class="note">{PENDING_WORDS.restoring}</p>
	<div id="pending-alert" role="alert" tabindex="-1">
		{#if failure}<p class="auth-alert">{failure}</p>{/if}
	</div>
	<div class="actions">
		<button class="auth-button" type="button" disabled={busy} onclick={restore}>
			{busy ? PENDING_WORDS.restoringNow : PENDING_WORDS.restore}
		</button>
		<button class="auth-secondary" type="button" disabled={busy} onclick={leave}>
			{PENDING_WORDS.signOut}
		</button>
	</div>
</section>

<style>
	.note {
		margin: 0 0 var(--space-4);
	}
	.actions {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}
	.actions :global(.auth-secondary) {
		inline-size: 100%;
	}
</style>
