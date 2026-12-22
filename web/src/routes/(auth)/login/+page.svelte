<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { clearScheduled, scheduled } from '#lib/account/scheduled.svelte.ts';
	import { DELETE_WORDS, when } from '#lib/account/words.ts';
	import LoginForm from '#lib/auth/LoginForm.svelte';
	import { goReturnPath, safeReturnPath } from '#lib/feed/links.ts';

	// After sign in the user goes back to the page that sent them here (the `next` parameter the
	// signed in pages add), when it is a checked path of this origin that the app can show, and
	// home otherwise.
	function signedIn(): Promise<void> {
		clearScheduled();
		return goReturnPath(
			safeReturnPath(page.url.searchParams.get('next'), page.url.origin),
			// eslint-disable-next-line svelte/no-navigation-without-resolve -- safeReturnPath keeps only a checked path of this origin
			(path) => goto(path),
			() => page.status === 404,
			resolve('/(app)')
		);
	}
</script>

<svelte:head>
	<title>Sign in · {__PRODUCT_NAME__}</title>
</svelte:head>

{#if scheduled.purgeAt}
	<div class="deleted">
		<p class="auth-alert" role="status">{DELETE_WORDS.scheduled(when(scheduled.purgeAt))}</p>
	</div>
{/if}

{#if page.url.searchParams.getAll('ended').join(',') === '1'}
	<div class="deleted">
		<p class="auth-alert" role="status">Your session ended. Sign in again to continue.</p>
	</div>
{/if}

<LoginForm onsignedin={signedIn} />

<style>
	.deleted {
		max-width: 28rem;
		margin: 0 auto;
		padding: var(--space-5) var(--gutter) 0;
	}
	.deleted p {
		margin: 0;
	}
</style>
