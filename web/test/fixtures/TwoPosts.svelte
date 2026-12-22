<script lang="ts">
	import type { PostView } from '#lib/api/types.ts';
	import PostCard from '#lib/components/PostCard.svelte';

	let { post }: { post: PostView } = $props();
</script>

<PostCard {post} />
<PostCard {post} />
