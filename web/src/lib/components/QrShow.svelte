<script lang="ts">
	import { qrMatrix, qrPath, qrSidePx } from './qr.ts';

	// A code drawn as a QR code: black on white whatever the theme, with the quiet zone a scanner
	// needs, as wide as the column allows and never wider than 22rem, so it is never clipped and a
	// phone camera can read it. The text of the code is the reader's way on without a camera, so the
	// caller shows it beside this.
	let { code, label }: { code: string; label: string } = $props();

	const QUIET = 4;
	const matrix = $derived(qrMatrix(code));
	const side = $derived(matrix.length + QUIET * 2);
	const path = $derived(qrPath(matrix));

	// The room the column gives, measured, so the code is drawn at a whole number of pixels for
	// every module: the full width of the column, never wider than 22rem.
	let room = $state(0);
	let box: HTMLElement | undefined = $state();
	const MAX_PX = 352;
	const px = $derived(qrSidePx(room, side, MAX_PX));

	$effect(() => {
		if (!box) return;
		const measure = () => (room = box!.clientWidth);
		measure();
		if (typeof ResizeObserver === 'undefined') return;
		const watch = new ResizeObserver(measure);
		watch.observe(box);
		return () => watch.disconnect();
	});
</script>

<div class="room" bind:this={box}>
	<svg
		class="qr"
		style:inline-size={px ? `${px}px` : undefined}
		viewBox="0 0 {side} {side}"
		role="img"
		aria-label={label}
		shape-rendering="crispEdges"
		focusable="false"
	>
		<rect width={side} height={side} fill="#fff" />
		<path transform="translate({QUIET} {QUIET})" d={path} fill="#000" />
	</svg>
</div>

<style>
	.room {
		inline-size: 100%;
	}
	.qr {
		display: block;
		inline-size: 100%;
		max-inline-size: 22rem;
		block-size: auto;
		aspect-ratio: 1;
		margin-inline: auto;
		border-radius: var(--radius-sm);
	}
</style>
