<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import type { Me } from '#lib/api/types.ts';
	import type { SignupResult } from '#lib/auth/signup.ts';
	import { goReturnPath, safeReturnPath } from '#lib/feed/links.ts';
	import RecoveryKit from '#lib/components/RecoveryKit.svelte';
	import { CODES_LOST } from './messages.ts';
	import PasskeySignIn from './PasskeySignIn.svelte';

	// A sign up from this browser that this sign in completed: its kit, kept only in memory.
	let kit: SignupResult | null = $state(null);

	// As after a password sign in: back to the checked `next` path, or home.
	function signedIn(_me: Me, completed: SignupResult | null): Promise<void> | void {
		if (completed) {
			kit = completed;
			window.scrollTo(0, 0);
			return;
		}
		return goReturnPath(
			safeReturnPath(page.url.searchParams.get('next'), page.url.origin),
			// eslint-disable-next-line svelte/no-navigation-without-resolve -- safeReturnPath keeps only a checked path of this origin
			(path) => goto(path),
			() => page.status === 404,
			resolve('/(app)')
		);
	}

	// The recovery codes went with the lost reply: new ones are made in the security settings.
	async function confirmed(): Promise<void> {
		await goto(resolve('/(app)/settings/security'), { replaceState: true });
		kit = null;
	}
</script>

<svelte:head>
	<title>{kit ? 'Recovery kit' : 'Sign in with a passkey'} · {__PRODUCT_NAME__}</title>
</svelte:head>

{#if kit}
	<div class="codes-lost"><p class="auth-alert">{CODES_LOST}</p></div>
	<RecoveryKit
		username={kit.me.user.username}
		recoveryCodes={kit.recoveryCodes}
		recoveryKey={kit.recoveryKey}
		storeFailure={kit.storeFailure}
		onconfirmed={confirmed}
	/>
{:else}
	<PasskeySignIn onsignedin={signedIn} />
{/if}

<style>
	.codes-lost {
		box-sizing: border-box;
		max-width: 40rem;
		margin: var(--space-4) auto 0;
		padding-inline: var(--gutter);
	}
</style>
