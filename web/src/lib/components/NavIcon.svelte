<script lang="ts" module>
	import type { NavIconName } from '#lib/nav.ts';

	// The icons of the app: one set, drawn on a 24 unit grid with a 1.75 stroke and round ends, in the
	// colour of the text they stand beside. `o` is the outline; `f` the filled shape of the active or
	// liked state, drawn evenodd so a cut out (the door, the play triangle, the plus) stays open; `s`
	// strokes that belong to both (the foot of a bell); `w` a heavier stroke for a mark made of dots.
	// A shape with no filled form turns bolder instead.
	export type IconName =
		| NavIconName
		| 'heart'
		| 'comment'
		| 'share'
		| 'dots'
		| 'info'
		| 'close'
		| 'grid'
		| 'play'
		| 'pause'
		| 'carousel'
		| 'volume'
		| 'mute'
		| 'back'
		| 'chevron'
		| 'camera'
		| 'settings'
		| 'lock'
		| 'image'
		| 'up'
		| 'down'
		| 'compose'
		| 'people'
		| 'mic'
		| 'paperclip';

	// `bare` paints the filled form with no stroke, for a shape whose cut outs are narrower than the
	// stroke and would be painted over; its `f` is then drawn on the outer edge of the outline.
	type Shape = { o: string; f?: string; s?: string; w?: number; bare?: boolean };

	const SQUARE = 'M6.5 3.5h11a3 3 0 0 1 3 3v11a3 3 0 0 1-3 3h-11a3 3 0 0 1-3-3v-11a3 3 0 0 1 3-3z';

	// The square of the outline grown by half its stroke, for the bare filled forms.
	const SOLID_SQUARE =
		'M6.5 2.625h11a3.875 3.875 0 0 1 3.875 3.875v11a3.875 3.875 0 0 1-3.875 3.875h-11a3.875 3.875 0 0 1-3.875-3.875v-11A3.875 3.875 0 0 1 6.5 2.625z';

	export const ICONS: Record<IconName, Shape> = {
		home: {
			o: 'M3.5 10.6 12 3.5l8.5 7.1V20a.5.5 0 0 1-.5.5h-4.5v-6.2a1 1 0 0 0-1-1h-5a1 1 0 0 0-1 1v6.2H4a.5.5 0 0 1-.5-.5z',
			f: 'M3.5 10.6 12 3.5l8.5 7.1V20a.5.5 0 0 1-.5.5h-4.5v-6.2a1 1 0 0 0-1-1h-5a1 1 0 0 0-1 1v6.2H4a.5.5 0 0 1-.5-.5z'
		},
		search: { o: 'M10.5 17.5a7 7 0 1 0 0-14 7 7 0 0 0 0 14zM15.8 15.8 21 21' },
		reels: {
			o: `${SQUARE}M3.5 8.5h17M8.5 3.5l3 5M13.5 3.5l3 5M10 12.2v5.3l4.4-2.65z`,
			f: `${SOLID_SQUARE}M2.625 7.6h18.75v2H2.625zM7.025 2.625h1.9l2.985 4.975h-1.9zM12.025 2.625h1.9l2.985 4.975h-1.9zM9.6 11.6v6.4l5.4-3.2z`,
			bare: true
		},
		new: {
			o: `${SQUARE}M12 8v8M8 12h8`,
			f: `${SOLID_SQUARE}M11 7v4H7v2h4v4h2v-4h4v-2h-4V7z`,
			bare: true
		},
		notifications: {
			o: 'M12 20.2s-8-4.8-8.9-10.4C2.5 6.5 4.6 4 7.5 4c1.9 0 3.5 1 4.5 2.7C13 5 14.6 4 16.5 4c2.9 0 5 2.5 4.4 5.8-.9 5.6-8.9 10.4-8.9 10.4z',
			f: 'M12 20.2s-8-4.8-8.9-10.4C2.5 6.5 4.6 4 7.5 4c1.9 0 3.5 1 4.5 2.7C13 5 14.6 4 16.5 4c2.9 0 5 2.5 4.4 5.8-.9 5.6-8.9 10.4-8.9 10.4z'
		},
		chat: {
			o: 'M12 3.5c-4.7 0-8.5 3.3-8.5 7.5 0 2.3 1.2 4.4 3 5.8V21l3.6-2.1c.6.1 1.3.2 1.9.2 4.7 0 8.5-3.3 8.5-7.5S16.7 3.5 12 3.5z',
			f: 'M12 3.5c-4.7 0-8.5 3.3-8.5 7.5 0 2.3 1.2 4.4 3 5.8V21l3.6-2.1c.6.1 1.3.2 1.9.2 4.7 0 8.5-3.3 8.5-7.5S16.7 3.5 12 3.5z'
		},
		profile: {
			o: 'M12 12a4.25 4.25 0 1 0 0-8.5 4.25 4.25 0 0 0 0 8.5zM4.5 21a7.5 7.5 0 0 1 15 0',
			f: 'M12 12.5a4.5 4.5 0 1 0 0-9 4.5 4.5 0 0 0 0 9zM3.8 21a8.2 8.2 0 0 1 16.4 0z'
		},
		more: { o: 'M4 6.5h16M4 12h16M4 17.5h16' },
		moderation: {
			o: 'M12 3.2 19.5 6v5.6c0 4.4-3.1 7.9-7.5 9.2-4.4-1.3-7.5-4.8-7.5-9.2V6z',
			f: 'M12 3.2 19.5 6v5.6c0 4.4-3.1 7.9-7.5 9.2-4.4-1.3-7.5-4.8-7.5-9.2V6z'
		},
		heart: {
			o: 'M12 20.2s-8-4.8-8.9-10.4C2.5 6.5 4.6 4 7.5 4c1.9 0 3.5 1 4.5 2.7C13 5 14.6 4 16.5 4c2.9 0 5 2.5 4.4 5.8-.9 5.6-8.9 10.4-8.9 10.4z',
			f: 'M12 20.2s-8-4.8-8.9-10.4C2.5 6.5 4.6 4 7.5 4c1.9 0 3.5 1 4.5 2.7C13 5 14.6 4 16.5 4c2.9 0 5 2.5 4.4 5.8-.9 5.6-8.9 10.4-8.9 10.4z'
		},
		comment: { o: 'M20.5 11.6a8.5 8.1 0 0 1-12.3 7.2L3.5 20l1.4-4.2a8.5 8.1 0 1 1 15.6-4.2z' },
		share: { o: 'M21 3.5 10.5 13.5M21 3.5l-6.5 17-4-7-7-4z' },
		dots: { o: 'M5 12h.01M12 12h.01M19 12h.01', w: 3.5 },
		info: { o: 'M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM12 11v5.5M12 7.9h.01', w: 1.75 },
		close: { o: 'M5.5 5.5l13 13M18.5 5.5l-13 13' },
		grid: {
			o: 'M3.5 3.5h7v7h-7zM13.5 3.5h7v7h-7zM3.5 13.5h7v7h-7zM13.5 13.5h7v7h-7z',
			f: 'M3.5 3.5h7v7h-7zM13.5 3.5h7v7h-7zM3.5 13.5h7v7h-7zM13.5 13.5h7v7h-7z'
		},
		play: { o: 'M7 4.5v15l12.5-7.5z', f: 'M7 4.5v15l12.5-7.5z' },
		pause: { o: 'M8 5v14M16 5v14', w: 3 },
		carousel: { o: 'M8.5 8.5h11v11h-11zM5.5 15.5v-10h10', w: 1.75 },
		volume: {
			o: 'M4 9.5v5h3.5l4.5 3.8V5.7L7.5 9.5zM15.5 9a4.2 4.2 0 0 1 0 6M18 6.5a7.6 7.6 0 0 1 0 11'
		},
		mute: { o: 'M4 9.5v5h3.5l4.5 3.8V5.7L7.5 9.5zM16 9.5l5 5M21 9.5l-5 5' },
		back: { o: 'M15 4.5 7.5 12l7.5 7.5' },
		chevron: { o: 'M9 4.5 16.5 12 9 19.5' },
		camera: {
			o: 'M4 8h3.2l1.6-2.5h6.4L16.8 8H20a.5.5 0 0 1 .5.5v10a.5.5 0 0 1-.5.5H4a.5.5 0 0 1-.5-.5v-10A.5.5 0 0 1 4 8zM12 17a3.8 3.8 0 1 0 0-7.6 3.8 3.8 0 0 0 0 7.6z'
		},
		settings: {
			o: 'M12 15.2a3.2 3.2 0 1 0 0-6.4 3.2 3.2 0 0 0 0 6.4zM10.2 3.5h3.6l.5 2.4 1.9.8 2.1-1.3 2.5 2.5-1.3 2.1.8 1.9 2.4.5v3.6l-2.4.5-.8 1.9 1.3 2.1-2.5 2.5-2.1-1.3-1.9.8-.5 2.4h-3.6l-.5-2.4-1.9-.8-2.1 1.3-2.5-2.5 1.3-2.1-.8-1.9-2.4-.5v-3.6l2.4-.5.8-1.9-1.3-2.1 2.5-2.5 2.1 1.3 1.9-.8z'
		},
		lock: {
			o: 'M6.5 10.5h11a1 1 0 0 1 1 1V19a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1v-7.5a1 1 0 0 1 1-1zM8.5 10.5V8a3.5 3.5 0 0 1 7 0v2.5'
		},
		image: {
			o: `${SQUARE}M3.5 16l5-4.5 4 3.5 3-2.5 5 4M9 9.2h.01`,
			w: 1.75
		},
		people: {
			o: 'M9 11a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7zM2.5 20a6.5 6.5 0 0 1 13 0M16.5 4.4a3.5 3.5 0 0 1 0 6.2M18 13.7a6.5 6.5 0 0 1 3.5 6.3'
		},
		compose: {
			o: 'M11 4.5H7a3 3 0 0 0-3 3V17a3 3 0 0 0 3 3h9.5a3 3 0 0 0 3-3v-4M18.2 3.8a1.9 1.9 0 0 1 2.7 2.7L12.4 15l-3.6.9.9-3.6z'
		},
		mic: {
			o: 'M12 14.5a3.2 3.2 0 0 0 3.2-3.2V6.7a3.2 3.2 0 0 0-6.4 0v4.6a3.2 3.2 0 0 0 3.2 3.2zM6 11.3a6 6 0 0 0 12 0M12 17.3v3.2M9 20.5h6'
		},
		paperclip: {
			o: 'M19.5 11.5l-7.2 7.2a4.6 4.6 0 0 1-6.5-6.5l7.5-7.5a3.1 3.1 0 0 1 4.4 4.4l-7.5 7.5a1.5 1.5 0 0 1-2.2-2.2l6.8-6.8'
		},
		up: { o: 'M6 15l6-6 6 6', w: 2.25 },
		down: { o: 'M6 9l6 6 6-6', w: 2.25 }
	};
</script>

<script lang="ts">
	// The link or button that holds the icon names it, so the icon is hidden from assistive
	// technology. `filled` is the active or liked form.
	let {
		name,
		filled = false,
		size = 24
	}: { name: IconName; filled?: boolean; size?: number } = $props();

	const shape = $derived(ICONS[name]);
</script>

<svg
	class="icon"
	class:bold={filled && !shape.f}
	viewBox="0 0 24 24"
	width={size}
	height={size}
	aria-hidden="true"
	focusable="false"
	style:--w={shape.w}
>
	{#if filled && shape.f}
		<path class="solid" class:bare={shape.bare} d={shape.f} fill-rule="evenodd" />
	{:else}
		<path d={shape.o} />
	{/if}
	{#if shape.s}<path d={shape.s} />{/if}
</svg>

<style>
	.icon {
		flex: none;
		fill: none;
		stroke: currentColor;
		stroke-width: var(--w, 1.75);
		stroke-linecap: round;
		stroke-linejoin: round;
	}
	.bold {
		stroke-width: 2.5;
	}
	.solid {
		fill: currentColor;
	}
	.bare {
		stroke: none;
	}
</style>
