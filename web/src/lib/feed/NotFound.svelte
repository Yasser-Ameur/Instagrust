<script lang="ts">
	import { resolve } from '$app/paths';

	// One neutral answer for an unknown user, a user hidden from the viewer and a post that does
	// not exist or may not be seen: the server answers all of them 404 (DESIGN 4.4.1), and the page
	// says no more than the server does. The words are those of the app's error page.
</script>

<section class="not-found" aria-labelledby="not-found-title">
	<h1 id="not-found-title">Page not found</h1>
	<p>There is nothing at this address.</p>
	<a href={resolve('/(app)')}>Go to the home page</a>
</section>

<style>
	.not-found {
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
