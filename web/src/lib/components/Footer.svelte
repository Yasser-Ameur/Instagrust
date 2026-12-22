<script lang="ts">
	import type { Meta } from '#lib/api/types.ts';
	import { footerLinks } from '#lib/footer-links.ts';
	import { httpUrl } from '#lib/safe-url.ts';

	// Every page links the source of the running version (AGPL-3.0 section 13, PRD R52): the URL
	// /meta reports, else the one given at build time.

	type Props = {
		meta: Meta | null;
		fallbackUrl?: string;
		links?: { href: string; label: string }[];
	};

	let { meta, fallbackUrl = __SOURCE_URL__, links = footerLinks }: Props = $props();

	const notAffiliated = `${__PRODUCT_NAME__} is an independent open source project, not affiliated with, endorsed by or sponsored by Instagram or Meta Platforms, Inc.`;
	const source = $derived(httpUrl(meta?.source_url) ?? httpUrl(fallbackUrl));
</script>

<footer class="footer">
	<p>
		Free software under the AGPL-3.0 licence.
		{#if source}
			<a href={source} rel="external">Source code of this version</a>
		{:else}
			<span>The source link appears once the server answers.</span>
		{/if}
	</p>
	<!-- The same sentence is on the terms page (lib/legal/NotAffiliated.svelte): a module shared by the
	     footer and a page would split the shared chunk of every route, so each holds its own copy. -->
	<p class="not-affiliated">{notAffiliated}</p>
	{#if links.length > 0}
		<nav aria-label="Footer">
			<ul>
				{#each links as link (link.href)}
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- footer-links.ts holds plain app paths and the app has no base path -->
					<li><a href={link.href}>{link.label}</a></li>
				{/each}
			</ul>
		</nav>
	{/if}
</footer>

<style>
	.footer {
		padding: var(--space-4) var(--gutter) var(--space-5);
		color: var(--text-muted);
		font-size: var(--text-sm);
		text-align: center;
		border-block-start: 1px solid var(--border);
	}
	p {
		margin: 0;
	}
	.not-affiliated {
		margin-block-start: var(--space-2);
	}
	nav {
		margin-block-start: var(--space-2);
	}
	ul {
		display: flex;
		flex-wrap: wrap;
		justify-content: center;
		gap: var(--space-2) var(--space-3);
		margin: 0;
		padding: 0;
		list-style: none;
	}
	a {
		display: inline-flex;
		align-items: center;
		min-height: var(--touch);
		padding-inline: var(--space-1);
	}
</style>
