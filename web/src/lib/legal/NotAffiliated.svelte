<script lang="ts">
	// The same sentence is in the footer (lib/components/Footer.svelte), kept as its own copy so that no
	// module is shared between the footer and this page. The product name comes from product.toml.
	const sentence = `${__PRODUCT_NAME__} is an independent open source project, not affiliated with, endorsed by or sponsored by Instagram or Meta Platforms, Inc.`;
</script>

<p class="not-affiliated">{sentence}</p>
