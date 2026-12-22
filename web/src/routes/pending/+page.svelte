<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { checkSession, me } from '#lib/auth/session.svelte.ts';
	import PendingAccount from '#lib/components/PendingAccount.svelte';
	import { PENDING_WORDS } from '#lib/account/words.ts';

	// The one screen of an account scheduled for deletion. It lives outside the signed in pages on
	// purpose: they are not loaded for it, and the server refuses every route they call. A visitor
	// without a session goes to sign in, and an account that is not pending (restored here or in
	// another tab) goes home.
	let checked = $state(me.value !== null);

	onMount(() => {
		checkSession().then(
			() => (checked = true),
			() => (checked = true)
		);
	});

	$effect(() => {
		if (!checked) return;
		if (me.value === null) void goto(resolve('/(auth)/login'), { replaceState: true });
		else if (!me.value.pending_deletion_at) void goto(resolve('/(app)'), { replaceState: true });
	});
</script>

<svelte:head>
	<title>{PENDING_WORDS.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

{#if me.value?.pending_deletion_at}
	<PendingAccount />
{:else}
	<p class="visually-hidden" role="status">Loading</p>
{/if}
