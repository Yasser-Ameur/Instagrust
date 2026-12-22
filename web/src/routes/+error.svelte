<script lang="ts">
	import { resolve } from '$app/paths';
	import { afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import { errorHeading, reloadsAfterDeploy } from '#lib/offline_page.ts';

	const notFound = $derived(page.status === 404);
	// A page whose files could not be fetched has its own heading (lib/offline_page.ts).
	const heading = $derived(errorHeading(page.status, page.error?.message ?? ''));
	// A page whose file a deploy replaced, opened by the reader, is loaded afresh as the navigation
	// that showed this page ends, or offline when the connection comes back (lib/offline_page.ts).
	let leaving = $state(false);
	let waiting = () => {};
	afterNavigate(({ type }) => {
		waiting();
		const href = page.url.href;
		const open = () => {
			if (!reloadsAfterDeploy(href, type, navigator.onLine)) return;
			leaving = true;
			location.assign(href);
		};
		open();
		if (leaving || navigator.onLine) return;
		addEventListener('online', open);
		waiting = () => removeEventListener('online', open);
	});
	$effect(() => () => waiting());
</script>

{#if !leaving}
	<section class="error" aria-labelledby="error-title">
		<h1 id="error-title">
			{heading}
		</h1>
		<p>
			{notFound
				? 'There is nothing at this address.'
				: (page.error?.message ?? 'The page could not be shown.')}
		</p>
		<a href={resolve('/(app)')}>Go to the home page</a>
	</section>
{/if}

<style>
	.error {
		padding: var(--space-6) var(--gutter);
	}
	h1 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	p {
		margin: 0 0 var(--space-3);
		color: var(--text-muted);
	}
	a {
		display: inline-flex;
		align-items: center;
		min-height: var(--touch);
	}
</style>
