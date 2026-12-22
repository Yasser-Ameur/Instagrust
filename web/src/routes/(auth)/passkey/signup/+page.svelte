<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import type { Meta } from '#lib/api/types.ts';
	import { loadMeta } from '#lib/meta.ts';
	import { wasmSupported } from '#lib/identity/wasm.ts';
	import { setMe } from '#lib/auth/session.svelte.ts';
	import type { SignupResult } from '#lib/auth/signup.ts';
	import RecoveryKit from '#lib/components/RecoveryKit.svelte';
	import { CODES_LOST } from '../messages.ts';
	import PasskeySignup from './PasskeySignup.svelte';

	let meta: Meta | null | undefined = $state(undefined);
	const wasm = wasmSupported();

	// As after a password sign up: the kit replaces the form on this page, kept only in this
	// component's memory and dropped when the page is left.
	let kit: (SignupResult & { username: string }) | null = $state(null);

	onMount(() => {
		loadMeta().then((m) => (meta = m));
		const drop = () => (kit = null);
		const restored = (event: PageTransitionEvent) => {
			if (!event.persisted) return;
			kit = null;
			goto(resolve('/(auth)/login'), { replaceState: true });
		};
		addEventListener('pagehide', drop);
		addEventListener('pageshow', restored);
		return () => {
			removeEventListener('pagehide', drop);
			removeEventListener('pageshow', restored);
			kit = null;
		};
	});

	function signedUp(result: SignupResult, username: string): void {
		kit = { ...result, username };
		setMe(result.me);
		window.scrollTo(0, 0);
	}

	// A kit completed after a lost reply has no codes: new ones are made in the security settings.
	async function confirmed(): Promise<void> {
		const lost = kit?.recoveryCodes.length === 0;
		await goto(lost ? resolve('/(app)/settings/security') : resolve('/(app)'), {
			replaceState: true
		});
		kit = null;
	}
</script>

<svelte:head>
	<title>{kit ? 'Recovery kit' : 'Sign up with a passkey'} · {__PRODUCT_NAME__}</title>
</svelte:head>

{#if kit}
	{#if kit.recoveryCodes.length === 0}<div class="codes-lost">
			<p class="auth-alert">{CODES_LOST}</p>
		</div>{/if}
	<RecoveryKit
		username={kit.username}
		recoveryCodes={kit.recoveryCodes}
		recoveryKey={kit.recoveryKey}
		storeFailure={kit.storeFailure}
		onconfirmed={confirmed}
	/>
{:else}
	<PasskeySignup {meta} {wasm} onsignedup={signedUp} />
{/if}

<style>
	.codes-lost {
		box-sizing: border-box;
		max-width: 40rem;
		margin: var(--space-4) auto 0;
		padding-inline: var(--gutter);
	}
</style>
