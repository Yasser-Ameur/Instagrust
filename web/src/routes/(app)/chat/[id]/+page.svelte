<script lang="ts">
	import { page } from '$app/state';
	import Thread from './Thread.svelte';

	// One conversation. The thread is keyed to its id: client side navigation between two threads
	// reuses this page, and the key destroys the thread with everything of its composer, so nothing
	// made in one thread can be sent into the next.
	const id = $derived(page.params.id ?? '');
</script>

{#key id}
	<Thread {id} />
{/key}
