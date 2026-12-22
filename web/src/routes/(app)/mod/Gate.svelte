<script lang="ts">
	import type { Snippet } from 'svelte';
	import { me } from '#lib/auth/session.svelte.ts';
	import NotFound from '#lib/feed/NotFound.svelte';
	import { isModerator, isRevoked, onRevoke, resetRevoked } from '#lib/mod/access.ts';

	// The door of the moderators' section. A signed in person who is not a moderator or an admin
	// gets the page of an address that does not exist, the one the app shows for any unknown profile
	// or post, and the screen inside is never created for them, so it asks the server for nothing.
	// The signed in layout above shows this only with a session.
	let { children }: { children: Snippet } = $props();
	// A moderator demoted while a screen is open learns it from a 403 on a read; the screens then
	// give way to the same page at once. A new session or a changed role starts again.
	let revoked = $state(isRevoked());
	let key = $state(`${me.value?.user.id}:${me.value?.role}`);
	$effect(() => onRevoke(() => (revoked = true)));
	$effect(() => {
		const now = `${me.value?.user.id}:${me.value?.role}`;
		if (now === key) return;
		key = now;
		resetRevoked();
		revoked = false;
	});
</script>

{#if me.value && isModerator(me.value.role) && !revoked}
	{@render children()}
{:else if me.value}
	<NotFound />
{/if}
