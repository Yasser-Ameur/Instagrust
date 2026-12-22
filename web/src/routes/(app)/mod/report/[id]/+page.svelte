<script lang="ts">
	import { page } from '$app/state';
	import Gate from '../../Gate.svelte';
	import Report from '../../Report.svelte';
</script>

<!-- Moving from one report address to another mounts the page again, so one report is never shown under another's address. -->
{#key page.params.id}
	<Gate><Report /></Gate>
{/key}
