// A stand in for the conversation routes of snd (DESIGN 4.4.3, 4.10), in Node, beside the device
// routes of chat-fakes.ts. The user under test is the one `ChatServer` holds; every other user is a
// `Peer` that acts through the hub directly with its own fake MLS client. The hub keeps the rules
// the web code leans on: the epoch check of a commit, the application window, removal_pending,
// the dedup on (conversation, device, client_msg_id), welcomes and pending adds with their claims.
// It is a stand in: nothing here was run against the real server.
import { vi } from 'vitest';
import { keyPair, signRotation } from '#lib/identity/fake-mls.ts';
import { refusal, type Answer } from '#lib/identity/fake-server.ts';
import type { Directory, Envelope, WelcomeView } from '#lib/api/types.ts';
import { chatFakeModule, unwire, type ChatServer } from './chat-fakes.ts';
import { toBase64, type ChatClient, type Dev } from './mls.ts';

type State = 'requested' | 'accepted' | 'left' | 'declined' | 'removed';
type HubDevice = { user_id: string; device_id: string; added_at_seq: number; stale: boolean };
type Add = {
	conversation_id: string;
	device_id: string;
	user_id: string;
	readd: boolean;
	claimed_by: string | null;
	until: number;
};
type HubConv = {
	id: string;
	group_id: string;
	is_direct: boolean;
	admin: string | null;
	members: Map<string, State>;
	epoch: number;
	next_seq: number;
	devices: HubDevice[];
	removals: string[];
	messages: Envelope[];
	acked: Map<string, number>;
	dedup: Map<string, { seq: number; epoch: number }>;
};

export type Frame = Record<string, unknown>;

export class Peer {
	readonly deviceId: string;
	// Every device of this user; the first is the one that acts.
	devices: string[];
	client: ChatClient;
	identity = keyPair();
	identityKey: string;
	seq = 1;
	rotationDue = false;
	resetAt: string | null = null;
	prevKey: string | null = null;
	rotationSignature: string | null = null;
	constructor(
		readonly hub: ChatHub,
		readonly user: string,
		readonly name: string,
		deviceId: string
	) {
		this.deviceId = deviceId;
		this.devices = [deviceId];
		this.identityKey = toBase64(this.identity.public);
		this.client = chatFakeModule().MlsClient.create(keyPair().seed, user, deviceId);
	}
	// The identity is reset: a new key, the server's own word for it, no signature from the old one.
	reset(): void {
		this.identity = keyPair();
		this.identityKey = toBase64(this.identity.public);
		this.seq += 1;
		this.resetAt = new Date().toISOString();
		this.prevKey = null;
		this.rotationSignature = null;
	}
	// The identity is rotated: the old key signs the new one.
	rotate(): void {
		const old = this.identity;
		const next = keyPair();
		this.seq += 1;
		this.prevKey = toBase64(old.public);
		this.rotationSignature = toBase64(signRotation(old.seed, this.user, this.seq, next.public));
		this.identity = next;
		this.identityKey = toBase64(next.public);
	}
	get dev(): Dev {
		return { user_id: this.user, device_id: this.deviceId };
	}
	directory(): Directory {
		return {
			user_id: this.user,
			identity_key: this.identityKey,
			identity_seq: this.seq,
			prev_identity_key: this.prevKey,
			rotation_signature: this.rotationSignature,
			rotation_due: this.rotationDue,
			identity_reset_at: this.resetAt,
			devices: this.devices.map((id) => ({
				id,
				signature_key: 'AAAA',
				certificate: 'AA==',
				issued_at_ms: Date.now() - 1000,
				expires_at_ms: Date.now() + 86_400_000
			}))
		};
	}
	// Sends text into a conversation this peer is a member of.
	send(conversationId: string, text: string, id = hex()): Answer {
		return this.sendPlain(conversationId, { v: 1, type: 'text', id, ts: Date.now(), text }, id);
	}
	// Sends any plaintext body (a control message such as a group name) into a conversation.
	sendPlain(conversationId: string, body: Record<string, unknown>, id = hex()): Answer {
		const conv = this.hub.conv(conversationId);
		const plain = new TextEncoder().encode(JSON.stringify(body));
		const out = JSON.parse(this.client.encrypt(conv.group_id, plain)) as { mls_message: string };
		return this.hub.post(this.user, this.deviceId, conversationId, {
			device_id: this.deviceId,
			client_msg_id: id,
			mls_message: out.mls_message,
			declared: null,
			welcome: null
		});
	}
	// Commits and sends one change the client builds, and merges it when the server accepted it.
	commit(conversationId: string, build: (c: ChatClient, group: string) => string): Answer {
		const conv = this.hub.conv(conversationId);
		const out = JSON.parse(build(this.client, conv.group_id)) as {
			commit: string;
			welcome: string | null;
			added: Dev[];
			removed: Dev[];
		};
		const answer = this.hub.post(this.user, this.deviceId, conversationId, {
			device_id: this.deviceId,
			client_msg_id: hex(),
			mls_message: out.commit,
			declared: {
				adds: out.added.map((d) => d.device_id),
				removes: out.removed.map((d) => d.device_id)
			},
			welcome: out.welcome
		});
		if (answer.status === 201) this.client.merge_pending_commit(conv.group_id);
		else this.client.clear_pending_commit(conv.group_id);
		return answer;
	}
	// Processes what the hub holds for this peer in a conversation, in order.
	catchUp(conversationId: string, after = 0): void {
		const conv = this.hub.conv(conversationId);
		for (const env of conv.messages) {
			if (env.seq <= after || env.sender_device_id === this.deviceId) continue;
			if (!conv.devices.some((d) => d.device_id === this.deviceId && d.added_at_seq <= env.seq))
				continue;
			this.client.process(
				env.mls_message,
				JSON.stringify(env.declared?.adds ?? []),
				JSON.stringify(env.declared?.removes ?? []),
				JSON.stringify(this.hub.allDirectories()),
				JSON.stringify(this.hub.allPins()),
				BigInt(Date.now())
			);
		}
	}
}

