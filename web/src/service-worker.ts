/// <reference types="@sveltejs/kit" />
/// <reference no-default-lib="true"/>
/// <reference lib="esnext" />
/// <reference lib="webworker" />

// Precaches the app shell so the app opens offline (PRD section 6). Media and the API always go to
// the network; this worker never stores them. The handlers are in #lib/sw/worker.ts.

import { assets, immutable } from '$app/manifest';
import { version } from '$app/env';
import { startWorker, type WorkerScope } from '#lib/sw/worker.ts';

// Manifest paths are relative to the base path, which is the site root here.
const absolute = ({ path }: { path: string }) => '/' + path.replace(/^\//, '');

startWorker(self as unknown as WorkerScope, {
	version,
	build: immutable.map(absolute),
	files: assets.map(absolute)
});
