// npm run bench:mls: runs the sn-mls wasm benchmark in headless Chrome, then headless Firefox,
// through wasm-bindgen-test-runner. A browser whose driver is not on PATH is reported as SKIPPED.
import { existsSync } from 'node:fs';
import { REPO_ROOT, findOnPath, missingToolMessage, run, toolPath } from './wasm-tools.mjs';

const runner = toolPath(REPO_ROOT, 'wasm-bindgen-test-runner');
if (!existsSync(runner)) {
	console.error(missingToolMessage(runner));
	process.exit(1);
}

const browsers = [
	{ name: 'Chrome', driver: 'chromedriver', env: 'CHROMEDRIVER' },
	{ name: 'Firefox', driver: 'geckodriver', env: 'GECKODRIVER' }
];

let ran = 0;
for (const browser of browsers) {
	const driver = findOnPath(browser.driver);
	if (driver === null) {
		console.log(`SKIPPED ${browser.name}: ${browser.driver} is not on PATH`);
		continue;
	}
	// The runner picks the browser from the driver variable it finds, so only one is set per run.
	/** @type {Record<string, string | undefined>} */
	const env = { ...process.env, CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER: runner };
	for (const other of browsers) delete env[other.env];
	env[browser.env] = driver;
	console.log(`sn-mls wasm bench in headless ${browser.name}`);
	run(
		'cargo',
		[
			'test',
			'-p',
			'sn-mls',
			'--target',
			'wasm32-unknown-unknown',
			'--release',
			'--test',
			'wasm_bench',
			'--',
			'--nocapture'
		],
		env
	);
	ran += 1;
}

if (ran === 0) {
	console.error('no browser driver found: put chromedriver or geckodriver on PATH');
	process.exit(1);
}
