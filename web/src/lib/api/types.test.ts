import { readFileSync } from 'node:fs';
import { describe, expect, expectTypeOf, it } from 'vitest';
import type { Relationship } from './types.ts';

// The relationship of a profile holds what the server sends, sn-graph's RelationshipView, read from
// the server's own source, and no field it never sends.
const fieldsOf = (body: string, pattern: RegExp) => [...body.matchAll(pattern)].map((m) => m[1]);

describe('Relationship', () => {
	it("has exactly the fields of the server's RelationshipView", () => {
		const rust = readFileSync(
			new URL('../../../../crates/sn-graph/src/routes.rs', import.meta.url),
			'utf8'
		);
		const server = /struct RelationshipView \{([^}]*)\}/.exec(rust)?.[1] ?? '';
		const ts = readFileSync(new URL('./types.ts', import.meta.url), 'utf8');
		const client = /export type Relationship = \{([^}]*)\}/.exec(ts)?.[1] ?? '';
		const want = fieldsOf(server, /^\s*(?:pub\s+)?(\w+):/gm);
		expect(want.length).toBeGreaterThan(0);
		expect(fieldsOf(client, /^\s*(\w+):/gm).sort()).toEqual(want.sort());
		// Checked by the type checker (npm run check): the keys as the code sees them.
		expectTypeOf<keyof Relationship>().toEqualTypeOf<'following' | 'followed_by' | 'muting'>();
	});
});