export const hex = () =>
	Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) =>
		b.toString(16).padStart(2, '0')
	).join('');

export class ChatHub {
	readonly peers = new Map<string, Peer>();
	readonly convs = new Map<string, HubConv>();
	adds: Add[] = [];
	welcomes: (WelcomeView & {
		device_id: string;
		group_id?: string;
		epoch?: number;
		roster?: string[];
		added?: string[];
	})[] = [];
	// Changes a listed Welcome row, to stand for a server whose row disagrees with the group.
	tamper: ((row: Record<string, unknown>) => void) | null = null;
	requests: { method: string; path: string; body: unknown }[] = [];
	frames: Frame[] = [];
	denied = new Set<string>();
	// Users whose claim answers 200 with no package although their directory lists devices.
	emptyClaims = new Set<string>();
	// Faults: `lose` drops the request before the hub sees it, `drop` lets the hub act and then
	// fails the response, as a timeout does; `mangle` changes the first message of a page once.
	faults: {
		match: RegExp;
		times: number;
		mode: 'lose' | 'drop' | 'status' | 'stall';
		status?: number;
	}[] = [];
	private nextId = 5000;
	private nextWelcome = 1;
	// A bigint: past 2^53 a number step repeats ids, and two peers shared one device.
	private nextDevice = 9_100_000_000_000_000n;

	constructor(readonly server: ChatServer) {}

	get me(): string {
		return this.server.user;
	}
	get myDevice(): string {
		return this.server.sessionDevice!;
	}

	addPeer(user: string, name: string): Peer {
		const peer = new Peer(this, user, name, String(this.nextDevice++));
		this.peers.set(user, peer);
		return peer;
	}

	conv(id: string): HubConv {
		const c = this.convs.get(id);
		if (!c) throw new Error(`no conversation ${id}`);
		return c;
	}

	allDirectories(): Directory[] {
		const own = this.server.directory(this.me);
		return [
			...(own.status === 200 ? [own.body as Directory] : []),
			...[...this.peers.values()].map((p) => p.directory())
		];
	}
	allPins(): Record<string, { identity_key: string; seq: number }> {
		return Object.fromEntries(
			this.allDirectories().map((d) => [
				d.user_id,
				{ identity_key: d.identity_key, seq: d.identity_seq }
			])
		);
	}

	brief(user: string) {
		const peer = this.peers.get(user);
		return {
			id: user,
			username: peer ? peer.name.toLowerCase() : 'me',
			display_name: peer ? peer.name : 'Me',
			avatar: null,
			is_private: false
		};
	}

