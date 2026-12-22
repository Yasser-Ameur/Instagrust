// Opens a page in headless Firefox over WebDriver BiDi, without geckodriver, and prints the text
// of its #output element once it holds the end marker: the wasm-bindgen-test-runner page in
// interactive mode (NO_HEADLESS=1), or index.html of this folder.
//
//   node drive_firefox.mjs <url> [marker] [timeout_s]
//
// Firefox starts with -no-remote and a new empty profile in a temporary folder, so a Firefox the
// user has open is neither reused nor touched; the session ends with browser.close and the
// profile folder is deleted.
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [url, marker = 'test result:', timeoutS = '600'] = process.argv.slice(2);
const firefox = process.env.FIREFOX || 'C:/Program Files/Mozilla Firefox/firefox.exe';
const port = 9333 + Math.floor(Math.random() * 500);
const profile = mkdtempSync(join(tmpdir(), 'sn-mls-ff-'));

const child = spawn(
	firefox,
	['-headless', '-no-remote', '-profile', profile, '--remote-debugging-port', String(port)],
	{ stdio: ['ignore', 'ignore', 'pipe'] }
);
child.stderr.on('data', () => {});

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function connect() {
	for (let i = 0; i < 60; i++) {
		try {
			const ws = new WebSocket(`ws://127.0.0.1:${port}/session`);
			await new Promise((resolve, reject) => {
				ws.onopen = resolve;
				ws.onerror = reject;
			});
			return ws;
		} catch {
			await sleep(500);
		}
	}
	throw new Error('Firefox did not open its WebDriver BiDi port');
}

let ws;
let exitCode = 1;
try {
	ws = await connect();
	let next = 1;
	const pending = new Map();
	const consoleLines = [];
	ws.onmessage = (event) => {
		const msg = JSON.parse(event.data);
		if (msg.method === 'log.entryAdded') consoleLines.push(msg.params.text);
		if (msg.id && pending.has(msg.id)) {
			pending.get(msg.id)(msg);
			pending.delete(msg.id);
		}
	};
	const send = (method, params) =>
		new Promise((resolve, reject) => {
			const id = next++;
			pending.set(id, (msg) => (msg.type === 'error' ? reject(new Error(`${method}: ${msg.message}`)) : resolve(msg.result)));
			ws.send(JSON.stringify({ id, method, params }));
		});
	const session = await send('session.new', { capabilities: {} });
	await send('session.subscribe', { events: ['log.entryAdded'] });
	const tree = await send('browsingContext.getTree', {});
	const context = tree.contexts[0].context;
	await send('browsingContext.navigate', { context, url, wait: 'complete' });
	const evaluate = async (expression) =>
		(await send('script.evaluate', { expression, target: { context }, awaitPromise: false })).result.value;
	const deadline = Date.now() + Number(timeoutS) * 1000;
	let text = '';
	while (Date.now() < deadline) {
		text = (await evaluate("document.getElementById('output')?.textContent || ''")) ?? '';
		if (text.includes(marker)) {
			exitCode = 0;
			break;
		}
		await sleep(500);
	}
	console.log(`browser: firefox ${session.capabilities.browserVersion}`);
	console.log(await evaluate('navigator.userAgent'));
	console.log(text);
	for (const line of consoleLines) console.log(`console: ${line}`);
	if (exitCode !== 0) console.log(`page error: no "${marker}" within ${timeoutS} s`);
	await send('browser.close', {}).catch(() => {});
} catch (e) {
	console.log(`page error: ${e.message}`);
} finally {
	ws?.close();
	await sleep(1500);
	if (child.exitCode === null) child.kill();
	await sleep(500);
	try {
		rmSync(profile, { recursive: true, force: true });
	} catch {
		// Firefox may still hold a file for a moment; the folder is in the temporary directory.
	}
}
process.exit(exitCode);
