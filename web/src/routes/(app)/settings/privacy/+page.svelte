<script lang="ts">
	import '#lib/auth/forms.css';
	import { onMount } from 'svelte';
	import { resolve } from '$app/paths';
	import { me, refreshMe } from '#lib/auth/session.svelte.ts';
	import FollowRequests from '#lib/components/FollowRequests.svelte';
	import SettingsBack from '#lib/components/SettingsBack.svelte';
	import { personHref } from '#lib/safety/href.ts';
	import {
		changeHideNotes,
		changePrivate,
		privateWords,
		switchLocked
	} from '#lib/privacy/private.ts';
	import { PRIVACY_TEXT } from '#lib/safety/sentences.ts';

	// Privacy settings: the private account switch, the follow requests, and the way to the lists
	// of blocked and muted accounts and to the statements of reasons. The switch saves at once
	// with PATCH /me, shows what the server confirmed, and goes back to it when a save fails. An
	// account under 18 is private, and the switch says so instead of offering a change.
	let checked = $state(false);
	let saving = $state(false);
	let status = $state('');
	let failure = $state('');

	onMount(() => {
		void (async () => {
			if (!me.value) await refreshMe().catch(() => {});
			checked = true;
		})();
	});

	const isPrivate = $derived(me.value?.settings.is_private ?? false);
	const hidden = $derived(me.value?.settings.hide_notes ?? false);
	const locked = $derived(switchLocked(me.value?.is_minor ?? false));

	async function toggle(event: Event): Promise<void> {
		const input = event.currentTarget as HTMLInputElement;
		if (saving || locked || !me.value) {
			input.checked = isPrivate;
			return;
		}
		saving = true;
		status = '';
		failure = '';
		const result = await changePrivate(input.checked);
		saving = false;
		// The box shows what the server confirmed, which is unchanged after a failure.
		input.checked = me.value?.settings.is_private ?? false;
		if (result.ok) status = result.words;
		else failure = result.words;
	}

	async function toggleNotes(event: Event): Promise<void> {
		const input = event.currentTarget as HTMLInputElement;
		if (saving || !me.value) {
			input.checked = hidden;
			return;
		}
		saving = true;
		status = '';
		failure = '';
		const result = await changeHideNotes(input.checked);
		saving = false;
		input.checked = me.value?.settings.hide_notes ?? false;
		if (result.ok) status = result.words;
		else failure = result.words;
	}
</script>

<svelte:head>
	<title>{PRIVACY_TEXT.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

<SettingsBack
	parent={(me.value && personHref(me.value.user.username)) || undefined}
	title={PRIVACY_TEXT.title}
/>

<section class="auth" aria-labelledby="privacy-title">
	<h1 id="privacy-title">{PRIVACY_TEXT.title}</h1>
	{#if checked && !me.value}
		<p class="auth-alert">You are signed out. Sign in again.</p>
		<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path -->
		<p class="auth-alt"><a href="/login">Sign in</a></p>
	{:else if me.value}
		<div class="switch">
			<label class="auth-check" for="privacy-switch">
				<input
					id="privacy-switch"
					type="checkbox"
					role="switch"
					checked={isPrivate}
					disabled={saving || locked}
					aria-describedby="privacy-words"
					onchange={toggle}
				/>
				<span>{PRIVACY_TEXT.switchLabel}</span>
			</label>
			<p class="auth-hint" id="privacy-words">
				{locked ? PRIVACY_TEXT.minor : privateWords(isPrivate)}
			</p>
			<p class="auth-hint" role="status">{status}</p>
			<div role="alert">
				{#if failure}<p class="auth-alert">{failure}</p>{/if}
			</div>
		</div>
		<div class="switch">
			<label class="auth-check" for="notes-switch">
				<input
					id="notes-switch"
					type="checkbox"
					role="switch"
					checked={hidden}
					disabled={saving}
					aria-describedby="notes-words"
					onchange={toggleNotes}
				/>
				<span>{PRIVACY_TEXT.hideNotes}</span>
			</label>
			<p class="auth-hint" id="notes-words">{PRIVACY_TEXT.hideNotesWords}</p>
		</div>
		<FollowRequests />
		<nav class="more" aria-label={PRIVACY_TEXT.people}>
			<ul class="auth-list">
				<li><a href={resolve('/(app)/settings/blocks')}>{PRIVACY_TEXT.blocks}</a></li>
				<li><a href={resolve('/(app)/settings/mutes')}>{PRIVACY_TEXT.mutes}</a></li>
				<li><a href={resolve('/(app)/settings/instants')}>Instants</a></li>
				<li><a href={resolve('/(app)/settings/statements')}>{PRIVACY_TEXT.statements}</a></li>
			</ul>
		</nav>
	{/if}
</section>

<style>
	.switch {
		margin-block-end: var(--space-5);
	}
	.auth-hint:empty {
		display: none;
	}
</style>