	view(c: HubConv) {
		return {
			id: c.id,
			group_id: c.group_id,
			is_direct: c.is_direct,
			admin_user_id: c.admin,
			members: [...c.members].map(([user, state]) => ({ user: this.brief(user), state })),
			my_state: c.members.get(this.me),
			epoch: c.epoch,
			last_seq: c.next_seq - 1,
			my_acked_seq: c.acked.get(this.myDevice) ?? null,
			pending_removals: c.removals
		};
	}

	private push(frame: Frame): void {
		this.frames.push(frame);
		this.onFrame?.(frame);
	}
	onFrame: ((frame: Frame) => void) | null = null;
	// Runs once, just before the hub looks at the next commit of the user under test.
	beforeCommit: (() => void) | null = null;

	// A conversation a peer starts with the user under test: the peer's group, its first commit
	// adding the user's device, and the Welcome waiting for that device.
	peerStartsDirect(peer: Peer, to = this.me): string {
		const group = peer.client.create_group();
		const conv = this.make(peer.user, [to], group, true, peer.deviceId);
		const added = this.devicesOf(to);
		const answer = peer.commit(conv.id, (c, g) =>
			c.add_devices(
				g,
				JSON.stringify(added.map((d) => ({ ...d, key_package: 'kp' }))),
				JSON.stringify(this.allDirectories()),
				JSON.stringify(this.allPins()),
				BigInt(Date.now())
			)
		);
		if (answer.status !== 201) throw new Error(`the peer's commit was refused: ${answer.status}`);
		return conv.id;
	}

	devicesOf(user: string): Dev[] {
		if (user === this.me)
			return this.server.devices
				.filter((d) => d.state === 'active')
				.map((d) => ({ user_id: user, device_id: d.id }));
		const p = this.peers.get(user);
		return p ? p.devices.map((device_id) => ({ user_id: user, device_id })) : [];
	}

	private make(
		creator: string,
		others: string[],
		group: string,
		direct: boolean,
		creatorDevice: string,
		id = String(this.nextId++)
	): HubConv {
		const conv: HubConv = {
			id,
			group_id: group,
			is_direct: direct,
			admin: direct ? null : creator,
			members: new Map([
				[creator, 'accepted'],
				...others.map((o) => [o, 'requested'] as [string, State])
			]),
			epoch: 0,
			next_seq: 1,
			devices: [{ user_id: creator, device_id: creatorDevice, added_at_seq: 1, stale: false }],
			removals: [],
			messages: [],
			acked: new Map(),
			dedup: new Map()
		};
		this.convs.set(id, conv);
		for (const o of others)
			for (const d of this.devicesOf(o))
				this.adds.push({
					conversation_id: id,
					device_id: d.device_id,
					user_id: o,
					readd: false,
					claimed_by: creatorDevice,
					until: Date.now() + 600_000
				});
		return conv;
	}

	// A new device of a peer is certified: pending adds in every conversation it belongs to.
	certifyPeerDevice(peer: Peer, deviceId = peer.deviceId): void {
		if (!peer.devices.includes(deviceId)) peer.devices.push(deviceId);
		for (const c of this.convs.values()) {
			if (!c.members.has(peer.user)) continue;
			this.adds.push({
				conversation_id: c.id,
				device_id: deviceId,
				user_id: peer.user,
				readd: false,
				claimed_by: null,
				until: 0
			});
			this.push({
				t: 'pending_add',
				conversation_id: c.id,
				device_id: deviceId,
				user_id: peer.user,
				readd: false
			});
		}
	}

	// A device of the user under test or a peer was revoked: pending removals everywhere.
	revokeDevice(deviceId: string): void {
		for (const c of this.convs.values()) {
			if (!c.devices.some((d) => d.device_id === deviceId)) continue;
			c.removals.push(deviceId);
			this.push({ t: 'pending_removal', conversation_id: c.id, device_ids: [deviceId] });
		}
	}

