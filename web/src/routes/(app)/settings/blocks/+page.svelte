<script lang="ts">
	import { resolve } from '$app/paths';
	import PeopleList from '#lib/components/PeopleList.svelte';
	import SettingsBack from '#lib/components/SettingsBack.svelte';
	import { BLOCKS_TEXT } from '#lib/safety/sentences.ts';
</script>

<svelte:head>
	<title>{BLOCKS_TEXT.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

<SettingsBack parent={resolve('/(app)/settings/privacy')} title={BLOCKS_TEXT.title} />
<PeopleList kind="blocks" />
