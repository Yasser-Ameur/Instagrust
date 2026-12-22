<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import type { Meta } from '#lib/api/types.ts';
	import { loadMeta } from '#lib/meta.ts';
	import { wasmSupported } from '#lib/identity/wasm.ts';
	import { setMe } from '#lib/auth/session.svelte.ts';
	import SignupForm from '#lib/auth/SignupForm.svelte';
	import RecoveryKit from '#lib/components/RecoveryKit.svelte';
	import type { SignupResult } from '#lib/auth/signup.ts';

	let meta: Meta | null | undefined = $state(undefined);
	const wasm = wasmSupported();

	// After sign up the kit replaces the form on this same page: the secrets live only in this
	// component's memory, never in the URL or in SvelteKit's history state, and are dropped when
	// the page is left.
	let kit: (SignupResult & { username: string }) | null = $state(null);

	onMount(() => {
		loadMeta().then((m) => (meta = m));
		const drop = () => (kit = null);
		// A page restored from the back-forward cache shows the sign in page, never a kit.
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

	async function confirmed(): Promise<void> {
		await goto(resolve('/(app)'), { replaceState: true });
		kit = null;
	}
</script>

<svelte:head>
	<title>{kit ? 'Recovery kit' : 'Sign up'} · {__PRODUCT_NAME__}</title>
</svelte:head>

{#if kit}
	<RecoveryKit
		username={kit.username}
		recoveryCodes={kit.recoveryCodes}
		recoveryKey={kit.recoveryKey}
		storeFailure={kit.storeFailure}
		onconfirmed={confirmed}
	/>
{:else}
	<SignupForm {meta} {wasm} onsignedup={signedUp} />
{/if}