	// The shared body of a send, for the user under test and for peers.
	post(user: string, device: string, cid: string, body: Record<string, unknown>): Answer {
		const c = this.convs.get(cid);
		if (!c || !c.members.has(user)) return refusal(404, 'not_found');
		const leaf = c.devices.find((d) => d.device_id === device);
		if (!leaf || leaf.stale) return refusal(404, 'not_found');
		const wire = unwire(body.mls_message as string) as { k: string; g: string; e: number };
		if (this.beforeCommit && wire.k === 'commit' && user === this.me) {
			const hook = this.beforeCommit;
			this.beforeCommit = null;
			hook();
		}
		if (wire.g !== c.group_id) return refusal(422, 'validation_failed');
		const type = wire.k === 'app' ? 'application' : wire.k === 'commit' ? 'commit' : 'proposal';
		if (type !== 'application' && wire.e !== c.epoch) return refusal(409, 'epoch_conflict');
		if (type === 'application') {
			if (wire.e > c.epoch || wire.e < c.epoch - 2) return refusal(409, 'epoch_conflict');
			if (c.removals.length)
				return refusal(409, 'removal_pending', { pending_removals: c.removals });
		}
		const key = `${device}:${body.client_msg_id as string}`;
		const seen = c.dedup.get(key);
		if (seen) return { status: 200, body: seen };
		const declared = body.declared as { adds: string[]; removes: string[] } | null;
		const seq = c.next_seq;
		if (type === 'commit') {
			for (const add of declared?.adds ?? []) {
				const p = this.adds.find((a) => a.conversation_id === cid && a.device_id === add);
				if (!p || p.claimed_by !== device || p.until < Date.now())
					return refusal(403, 'forbidden', { reason: 'no held pending add' });
			}
			if ((declared?.adds.length ?? 0) > 0 && !body.welcome)
				return refusal(422, 'validation_failed');
		}
		c.next_seq += 1;
		if (type === 'commit') {
			c.epoch += 1;
			const fresh: (typeof this.welcomes)[number][] = [];
			for (const add of declared?.adds ?? []) {
				const p = this.adds.find((a) => a.conversation_id === cid && a.device_id === add)!;
				c.devices = c.devices.filter((d) => d.device_id !== add);
				c.devices.push({ user_id: p.user_id, device_id: add, added_at_seq: seq + 1, stale: false });
				this.adds = this.adds.filter((a) => a !== p);
				const w = {
					id: String(this.nextWelcome++),
					conversation_id: cid,
					commit_seq: seq,
					welcome: body.welcome as string,
					device_id: add
				};
				this.welcomes.push(w);
				fresh.push(w);
			}
			for (const rm of declared?.removes ?? []) {
				if (!(declared?.adds ?? []).includes(rm))
					c.devices = c.devices.filter((d) => d.device_id !== rm);
				c.removals = c.removals.filter((r) => r !== rm);
			} // The row is written from the group as the commit leaves it, never from the request.
			for (const w of fresh) {
				w.group_id = c.group_id;
				w.epoch = c.epoch;
				w.roster = c.devices.map((d) => d.device_id).sort();
				w.added = [...(declared?.adds ?? [])].sort();
				if (w.device_id === this.myDevice) this.push({ t: 'welcome', welcome: view(w) });
			}
		}
		const env: Envelope = {
			conversation_id: cid,
			seq,
			sender_device_id: device,
			content_type: type,
			epoch: wire.e,
			mls_message: body.mls_message as string,
			declared: declared ?? null,
			created_at: new Date().toISOString()
		};
		c.messages.push(env);
		const out = { seq, epoch: wire.e };
		c.dedup.set(key, out);
		if (c.devices.some((d) => d.device_id === this.myDevice && d.added_at_seq <= seq))
			this.push({ t: 'msg', envelope: env });
		return { status: 201, body: out };
	}

