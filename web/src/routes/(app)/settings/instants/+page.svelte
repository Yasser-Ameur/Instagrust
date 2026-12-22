<script lang="ts">
	import '#lib/auth/forms.css';
	import { onMount } from 'svelte';
	import { resolve } from '$app/paths';
	import SettingsBack from '#lib/components/SettingsBack.svelte';
	import { loadHidden, saveHidden } from '#lib/instants/client.ts';
	import { SCREENSHOT, WORDS } from '#lib/instants/words.ts';

	// Hide Instants: the entry goes and other people's Instants stop showing for you. They still
	// count as never opened.
	let hidden = $state(false);
	let loaded = $state(false);
	let busy = $state(false);
	let failure = $state('');

	onMount(() => {
		void loadHidden()
			.then((s) => (hidden = s.hidden))
			.catch(() => (failure = WORDS.loadFailed))
			.finally(() => (loaded = true));
	});

	async function change(event: Event): Promise<void> {
		const want = (event.currentTarget as HTMLInputElement).checked;
		busy = true;
		failure = '';
		try {
			hidden = (await saveHidden(want)).hidden;
		} catch {
			hidden = !want;
			failure = WORDS.settingsFailed;
		} finally {
			busy = false;
		}
	}
</script>

<svelte:head><title>{WORDS.settingsTitle} · {__PRODUCT_NAME__}</title></svelte:head>

<SettingsBack parent={resolve('/(app)/settings/privacy')} title={WORDS.settingsTitle} />

<main class="page">
	<h1>{WORDS.settingsTitle}</h1>
	<p class="note">{WORDS.help} {SCREENSHOT}</p>
	<label class="auth-check" for="hide-instants">
		<input
			id="hide-instants"
			type="checkbox"
			role="switch"
			checked={hidden}
			disabled={!loaded || busy}
			aria-describedby="hide-help"
			onchange={change}
		/>
		<span>{WORDS.hideLabel}</span>
	</label>
	<p class="note" id="hide-help">{WORDS.hideHelp}</p>
	<p role="alert" class="problem">{failure}</p>
</main>

<style>
	.page {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: 0 var(--gutter);
		max-inline-size: var(--column);
		overflow-wrap: anywhere;
	}
	h1 {
		margin: 0;
		font-size: var(--text-lg);
	}
	.note {
		margin: 0;
		color: var(--text-muted);
	}
	.problem {
		margin: 0;
		color: var(--accent);
	}
	input:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
</style>
