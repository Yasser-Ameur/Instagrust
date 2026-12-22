<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import BackLink from '#lib/feed/BackLink.svelte';
	import PeoplePicker from '#lib/components/PeoplePicker.svelte';
	import { ActionGuard } from '#lib/safety/guard.ts';
	import { MAX_MEMBERS, type Picked } from '#lib/chat/group.ts';
	import { cleanName } from '#lib/chat/group_name.ts';
	import { chatState, groupFailure, openChat, refusalOf } from '#lib/chat/controller.svelte.ts';
	import { CONTACT_CONFIRM, GROUP, WORDS, contactSentence } from '#lib/chat/words.ts';

	// Makes a group: the people are found by username and picked, at least two, and the group is
	// started by the chat library like a direct chat is (DESIGN 4.10.5). The group may be named; the
	// server stores no name (DESIGN 4.4.2 Conversation), so the name goes to the library, which
	// seals it inside the group as its first message (DESIGN 4.10.11), and a group with none is
	// called by its members.
	// A person whose key changed is not added until the user has read what changed and confirmed.
	let picked: Picked[] = $state([]);
	let groupName = $state('');
	let nameBad = $state(false);
	let working = $state(false);
	let failure = $state('');
	let ownKey = $state(false);
	let held: { id: string; name: string; sentence: string; button: string } | null = $state(null);
	const guard = new ActionGuard();
	const userId = $derived(chatState.userId ?? '');

	async function create(confirmed?: { id: string; name: string }): Promise<void> {
		if (!guard.begin()) return;
		working = true;
		failure = '';
		ownKey = false;
		nameBad = false;
		try {
			const checked = cleanName(groupName);
			if (!checked.ok) {
				nameBad = true;
				failure = GROUP.nameWhy(checked.reason);
				return;
			}
			if (picked.length < 2) {
				failure = GROUP.needTwo;
				return;
			}
			if (confirmed) {
				await openChat(userId).confirmContact(confirmed.id);
				held = null;
			}
			const names = Object.fromEntries(picked.map((p) => [p.id, p.name]));
			const { id } = await openChat(userId).start(
				picked.map((p) => p.id),
				names,
				checked.name
			);
			await goto(resolve('/(app)/chat/[id]', { id }));
		} catch (e) {
			const refused = refusalOf(e);
			ownKey = refused?.kind === 'own_key';
			const names = Object.fromEntries(picked.map((p) => [p.id, p.name]));
			if (refused?.kind === 'blocked' && refused.reasons[0] !== 'rotation_due') {
				const who = refused.users[0];
				const changes = await openChat(userId).contactChanges();
				const kind = changes[who]?.kind;
				const name = names[who] ?? who;
				if (kind) {
					held = {
						id: who,
						name,
						sentence: contactSentence(kind, name),
						button: CONTACT_CONFIRM[kind]
					};
				} else failure = groupFailure(e, names);
			} else failure = groupFailure(e, names);
		} finally {
			guard.end();
			working = false;
		}
	}
</script>

<svelte:head><title>{GROUP.newGroup} · {__PRODUCT_NAME__}</title></svelte:head>

<BackLink parent={resolve('/(app)/chat')} />

<form
	onsubmit={(e) => {
		e.preventDefault();
		void create();
	}}
>
	<h1>{GROUP.newGroup}</h1>
	<p class="help">{GROUP.createHelp}</p>
	<p class="help">{GROUP.minorRule}</p>
	<div class="field">
		<label for="group-name">{GROUP.nameLabel}</label>
		<input
			id="group-name"
			type="text"
			autocomplete="off"
			enterkeyhint="done"
			aria-describedby="group-name-help"
			aria-invalid={nameBad}
			disabled={working}
			oninput={() => (nameBad = false)}
			bind:value={groupName}
		/>
		<p id="group-name-help" class="help">{GROUP.nameHelp}</p>
	</div>
	<PeoplePicker bind:picked room={MAX_MEMBERS - 1} disabled={working} inputId="group-search" />
	<p class="problem" role="alert">
		{failure}
		{#if ownKey}
			<a class="fix" href={resolve('/(app)/settings/devices')}>{WORDS.openDevices}</a>
		{/if}
	</p>
	<div class="actions">
		<button type="submit" disabled={working}>{GROUP.createButton}</button>
	</div>
</form>

{#if held}
	<section class="held" role="alert" aria-labelledby="held-h">
		<h2 id="held-h"><bdi>{held.name}</bdi></h2>
		<p>{held.sentence}</p>
		<button type="button" disabled={working} onclick={() => held && void create(held)}>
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
	.help {
		margin: 0;
		color: var(--text-muted);
	}
	.field {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}
	.field input {
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
	}
	.field input[aria-invalid='true'] {
		border-color: var(--accent);
	}
	.problem {
		margin: 0;
		min-block-size: calc(3em + var(--touch));
		color: var(--accent);
		overflow-wrap: anywhere;
	}
	.fix {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		color: var(--accent);
	}
	.actions {
		position: sticky;
		inset-block-end: var(--bar-stuck);
		padding-block: var(--space-2);
		background: var(--bg);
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
