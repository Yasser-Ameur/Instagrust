<script lang="ts">
	import '#lib/auth/forms.css';
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import type { Meta } from '#lib/api/types.ts';
	import { keptMeta, refreshMeta, refreshMetaWhenVisible } from '#lib/meta.ts';
	import LegalDocument from '#lib/legal/LegalDocument.svelte';

	// The terms, privacy notice, imprint and contact page, read from web/src/content/legal/*.md at
	// build time. An address that is not one of the four pages shows that the page does not exist,
	// and no other file of the folder can be shown. How a file is shown is LegalDocument's.
	const NAMES = ['terms', 'privacy', 'imprint', 'contact'];
	const files = import.meta.glob('/src/content/legal/*.md', {
		query: '?raw',
		import: 'default',
		eager: true
	}) as Record<string, string>;
	const sources = new Map(
		NAMES.map((name) => [name, files[`/src/content/legal/${name}.md`] ?? ''] as const)
	);

	// Who runs this instance and every figure the pages state come from GET /meta. An answer the app
	// already holds is used at once; a fresh one is asked for each time a page is shown, which is when
	// the address changes (the four pages are one route, so going from one to another keeps this
	// component) and when the tab becomes visible again, so a model that aged out while the tab stayed
	// open is not described as in use.
	let meta = $state<Meta | null | undefined>(keptMeta() ?? undefined);
	$effect(() => {
		void page.params.page;
		void refreshMeta().then((m) => (meta = m));
	});
	onMount(() => refreshMetaWhenVisible((m) => (meta = m)));

	const source = $derived(sources.get(String(page.params.page)));
</script>

<LegalDocument {source} {meta} />
