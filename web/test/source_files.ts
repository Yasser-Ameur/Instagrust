import { readdirSync } from 'node:fs';

// The source files of the app under `dir`, tests left out, as URLs.
export function walk(dir: URL, found: URL[] = []): URL[] {
	for (const entry of readdirSync(dir, { withFileTypes: true })) {
		const next = new URL(entry.name + (entry.isDirectory() ? '/' : ''), dir);
		if (entry.isDirectory()) walk(next, found);
		else if (/\.(ts|svelte)$/.test(entry.name) && !/\.test\.ts$/.test(entry.name)) found.push(next);
	}
	return found;
}
