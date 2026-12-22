// The work normalizePhoto keeps off the main thread: the completeness walk of a file before it is
// decoded, answered { whole }, and the decode, scale and encode of one photo, answered { blob },
// null when it cannot decode at a size here. The content security policy has no worker-src, so
// script-src 'self' applies and this same origin module worker is allowed (DESIGN 4.6).
import { encodeAt, type EncodeTools } from './encode.ts';
import { wholeNow, type WholeKind } from './whole.ts';

export type WorkRequest = { file: Blob; width: number; height: number };
export type CheckRequest = { check: WholeKind; file: Blob };

// The handler, apart from the worker's message plumbing so it can be tested with stand in tools.
export async function normalizeInWorker(
	request: CheckRequest,
	tools?: EncodeTools
): Promise<{ whole: boolean }>;
export async function normalizeInWorker(
	request: WorkRequest,
	tools?: EncodeTools
): Promise<{ blob: Blob | null }>;
export async function normalizeInWorker(
	request: WorkRequest | CheckRequest,
	tools?: EncodeTools
): Promise<{ whole: boolean } | { blob: Blob | null }> {
	if ('check' in request)
		return { whole: wholeNow(new Uint8Array(await request.file.arrayBuffer()), request.check) };
	try {
		return { blob: await encodeAt(request.file, request.width, request.height, tools) };
	} catch {
		// The page then does the work itself.
		return { blob: null };
	}
}

type Scope = {
	addEventListener(
		type: 'message',
		listener: (e: MessageEvent<WorkRequest | CheckRequest>) => void
	): void;
	postMessage(message: unknown): void;
};

// Only inside a worker: importing this module elsewhere (a test) registers nothing.
const WorkerScope = (globalThis as { WorkerGlobalScope?: new () => unknown }).WorkerGlobalScope;
if (WorkerScope && globalThis instanceof WorkerScope) {
	const scope = self as unknown as Scope;
	scope.addEventListener('message', async (e) => {
		const request = e.data;
		scope.postMessage(
			'check' in request ? await normalizeInWorker(request) : await normalizeInWorker(request)
		);
	});
}
