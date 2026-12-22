// node --test scripts/count-crates.test.mjs
//
// Runs count-crates.mjs the way CI does, with `cargo metadata` on stdin, against the workspace
// in count-crates-fixture/, whose package `app` has one edge of every kind.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./count-crates.mjs', import.meta.url));
const fixture = fileURLToPath(new URL('./count-crates-fixture/', import.meta.url));

function run(command, args, input) {
  const result = spawnSync(command, args, { cwd: fixture, input, encoding: 'utf8' });
  assert.equal(result.status, 0, `${command} ${args.join(' ')} failed: ${result.stderr}`);
  return result.stdout;
}

const metadata = () => run('cargo', ['metadata', '--locked', '--offline', '--format-version', '1']);

test('counts what the production build of the package compiles', () => {
  const count = run(process.execPath, [script, 'app', '--all'], metadata()).trim();
  // Counted: app; outside, a package that is no member of the workspace; norm, a normal dependency; feat, optional and on by default; bld, a build
  // dependency; normbld, a build dependency of norm; pm, a proc macro, and pmdep, its dependency;
  // lin, a dependency for Linux only; sse, a dependency for a target feature and the target's
  // empty ABI. Not counted: avx (a target feature the target lacks), opt (optional, never on), phantom (named only
  // by a weak feature), win (for Windows only), winbld (a build dependency for a Windows build
  // host only, while production builds on Linux), devdep (a dev dependency) and devonly (on only
  // through the dev dependency's feature of norm). The figure must not depend on the machine
  // that runs the test.
  assert.equal(count, '10');
});

test('counts the packages outside the workspace only, unless asked for all', () => {
  // The budget is a supply chain limit: the workspace's own crates are not counted, and `outside`
  // is the one package of the closure that is no member.
  assert.equal(run(process.execPath, [script, 'app'], metadata()).trim(), '1');
});

test('refuses an option it does not know', () => {
  const result = spawnSync(process.execPath, [script, 'app', '--every'], {
    input: metadata(),
    encoding: 'utf8',
  });
  assert.equal(result.status, 2, result.stderr);
});
