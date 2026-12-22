// Runs the build checks on the production folder web/build that npm run build wrote. Skipped when
// the folder is absent, as in a plain test run before any build; CI runs it after the build
// with SN_REQUIRE_BUILD=1, which makes a missing folder a failure.
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { describeBuild } from './build_checks.ts';

const out = fileURLToPath(new URL('../build', import.meta.url));
const present = existsSync(join(out, 'index.html'));

if (process.env.SN_REQUIRE_BUILD === '1')
	describe('the production build', () => {
		it('exists in web/build', () => expect(present, out).toBe(true));
	});
// A skipped file prints nothing, so this test says why the checks below did not run.
it('says when the production build checks are skipped', () => {
	if (!present)
		process.stderr.write(
			`SKIPPED: ${out} has no build, so 7 build checks did not run. Run npm run build first.`
		);
});
describe.skipIf(!present)('web/build', () => describeBuild('the production build', () => out));
