<script lang="ts">
	import '#lib/auth/forms.css';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { signOut } from '#lib/auth/session.svelte.ts';
	import { errorMessage } from '#lib/auth/errors.ts';

	// Signing out is a button, never a page load, so a prefetch or a link cannot sign anyone out.
	let busy = $state(false);
	let failure = $state('');

	async function submit(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		busy = true;
		failure = '';
		try {
			await signOut();
			await goto(resolve('/(auth)/login'), { replaceState: true });
		} catch (e) {
			failure = errorMessage('logout', e, { minAge: 0, mode: 'open' });
		} finally {
			busy = false;
		}
	}
</script>

<svelte:head>
	<title>Sign out · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="auth" aria-labelledby="logout-title">
	<h1 id="logout-title">Sign out</h1>
	<p class="auth-lead">
		This ends your session on this browser. Your chat identity stays here for your next sign in.
	</p>
	<div role="alert">
		{#if failure}<p class="auth-alert">{failure}</p>{/if}
	</div>
	<form onsubmit={submit}>
		<button class="auth-button" type="submit" disabled={busy}>
			{busy ? 'Signing out…' : 'Sign out'}
		</button>
	</form>
</section>
