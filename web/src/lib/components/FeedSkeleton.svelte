<script lang="ts">
	// What shows while the first page of the feed is on its way: a row of story circles and three
	// post cards of grey boxes in the places the real ones take, so the content that follows lands
	// without moving anything. Drawn only, hidden from assistive technology: the page says Loading.
</script>

<div class="skeletons" aria-hidden="true">
	<div class="stories">
		{#each [0, 1, 2, 3, 4, 5] as n (n)}
			<div class="story">
				<span class="disc skeleton"></span>
				<span class="bar skeleton"></span>
			</div>
		{/each}
	</div>
	{#each [0, 1, 2] as n (n)}
		<div class="post">
			<div class="head">
				<span class="small disc skeleton"></span>
				<span class="bar skeleton"></span>
			</div>
			<div class="media skeleton"></div>
			<div class="lines">
				<span class="bar skeleton"></span>
				<span class="bar short skeleton"></span>
			</div>
		</div>
	{/each}
</div>

<style>
	.stories {
		display: flex;
		gap: var(--space-1);
		padding: var(--space-3) var(--gutter);
		overflow: hidden;
	}
	.story {
		flex: none;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		inline-size: 80px;
	}
	.disc {
		inline-size: 74px;
		block-size: 74px;
		border-radius: 50%;
	}
	.disc.small {
		inline-size: 32px;
		block-size: 32px;
	}
	.bar {
		display: block;
		inline-size: 56px;
		block-size: 10px;
		border-radius: 5px;
	}
	.bar.short {
		inline-size: 40%;
	}
	.post {
		margin-block-end: var(--space-4);
	}
	.head {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		padding: var(--space-2) var(--gutter);
	}
	.head .bar {
		inline-size: 96px;
	}
	.media {
		aspect-ratio: 4 / 5;
		inline-size: 100%;
		border-radius: var(--radius-media);
	}
	.lines {
		display: grid;
		gap: var(--space-2);
		padding: var(--space-3) var(--gutter);
	}
	.lines .bar {
		inline-size: 70%;
	}
</style>
