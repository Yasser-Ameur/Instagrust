<script lang="ts">
	import './forms.css';
	import { errorMessage } from './errors.ts';
	import { signOut } from './session.svelte.ts';

	// Shown by the sign up and sign in screens to someone already signed in, in place of the form.
	let { username }: { username: string } = $props();

	let busy = $state(false);
	let failure = $state('');

	async function submit(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		busy = true;
		failure = '';
		try {
			await signOut();
		} catch (e) {
			failure = errorMessage('logout', e, { minAge: 0, mode: 'open' });
		} finally {
			busy = false;
		}
	}
</script>

<p class="auth-lead auth-wrap">You are signed in as <bdi>{username}</bdi>.</p>
<div role="alert">
	{#if failure}<p class="auth-alert">{failure}</p>{/if}
</div>
<form onsubmit={submit}>
	<button class="auth-secondary" type="submit" disabled={busy}>Sign out</button>
</form>
