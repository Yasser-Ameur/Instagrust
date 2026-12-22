<script lang="ts">
	import { resolve } from '$app/paths';
	import PeopleList from '#lib/components/PeopleList.svelte';
	import SettingsBack from '#lib/components/SettingsBack.svelte';
	import { MUTES_TEXT } from '#lib/safety/sentences.ts';
</script>

<svelte:head>
	<title>{MUTES_TEXT.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

<SettingsBack parent={resolve('/(app)/settings/privacy')} title={MUTES_TEXT.title} />
<PeopleList kind="mutes" />
