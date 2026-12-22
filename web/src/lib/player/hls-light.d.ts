// The light build of hls.js (no subtitles, alternate audio, DRM or CMCD, which no stream here
// carries) ships without its own declaration; its interface is the full build's.
declare module 'hls.js/light' {
	export * from 'hls.js';
	export { default } from 'hls.js';
}