	install(): void {
		const prior = globalThis.fetch;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			const method = init?.method ?? 'GET';
			const full = input.replace(/^\/api\/v1/, '');
			const [path, query = ''] = full.split('?');
			const mine =
				path.startsWith('/conversations') ||
				/^\/devices\/\d+\/(welcomes|pending-adds)/.test(path) ||
				/^\/users\/\d+\/key-packages\/claim$/.test(path) ||
				(/^\/users\/(\d+)\/devices$/.test(path) &&
					this.peers.has(path.match(/^\/users\/(\d+)\/devices$/)![1]));
			if (!mine) return prior(input, init);
			const body = typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
			this.requests.push({ method, path: full, body });
			const fault = this.faults.find((f) => f.times > 0 && f.match.test(`${method} ${full}`));
			if (fault) {
				fault.times -= 1;
				if (fault.mode === 'lose') throw new TypeError('Failed to fetch');
				// A request that gets no answer until the test lets it go, or the caller's signal ends it.
				if (fault.mode === 'stall')
					await new Promise<void>((_, reject) => {
						this.stalled.push(() => reject(new TypeError('Failed to fetch')));
						init?.signal?.addEventListener(
							'abort',
							() => reject(new DOMException('aborted', 'AbortError')),
							{ once: true }
						);
					});
				if (fault.mode === 'status')
					return new Response(JSON.stringify({ error: { code: 'unavailable', message: 'x' } }), {
						status: fault.status ?? 503
					});
			}
			// The time a request takes on a network, so a request of one tab is under way while
			// another tab goes on.
			if (this.delayMs) await new Promise((r) => setTimeout(r, this.delayMs));
			const a = this.route(method, path, new URLSearchParams(query), body);
			if (fault?.mode === 'drop') throw new TypeError('Failed to fetch');
			return new Response(
				a.status === 204 || a.body === undefined ? null : JSON.stringify(a.body),
				{
					status: a.status,
					headers: { 'Content-Type': 'application/json' }
				}
			);
		});
	}

	count(method: string, pattern: RegExp): number {
		return this.requests.filter((r) => r.method === method && pattern.test(r.path)).length;
	}

	private route(
		method: string,
		path: string,
		query: URLSearchParams,
		body: Record<string, unknown> | undefined
	): Answer {
		let m: RegExpMatchArray | null;
		if (method === 'GET' && (m = path.match(/^\/users\/(\d+)\/devices$/)))
			return { status: 200, body: this.peers.get(m[1])!.directory() };
		if (method === 'POST' && (m = path.match(/^\/users\/(\d+)\/key-packages\/claim$/))) {
			const peer = this.peers.get(m[1]);
			// The real server answers one 404 for every claim it will not serve, a user with no
			// listed device among them (CLAIM_GATE_SQL).
			if (!peer || this.denied.has(m[1]) || peer.devices.length === 0)
				return refusal(404, 'not_found');
			return {
				status: 200,
				body: {
					directory: peer.directory(),
					packages: this.emptyClaims.has(m[1])
						? []
						: peer.devices.map((device_id) => ({ device_id, key_package: 'kp' }))
				}
			};
		}
		if (method === 'GET' && path === '/conversations') {
			const items = [...this.convs.values()]
				.filter((c) => ['requested', 'accepted'].includes(c.members.get(this.me) ?? ''))
				.sort((a, b) => Number(b.id) - Number(a.id))
				.map((c) => this.view(c));
			return { status: 200, body: { items, next_cursor: null } };
		}
		if (method === 'POST' && path === '/conversations') return this.create(body!);
		if ((m = path.match(/^\/conversations\/(\d+)(\/.*)?$/))) {
			const c = this.convs.get(m[1]);
			if (!c) return refusal(404, 'not_found');
			return this.conversationRoute(c, method, m[2] ?? '', query, body);
		}
		if (method === 'GET' && (m = path.match(/^\/devices\/(\d+)\/welcomes$/)))
			return {
				status: 200,
				body: this.welcomes
					.filter((w) => w.device_id === m![1])
					.map((w) => {
						const row: Record<string, unknown> = {
							...view(w),
							group_id: w.group_id,
							epoch: w.epoch,
							roster: w.roster,
							added: w.added
						};
						this.tamper?.(row);
						return row;
					})
			};
		if (method === 'DELETE' && (m = path.match(/^\/devices\/(\d+)\/welcomes\/(\d+)$/))) {
			this.welcomes = this.welcomes.filter((w) => w.id !== m![2]);
			return { status: 204 };
		}
		if (method === 'GET' && (m = path.match(/^\/devices\/(\d+)\/pending-adds$/)))
			return {
				status: 200,
				body: this.adds
					.filter((a) => {
						const conv = this.convs.get(a.conversation_id)!;
						return conv.devices.some((d) => d.device_id === m![1] && !d.stale);
					})
					.map(({ until: _until, ...a }) => a)
			};
		return refusal(404, 'not_found');
	}

	private create(body: Record<string, unknown>): Answer {
		const others = body.member_user_ids as string[];
		const direct = body.is_direct as boolean;
		if (direct) {
			const found = [...this.convs.values()].find(
				(c) => c.is_direct && c.members.has(others[0]) && c.members.has(this.me)
			);
			if (found) {
				const state = found.members.get(this.me)!;
				return refusal(
					409,
					'conflict',
					state === 'requested' || state === 'accepted'
						? { conversation: this.view(found) }
						: { conversation_id: found.id, my_state: state }
				);
			}
		}
		const conv = this.make(
			this.me,
			others,
			body.group_id as string,
			direct,
			body.device_id as string
		);
		return { status: 201, body: this.view(conv) };
	}

	private conversationRoute(
		c: HubConv,
		method: string,
		sub: string,
		query: URLSearchParams,
		body: Record<string, unknown> | undefined
	): Answer {
		const mine = c.members.get(this.me);
		let m: RegExpMatchArray | null;
		if (method === 'GET' && sub === '')
			return ['requested', 'accepted'].includes(mine ?? '')
				? { status: 200, body: this.view(c) }
				: refusal(404, 'not_found');
		if (method === 'POST' && sub === '/messages')
			return this.post(this.me, body!.device_id as string, c.id, body!);
		if (method === 'GET' && sub === '/messages') {
			const after = Number(query.get('after_seq') ?? 0);
			const limit = Number(query.get('limit') ?? 200);
			const mineFrom =
				c.devices.find((d) => d.device_id === query.get('device_id'))?.added_at_seq ?? 0;
			const items = c.messages.filter((e) => e.seq > after && e.seq >= mineFrom).slice(0, limit);
			return {
				status: 200,
				body: {
					items: this.mangle(items).map(this.tamperEnvelope ?? ((e) => e)),
					last_seq: c.next_seq - 1,
					gap: this.gap
				}
			};
		}
		if (method === 'POST' && sub === '/ack') {
			if ((body!.seq as number) > c.next_seq - 1) return refusal(422, 'validation_failed');
			c.acked.set(body!.device_id as string, body!.seq as number);
			return { status: 204 };
		}
		if (method === 'POST' && sub === '/accept') {
			c.members.set(this.me, 'accepted');
			return { status: 204 };
		}
		if (method === 'POST' && sub === '/decline') {
			c.members.set(this.me, 'declined');
			return { status: 204 };
		}
		if (method === 'POST' && sub === '/leave') {
			this.leaves(c, this.me);
			return { status: 204 };
		}
		if (method === 'POST' && sub === '/members') return this.addMembers(c, body!);
		if (method === 'POST' && (m = sub.match(/^\/members\/(\d+)\/remove$/))) {
			if (c.admin !== this.me) return refusal(403, 'forbidden');
			if (!['accepted', 'requested'].includes(c.members.get(m[1]) ?? ''))
				return refusal(404, 'not_found');
			c.members.set(m[1], 'removed');
			this.withdraw(c, m[1]);
			return { status: 204 };
		}
		if (method === 'POST' && sub === '/reopen') {
			if (!c.is_direct) return this.reopenGroup(c, body!);
			if (c.members.get(this.me) === 'accepted' || c.members.get(this.me) === 'requested')
				if ([...c.members.values()].every((s) => s === 'accepted' || s === 'requested'))
					return refusal(409, 'conflict');
			const other = [...c.members.keys()].find((u) => u !== this.me)!;
			if (c.members.get(other) === 'declined') return refusal(404, 'not_found');
			if (body!.group_id === c.group_id) return refusal(422, 'validation_failed');
			c.group_id = body!.group_id as string;
			c.epoch = 0;
			c.devices = [
				{
					user_id: this.me,
					device_id: body!.device_id as string,
					added_at_seq: c.next_seq,
					stale: false
				}
			];
			c.removals = [];
			this.adds = this.adds.filter((a) => a.conversation_id !== c.id);
			c.members.set(this.me, 'accepted');
			c.members.set(other, 'requested');
			for (const d of this.devicesOf(other))
				this.adds.push({
					conversation_id: c.id,
					device_id: d.device_id,
					user_id: other,
					readd: false,
					claimed_by: body!.device_id as string,
					until: Date.now() + 600_000
				});
			return { status: 200, body: this.view(c) };
		}
		if (method === 'POST' && (m = sub.match(/^\/pending-adds\/(\d+)\/claim$/))) {
			const add = this.adds.find((a) => a.conversation_id === c.id && a.device_id === m![1]);
			if (!add) return refusal(404, 'not_found');
			const by = body!.claimer_device_id as string;
			if (add.claimed_by && add.claimed_by !== by && add.until > Date.now())
				return refusal(409, 'conflict');
			add.claimed_by = by;
			add.until = Date.now() + 60_000;
			const peer = this.peers.get(add.user_id);
			const directory = peer
				? peer.directory()
				: (this.server.directory(this.me).body as Directory);
			return { status: 200, body: { directory, key_package: 'kp', readd: add.readd } };
		}
		if (method === 'POST' && sub === '/rejoin') {
			const leaf = c.devices.find((d) => d.device_id === body!.device_id);
			if (!leaf) return refusal(404, 'not_found');
			leaf.stale = true;
			c.removals = c.removals.filter((r) => r !== leaf.device_id);
			this.adds.push({
				conversation_id: c.id,
				device_id: leaf.device_id,
				user_id: this.me,
				readd: true,
				claimed_by: null,
				until: 0
			});
			return { status: 202 };
		}
		return refusal(404, 'not_found');
	}

	// A member leaves: their devices become pending removals, and the admin passes to the member
	// who joined first and is still accepted (DESIGN 4.10.6).
	leaves(c: HubConv, user: string): void {
		c.members.set(user, 'left');
		this.withdraw(c, user);
		if (c.admin === user)
			c.admin = [...c.members].find(([, state]) => state === 'accepted')?.[0] ?? null;
	}

	private withdraw(c: HubConv, user: string): void {
		const ids = c.devices.filter((d) => d.user_id === user).map((d) => d.device_id);
		if (ids.length === 0) return;
		c.removals.push(...ids);
		this.push({ t: 'pending_removal', conversation_id: c.id, device_ids: ids });
	}

	// Members added to a group: requested, with a pending add for each of their devices, claimed by
	// the adding device. A group holds 64 members at most.
	private addMembers(c: HubConv, body: Record<string, unknown>): Answer {
		if (c.members.get(this.me) !== 'accepted') return refusal(404, 'not_found');
		const live = (s?: State) => s === 'accepted' || s === 'requested';
		const fresh = (body.user_ids as string[]).filter((u) => !live(c.members.get(u)));
		if ([...c.members.values()].filter(live).length + fresh.length > 64)
			return refusal(409, 'conflict');
		for (const user of fresh) {
			c.members.set(user, 'requested');
			for (const d of this.devicesOf(user))
				this.adds.push({
					conversation_id: c.id,
					device_id: d.device_id,
					user_id: user,
					readd: false,
					claimed_by: body.device_id as string,
					until: Date.now() + 600_000
				});
		}
		return { status: 204 };
	}

	// Group recovery: the admin only, the same id and members, a new group at epoch 0, and an add
	// pre-claimed for the caller for every other device of every member.
	private reopenGroup(c: HubConv, body: Record<string, unknown>): Answer {
		if (c.admin !== this.me) return refusal(404, 'not_found');
		if (body.group_id === c.group_id) return refusal(422, 'validation_failed');
		c.group_id = body.group_id as string;
		c.epoch = 0;
		c.devices = [
			{
				user_id: this.me,
				device_id: body.device_id as string,
				added_at_seq: c.next_seq,
				stale: false
			}
		];
		c.removals = [];
		this.adds = this.adds.filter((a) => a.conversation_id !== c.id);
		for (const [user, state] of c.members) {
			if (state !== 'accepted' && state !== 'requested') continue;
			for (const d of this.devicesOf(user)) {
				if (d.device_id === body.device_id) continue;
				this.adds.push({
					conversation_id: c.id,
					device_id: d.device_id,
					user_id: user,
					readd: false,
					claimed_by: body.device_id as string,
					until: Date.now() + 600_000
				});
			}
		}
		this.push({ t: 'conversation', conversation: this.view(c) });
		return { status: 200, body: this.view(c) };
	}

	gap: { from: number; to: number } | null = null;
	// Changes every envelope of a page, as a server that writes the envelope's fields itself may.
	// The requests a `stall` fault holds, and the way to end them all as a lost connection does.
	stalled: (() => void)[] = [];
	// Milliseconds every request takes before the server answers it.
	delayMs = 0;
	release(): void {
		for (const end of this.stalled.splice(0)) end();
	}
	tamperEnvelope: ((e: Envelope) => Envelope) | null = null;
	// Changes the first message of the next page once, as a server that mangles one would.
	mangleOnce = false;
	private mangle(items: Envelope[]): Envelope[] {
		if (!this.mangleOnce || items.length === 0) return items;
		this.mangleOnce = false;
		return [{ ...items[0], mls_message: '!!not base64!!' }, ...items.slice(1)];
	}
}

const view = (w: WelcomeView & { device_id?: string }): WelcomeView => ({
	id: w.id,
	conversation_id: w.conversation_id,
	commit_seq: w.commit_seq,
	welcome: w.welcome
});
