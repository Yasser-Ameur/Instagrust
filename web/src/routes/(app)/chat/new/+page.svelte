<script lang="ts">
	import { onMount } from 'svelte';
	import { opensAtOnce } from '#lib/notes/notes.ts';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import BackLink from '#lib/feed/BackLink.svelte';
	import { QUOTE_PARAM, QUOTE_VALUE, asksForQuote } from '#lib/instants/quote.ts';
	import { ActionGuard } from '#lib/safety/guard.ts';
	import {
		chatState,
		isNotFound,
		lookupUser,
		openChat,
		refusalOf,
		sentence
	} from '#lib/chat/controller.svelte.ts';
	import { CONTACT_CONFIRM, WORDS, contactSentence } from '#lib/chat/words.ts';

	// Starts a direct conversation with the user whose username is typed. A contact whose key
	// changed is not messaged until the user has read what changed and confirmed it here; a user
	// whose key is being rotated cannot be messaged for a few minutes.
	// A link may carry the username to message: /chat/new?to=ada.
	let username = $state(page.url.searchParams.get('to') ?? '');
	let working = $state(false);
	let failure = $state('');
	// The failure is the own key sentence, which links to the devices page.
	let ownKey = $state(false);
	// A contact held back by a warning: who, and what to say.
	let held: { id: string; name: string; sentence: string; button: string } | null = $state(null);
	const guard = new ActionGuard();
	const userId = $derived(chatState.userId ?? '');

	// A reply to a note arrives as /chat/new?to=ada&go=1 and a reply to an Instant names the user
	// with the quote flag: the conversation opens without another tap, and a contact held back by
	// a warning is shown as it always is.
	onMount(() => {
		if (opensAtOnce(page.url.searchParams, username)) void begin();
		else if (asksForQuote(page.url.searchParams) && username.trim()) void begin();
	});

	async function begin(confirmed?: { id: string; name: string }): Promise<void> {
		if (!guard.begin()) return;
		working = true;
		failure = '';
		ownKey = false;
		try {
			const chat = openChat(userId);
			let target = confirmed;
			if (!target) {
				const name = username.trim().replace(/^@/, '');
				if (!name) return;
				target = await lookupUser(name);
				held = null;
			} else {
				await chat.confirmContact(confirmed!.id);
				held = null;
			}
			const { id } = await chat.start([target.id], { [target.id]: target.name });
			const to = resolve('/(app)/chat/[id]', { id });
			// A reply to an Instant carries on to the thread, which shows the quoted line.
			// eslint-disable-next-line svelte/no-navigation-without-resolve -- `to` is resolved above
			await goto(asksForQuote(page.url.searchParams) ? `${to}?${QUOTE_PARAM}=${QUOTE_VALUE}` : to);
		} catch (e) {
			const refused = refusalOf(e);
			ownKey = refused?.kind === 'own_key';
			if (refused?.kind === 'blocked' && refused.reasons[0] !== 'rotation_due') {
				const who = refused.users[0];
				const changes = await openChat(userId).contactChanges();
				const kind = changes[who]?.kind;
				const name = username.trim() || who;
				if (kind) {
					held = {
						id: who,
						name,
						sentence: contactSentence(kind, name),
						button: CONTACT_CONFIRM[kind]
					};
				} else failure = sentence(e);
			} else if (isNotFound(e)) {
				failure = 'No one has that username.';
			} else failure = sentence(e);
		} finally {
			guard.end();
			working = false;
		}
	}
</script>

<svelte:head><title>New message · {__PRODUCT_NAME__}</title></svelte:head>

<BackLink parent={resolve('/(app)/chat')} />

<form
	onsubmit={(e) => {
		e.preventDefault();
		void begin();
	}}
>
	<h1>New message</h1>
	<label for="who">Username</label>
	<input
		id="who"
		type="text"
		bind:value={username}
		autocomplete="off"
		autocapitalize="none"
		spellcheck="false"
		maxlength="64"
		disabled={working}
	/>
	<p class="problem" role="alert">
		{failure}
		{#if ownKey}
			<a class="fix" href={resolve('/(app)/settings/devices')}>{WORDS.openDevices}</a>
		{/if}
	</p>
	<button type="submit" disabled={working || !username.trim()}>Message</button>
	<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed app path -->
	<a class="group" href="/chat/new/group">Make a group instead</a>
</form>

{#if held}
	<section class="held" role="alert" aria-labelledby="held-h">
		<h2 id="held-h"><bdi>{held.name}</bdi></h2>
		<p>{held.sentence}</p>
		<button type="button" disabled={working} onclick={() => held && void begin(held)}>
			{held.button}
		</button>
	</section>
{/if}

<style>
	form,
	.held {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: 0 var(--gutter);
		max-inline-size: var(--column);
	}
	h1 {
		margin: 0;
		font-size: var(--text-lg);
	}
	h2 {
		margin: 0;
		font-size: var(--text-base);
	}
	input {
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-size: max(1rem, 16px);
	}
	.problem {
		margin: 0;
		/* The sentence of the own key warning and its 44 px link, so the button below stays put. */
		min-block-size: calc(3em + var(--touch));
		color: var(--accent);
		overflow-wrap: anywhere;
	}
	.group {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		color: var(--accent);
	}
	.fix {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		color: var(--accent);
	}
	.held {
		margin-block-start: var(--space-3);
		padding-block: var(--space-3);
		border: 1px solid var(--accent);
		border-radius: var(--radius-sm);
		overflow-wrap: anywhere;
	}
	.held p {
		margin: 0;
	}
	button {
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	button:disabled {
		opacity: 0.6;
	}
</style>
