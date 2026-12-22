# System design

Revision 3. One Rust binary, `snd`, serves the whole product from one Linux machine: the HTTP and WebSocket API, the in-memory feed, the job runner and the chat delivery service. Durable state lives in one PostgreSQL 18 database. Media is stored as immutable files on the local disk, and every media decoder runs in a separate child process sandboxed with Landlock and seccomp. Caddy sits in front for TLS, HTTP/3 and static files. The web client is a SvelteKit PWA that also loads one Rust crate compiled to WebAssembly for MLS chat encryption and device identity. The source is published under AGPL-3.0 (ADR-29). Nothing here is built yet; everything below is a specification, and the build plan orders its construction.

Terms follow `CONTEXT.md`. Statements about other products and libraries come from research done before the design, and their sources are not kept in this repository. A number without a source is marked "design choice". Decisions are ADRs in `DECISIONS.md`, cited as ADR-N.

## 1. Context and scope

### 1.1 Context diagram

```
                         Internet
  [Browser: SvelteKit PWA + sn-mls.wasm]        [Anyone: public notice form and status page]
        |  HTTPS h1/h2/h3                              |
        v                                              v
  ===================== trust boundary: internet to host ======================
  [Caddy 2.11.9]  app.<domain>: static web build, /api/* proxied to snd
                  media.<domain>: /m/* static blob files, no cookies, CORS for app.<domain>
        | HTTP/1.1 on 127.0.0.1:8080 (and WebSocket upgrade)
        v
  [snd serve]  one process, tokio multi thread, runs as OS user snd
     |-- sqlx, role snd_app ------> [PostgreSQL 18.7]  ==== boundary: snd_app owns nothing, cannot alter audit_log
     |-- files -------------------> [disk: /var/lib/snd/blobs, staging, work]
     |-- spawn, stdin/stdout -----> [snd media-worker] ==== boundary: Landlock + seccomp sandbox, no sockets
     |-- spawn, files ------------> [ffprobe, ffmpeg]  ==== boundary: Landlock + seccomp sandbox, no sockets
     |-- 127.0.0.1:9091 /metrics -> [Prometheus scraper, operator only]
  [snd migrate]  same binary, role snd_owner, runs migrations only
  [snd admin ...]  CLI on the host, same binary, role snd_app, its own id node
  [Off-site backup storage]  <-- encrypted WAL archive and nightly blob sync (operator scripts)
```

Blast radius: everything. One machine, one process and one database hold the whole product. While `snd` is down the product is down. While PostgreSQL is down, every route except static files fails with 503. While the disk is full, uploads fail and the job runner stops.

### 1.2 What is fixed

These were fixed by the maintainers; `DECISIONS.md` marks the decider of each record. The network is standalone and the PWA comes first. The licence is AGPL-3.0. The server is Rust on tokio, hyper and axum. Durable state goes to PostgreSQL 18 through sqlx, and the hot path stays in process. Ids are 64 bit and time ordered. Chat uses WebSocket and counters use SSE. Blobs live in a filesystem store behind a trait, and FFmpeg runs as a sandboxed subprocess. Chat is MLS through OpenMLS in WebAssembly. Passkeys come first, with Argon2id as the fallback. Ranking is staged, and safety features ship before strangers can sign up. The client is SvelteKit. Minimum age is 16. A first direct message from a stranger arrives as a message request. Losing every device and the recovery key loses chat history.

Development is on Windows 11 with Rust 1.98.0 and Node 24, and production is Linux. On the development machine, PostgreSQL 18.7 runs as a portable install on 127.0.0.1:5433 with scram authentication and a superuser whose password lives in a file kept outside the repository, which is never committed. FFmpeg 9.1 and Caddy 2.11.9 are installed. Docker is not used on the development machine. The dependency spike measured the dependency set on this machine (section 6.6).

## 2. Goals and non-goals

Goals, each testable:

1. Serve every requirement R1 to R53 of `PRD.md` from one process on one machine.
2. Meet every launch target in `PERFORMANCE.md` on the machine class in section 3.
3. Never decode untrusted media inside the `snd serve` process. On Linux, never give a decoder a network socket or read access to secrets.
4. Store chat content only as MLS ciphertext. No route accepts or returns chat plaintext, except the plaintext a reporter submits with their own message report (R41).
5. Never add a device to a conversation unless a device certificate signed by the user's identity key vouches for it.
6. Rebuild every in-memory structure from PostgreSQL after a restart, with no manual step.
7. Build the whole workspace in one target directory within the compile budget of section 6.6.

Non-goals:

- Not multi-machine. No replica, no sharding, no consensus. The id layout keeps 10 node bits so that a second writer is possible later; nothing else is prepared.
- Not highly available. A machine failure is an outage until restore (section 6.3).
- No cache or queue service (no Redis, no Kafka, no NATS).
- No exactly-once delivery anywhere. Every asynchronous path is at-least-once with a named dedup point, or at-most-once and says so.
- No server-side knowledge of chat content, chat titles or chat attachments.
- No learned ranking in the first public version. Stage 2 is specified in section 4.8.5 and built after launch.
- No horizontal autoscaling, no Kubernetes, no containers in production.

## 3. Constraints and numbers

### 3.1 Machine class (design choice)

The production machine is one rented dedicated server: 16 vCPU x86_64 with AVX2, 64 GiB RAM, 2 x 3.84 TB NVMe in RAID 1 (3.84 TB usable), a 1 Gbit/s port, and Linux 6.2 or later with systemd: the media sandbox reaches its `Full` level only with Landlock ABI 3, which Linux 6.2 brought (section 4.9.5). The same class is the benchmark machine B1 in `PERFORMANCE.md`.

### 3.2 Workload guesses

Every line in this table is a guess (design choice) to be replaced by beta measurements. The point of the arithmetic is to find which resource fails first.

| Id | Guess |
|---|---|
| G1 | 100,000 registered users and 20,000 daily active users (DAU) in year one |
| G2 | Peak to mean ratio of 10x for request rates and 3x for bandwidth (the sysdesign capacity guide gives 3 to 10x for human traffic) |
| G3 | 15 home feed pages of 20 posts per DAU per day |
| G4 | 5 reels pages of 10 reels per DAU per day, 10 s watched per reel on average |
| G5 | Per day: 2,000 photo posts (1.5 images each), 1,000 video posts and reels (20 s each), 2,500 image stories, 500 video stories (10 s each) |
| G6 | 150 followers per author on average |
| G7 | 30 likes and 40 chat messages per DAU per day; 2 percent of messages carry a 500 KB attachment; 3 recipient devices per message |
| G8 | 15 percent of DAU connected by WebSocket at peak |
| G9 | Rendition sizes: 250 KB at 1080 wide, 90 KB at 640, 25 KB at 320, so 365 KB per image; a poster is 90 KB |
| G10 | A home feed page of 20 posts holds 16 photo posts and 4 video posts. Photo posts load the 640 rendition on 70 percent of views and the 1080 rendition on 30 percent; a video post loads its poster and plays 5 s at the 360 rung. Half of home feed fetches hit the browser cache |
| G11 | Reels play at the 480 rung (864 kbit/s with audio), because the player caps at 480 on screens narrower than 600 CSS pixels, which we guess are nearly all reels views; 10 s watched per reel; adjacent preload adds 20 percent |

### 3.3 Rates

- Home feed: 20,000 x 15 = 300,000 pages a day, a mean of 3.5/s and a peak of 35/s.
- Reels: 20,000 x 5 = 100,000 pages a day, a mean of 1.2/s and a peak of 12/s.
- Fan-out inserts: (2,000 + 1,000) x 150 = 450,000 a day, peak 52/s. Stories do not fan out; the story tray is computed at read time.
- Likes: 600,000 a day, peak 69/s. Chat messages: 800,000 a day, peak 93/s, which is 2.4 million device deliveries a day.
- Peak WebSocket connections: 20,000 x 0.15 = 3,000.
- Database touching requests at peak, all routes together: about 300/s. At about 3 ms of database time each, Little's law gives 0.9 busy connections, so the pool of 16 (design choice) leaves wide headroom.

### 3.4 Storage

- Photo posts: 2,000 x 1.5 x 365 KB = 1.1 GB a day.
- Video ladder (section 4.9.4): video 1,600 + 800 + 450 kbit/s plus audio 96 + 64 + 48 kbit/s = 3,058 kbit/s, about 0.38 MB per second of video. Video posts and reels: 1,000 x 20 s x 0.38 MB = 7.6 GB a day.
- Stories: 2,500 x 365 KB + 500 x 10 s x 0.38 MB = 2.8 GB. Stories are deleted after 24 h, so about 2.9 GB is on disk at any time.
- Chat attachments: 800,000 x 0.02 x 500 KB = 8 GB a day, kept 30 days, so 240 GB on disk.
- Permanent media growth: 1.1 + 7.6 = 8.7 GB a day, which is 3.2 TB a year.
- PostgreSQL. Impressions: 300,000 x 20 + 100,000 x 10 = 7 million rows a day, at about 120 bytes with index (160 bytes for rows that carry 14 features) = about 1 GB a day, so 90 GB at 90 day retention. View events: about 50 GB at the same retention. Likes: about 22 GB a year. Chat messages: about 10 GB at 30 day retention. In total about 190 GB in year one.
- Usable disk is 3,840 GB. After PostgreSQL 200 GB, chat 240 GB and system 100 GB, 3,300 GB remain for post media, which fill after 3,300 / 8.7 = 379 days.

### 3.5 Egress

- One image as viewed: 0.7 x 90 KB + 0.3 x 250 KB = 138 KB, so a photo post of 1.5 images is 207 KB.
- One video post in the home feed: a 90 KB poster plus 5 s at the 360 rung (450 + 48 kbit/s = 62 KB/s), 311 KB, so 401 KB.
- One home page: 16 x 207 KB + 4 x 401 KB = 4,916 KB, and 2,458 KB after the 50 percent cache hit. 300,000 pages a day = 737 GB a day.
- Reels: 20,000 x 50 x 10 s x 108 KB/s (864 kbit/s) x 1.2 preload = 1,296 GB a day.
- Stories and other: about 100 GB a day.
- Total about 2.13 TB a day. Mean: 2.133e12 x 8 / 86,400 = 198 Mbit/s. Peak at 3x: 593 Mbit/s, which is 59 percent of a 1 Gbit/s port and inside the 60 percent line the maintainers set. The margin is thin, which is why the egress alert of section 4.14 triggers the CDN step at 600 Mbit/s.

### 3.6 Memory

- Timelines: 20,000 active viewers x 300 entries x 24 bytes = 144 MB, bounded by a 512 MiB cache (design choice).
- Post cache: 100,000 entries x about 1 KiB = 100 MB (design choice).
- Follower bitmaps: 100,000 users x 150 followers x about 2 bytes = 30 MB of edges. The cache weighs a bitmap by its heap: 2 bytes per array slot of capacity, 8,192 bytes per bitset container, 4 bytes per run, 80 bytes per container and 1,024 bytes per entry. Measured in one process, 100,000 entries cost about 550 bytes each plus 83 per container (the container's slot in a vector whose capacity runs ahead of its length, and its store's own heap block); through real loads, 100,000 authors of ten single value containers held 1,781 bytes of working set per cached entry, about 450 more for the heap that loads leave fragmented, which the entry figure counts too. roaring 0.12's `statistics()` reports none of these as heap bytes (a bitset container as 65,536, its bits), so the weigher corrects each figure from the crate's source. That is about 2.7 KB for an author with 150 followers spread over 15 containers, about 133 KB for one with 1,000,000 (its serialized size plus the entry, within 10 percent), and 1,223.7 MiB for every author of the measured 1,000,000 user graph (10,004,953 edges, 47.0 MiB serialized). So the cache is capped at 24 MiB of that weight and holds the authors read most recently; the rest rebuild from PostgreSQL on demand. Two tests use the shapes of the review's memory probe (263 authors of 66,000 to 1,000,000 followers, 100,000 authors of ten followers 100,000 dense ids apart, and the small ones with a large one after every 400th, each list then read again from its last 20,000 in reverse). One, in the suite, inserts the bitmaps in a fresh process per shape, requires the cache to hold at most its cap by weight, and keeps the process growth under a tripwire of 1.45 times the cap, which is not a bound: in 60 runs alone on 2026-12-07 the large shape grew 1.08 to 1.26 times the cap in private bytes and the working set, and the others 0.71 to 0.78. The other, ignored because its seed of 4,000,000 users and 25 million follows takes minutes and run by the gates, loads them through PostgreSQL as the probe does, one author at a time and also 16 at once (`large16`), and asserts the bounds of 4.7.1: the cache's weight, one load's working memory, the page plan and a linear load time; it keeps the process total of `large16` under a tripwire of 2.00 times the cap and prints the rest. In 33 runs on 2026-12-07, 20 of them on the final code, one load grew the process by 0.56 to 0.96 MB at 1,000,000 followers, 1.53 to 1.87 MB at 4,000,000, 0.06 to 0.35 MB for one follower at dense id 2,147,483,647 and 0.22 to 0.49 MB for 1,000 followers one per container; 5 s after its loads the process total had grown 1.20 to 1.26 times the cap (one at a time), 1.32 to 1.55 (16 at once, peaks 1.38 to 1.55), 0.75 to 0.86 (small) and 0.82 to 0.94 (mix, peaks 0.88 to 1.01). These process totals are measurements, not bounds (4.7.1).
- WebSocket connections: 3,000 x 16 KiB = 48 MB at the P6 target. The pessimistic bound is 64 KiB each (192 MB), which is what Phoenix's 2 million connections on 128 GB works out to including its runtime.
- Rate limiter: worst case about 172 MB, with all 30 rules at `MAX_KEYS_PER_RULE` (3,000,000 keys; 16 shards of 262,144 table buckets at 41 bytes each, since a shard holds at most 226,100 keys); a measured peak of 176 MiB with 20 rules. A shard grows under its own lock, so the transient is one more shard table.
- Media workers: 4 image workers x 512 MiB + 2 video workers x 2 GiB = 6 GiB (design choice).
- PostgreSQL shared_buffers: 16 GiB (design choice, a quarter of RAM).
- Total: about 23 GiB of 64 GiB.

### 3.7 CPU

- Feed, likes and chat at peak: under one core at the targets in `PERFORMANCE.md`.
- Images: (2,000 x 1.5 + 2,500) x 0.4 s (target P7) = 2,200 core seconds a day.
- Video: 1,000 x 20 s + 500 x 10 s = 25,000 input seconds a day. No published source gives the CPU cost of our H.264 ladder per input second; P8 measures it. With 8 cores reserved for transcoding, the break even is 8 x 86,400 / 25,000 = 27.6 core seconds per input second.
- Argon2id: 19 MiB per hash, at most 4 at once and at most 16 waiting (`auth.argon2_max_concurrent`, `auth.argon2_queue`, design choices), so a 76 MiB bound; a login that finds the queue full answers 429 `rate_limited` with `Retry-After: 1`.

### 3.8 What breaks first at 10x

1. Egress. The 60 percent line (600 Mbit/s at peak) is crossed at about 600 / 593 x 20,000 = 20,200 DAU, just above the guessed year one load. The first scale action is a CDN in front of `media.<domain>`. Media responses already carry the headers a CDN needs (section 4.6). The second is a 10 Gbit/s port.
2. Media disk: about 12 months at the guesses, about 5 weeks at 10x. The exit is an S3-compatible store behind the `BlobStore` trait (RustFS or SeaweedFS, both Apache-2.0).
3. Transcode CPU: unknown until P8 is measured. At 10x the break even falls to 2.8 core seconds per input second.
4. PostgreSQL: at 10x it sees about 3,000 database touching requests per second at peak, most of them reads, and a 90 day event log of about 1.4 TB, which would then need a shorter retention.

## 4. Design

### 4.1 Containers and the workspace

Processes in production:

| Process | What | Runs as |
|---|---|---|
| `caddy` | TLS, HTTP/3, static web app, static media, reverse proxy to `snd` | `caddy` user |
| `snd serve` | API, WebSocket, SSE, feed, job runner, chat delivery | `snd` user, systemd unit `snd.service`, database role `snd_app` |
| `snd migrate` | applies migrations, then exits | `snd` user, database role `snd_owner` |
| `snd media-worker` | one image job, then exits | child of `snd serve`, sandboxed (section 4.9.5) |
| `ffprobe`, `ffmpeg` | one probe or one transcode | children of `snd serve`, sandboxed |
| `postgres` | PostgreSQL 18.7 | `postgres` user |

Repository layout (literal):

```
LICENSE                    AGPL-3.0 full text (ADR-29)
Cargo.toml                 workspace, resolver 3, members = ["crates/*"], exclude = ["spikes/*", "fuzz"], [workspace.dependencies]
Cargo.lock                 committed; regenerated by the merge step, never hand edited
rust-toolchain.toml        channel = "1.98.0", components rustfmt, clippy; targets wasm32-unknown-unknown
product.toml               name = "Instagrust"   (the only place the product name appears)
.cargo/config.toml         rust-lld linker on x86_64-pc-windows-msvc
deny.toml                  cargo-deny licence and advisory policy (licences compatible with AGPL-3.0)
migrations/NNNN_*.sql      one directory, sqlx migrations, each file owned by one track
crates/sn-core             ids, config, shared enums, ApiError, Json extractor, DTOs, event bus, rate limiter, metrics registry
crates/sn-db               pools, migrations, role bootstrap, audit log, test database helper
crates/sn-store            BlobStore trait, FsStore, blob keys
crates/sn-jobs             job queue, leases, runner
crates/sn-accounts         users, session middleware, passwords, passkeys, recovery codes, invites
crates/sn-media            uploads, quotas, media assets, image worker, video probe and transcode, sandbox, blob holds
crates/sn-graph            profiles, follows, follow requests, blocks, mutes, message permission, notification inbox
crates/sn-social           posts, stories, avatar, likes, comments, counters, SSE
crates/sn-events           impression, view and engagement log; ranking features; partitions
crates/sn-feed             timelines, fan-out, home and reels feeds, ranked and non-profiled modes, story tray
crates/sn-hub              WebSocket hub: connections, frames, presence, typing; no chat logic
crates/sn-devices          identity keys, device certificates, key packages, history transfers, backups
crates/sn-chat             conversations, membership, message delivery, MLS header parser
crates/sn-mls              client side MLS, identity, attachment crypto; native for tests, wasm32 for the browser
crates/sn-safety           reports, notices, moderation, statements of reasons, audit checks
crates/sn-privacy          data export, deletion and purge orchestration, tar writer
crates/sn-api              AppState, router assembly, middleware, health, meta, adapters
crates/sn-server           binary `snd`: serve, migrate, media-worker, admin subcommands
crates/sn-bench            binary `sn-bench`: dataset seeding and load generation
crates/sn-eval             binary `sn-eval`: offline ranking evaluation
crates/sn-rank             stage 2 ranking (milestone 8)
web/                       SvelteKit 3.5.0, Svelte 5.60.2
deploy/                    Caddyfile, snd.service, roles.sql, pg_hba.conf, config.example.toml, dev.toml, bench.toml, postgresql.conf.d/snd.conf, check-landlock.sh, alerts/snd.rules.yml, backup/ (age and restic scripts, timer units, restore drill)
scripts/                   check-product-name.sh, count-crates.mjs, check-headers.sh
bench/results/             committed benchmark outputs with their commands
.github/workflows/         ci.yml, fuzz.yml
```

The product name lives in `product.toml`, which holds `name = "Instagrust"` and nothing else that varies. `crates/sn-core/build.rs` reads it and emits `cargo:rustc-env=SN_PRODUCT_NAME=...`. `web/vite.config.ts` reads it with a one line regular expression and defines `__PRODUCT_NAME__`. No other tracked file may contain the name. `scripts/check-product-name.sh` greps every tracked file and exempts exactly two paths: `product.toml` and `docs/`, where these specification documents live in the repository (`docs/spec/`) (ADR-1).

Dependency direction. An arrow means "depends on", and each crate also depends on `sn-core` and, when it touches the database, `sn-db`:

- `sn-db, sn-store -> sn-core`
- `sn-jobs -> sn-db`
- `sn-accounts -> sn-db`
- `sn-media -> sn-store, sn-jobs, sn-accounts`
- `sn-graph -> sn-accounts`
- `sn-social -> sn-graph, sn-jobs`
- `sn-events -> sn-accounts`
- `sn-feed -> sn-social, sn-events`
- `sn-hub -> sn-accounts`
- `sn-devices -> sn-graph, sn-media, sn-hub`
- `sn-chat -> sn-devices`
- `sn-safety -> sn-social, sn-media`
- `sn-privacy -> sn-safety, sn-chat`
- `sn-api -> sn-privacy, sn-feed`
- `sn-server -> sn-api`
- `sn-rank -> sn-core`, and `hnsw_rs` behind its `hnsw` feature. `sn-feed -> sn-rank` with that feature off, so the server build counts no package more for it (section 6.6).
- `sn-mls` and `sn-eval` depend on no workspace crate; `sn-bench -> sn-core, sn-mls`. `sn-eval` compiles one source file of `sn-feed`, `crates/sn-feed/src/score.rs`, by path, so the `ranked-0` formula it evaluates is the one the feed serves; that file imports nothing, so no dependency edge exists.

Two seams are inverted on purpose, so that tracks of one wave never wait for each other (the build plan). `sn-social` reaches media only through its own trait `MediaForPosts`. `sn-safety` checks chat membership and copies message evidence only through its own trait `ChatEvidence`. `sn-api` implements both traits over the concrete crates. Each trait has exactly the methods its owner calls, and tests use in-memory fakes.

### 4.2 Crate interfaces

These are the public interfaces other crates consume. Anyone may add private items freely, but public items only by updating this section. Types named here and not defined are standard library, `serde`, `serde_json`, `sqlx`, `axum`, `tokio`, `time` or `roaring` types. `Id`, `ApiError` and `BoxFut` come from `sn-core`. Rust identifiers follow the glossary where that is cheap (`CONTEXT.md`, end).

#### 4.2.1 sn-core

```rust
// lib.rs
pub const PRODUCT_NAME: &str = env!("SN_PRODUCT_NAME");
pub type BoxFut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
pub type Timestamp = time::OffsetDateTime;

// id.rs
pub const EPOCH_UNIX_MS: i64 = 1_767_225_600_000; // 2026-01-01T00:00:00Z
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Id(i64);
impl Id {
    pub const fn from_i64(v: i64) -> Id;
    pub const fn as_i64(self) -> i64;
    pub fn unix_ms(self) -> i64;
    pub fn min_at(unix_ms: i64) -> Id;          // smallest Id created at that millisecond
}
impl std::fmt::Display for Id;                  // decimal
impl std::str::FromStr for Id { type Err = IdParseError; } // digits only, no leading zero except "0"
impl serde::Serialize for Id;                   // JSON string of decimal digits
impl<'de> serde::Deserialize<'de> for Id;       // from JSON string only
#[derive(Debug, PartialEq, Eq)] pub struct IdParseError;
pub struct IdGen { /* node: u16, last: Mutex<(i64, u16)>, halted: AtomicBool */ }
// Guarantee: ids from one IdGen are unique and increasing for the life of the process. Two processes
// using one node id at once, or a restart after the clock stepped back past ids already handed out,
// can repeat ids, so each node id is used by one process at a time:
// - `snd serve` owns node_id and proves it: first it takes pg_try_advisory_lock(728200 + node_id) on
//   a connection of its own (keys 728,200 to 729,223, apart from the CLI keys 727,100 to 728,123);
//   when another process holds it, serve exits 1 naming the node id. The lock goes only with that
//   connection, which the database may drop (a terminated backend, a restart, a failover), so serve
//   checks it every 5 s (LOCK_CHECK_EVERY, design choice), each check under a timeout of the same
//   5 s and beside the stop, so a backend that stops answering (suspended, or a network gone
//   silent) neither holds the watch nor delays a stop. A failed or timed out check is a loss. On loss
//   it halts its IdGen at once (every later mint fails with IdError::Halted, and a request in
//   flight that needed an id answers 503 unavailable with Retry-After, since a restart follows),
//   logs an error, runs the normal stop and exits 1; it never takes the lock again.
//   Ids can so be minted without the lock for at most two periods, 10 s: the wait for the next
//   check and that check's own timeout. deploy/snd.service
//   has Restart=on-failure with RestartSec=2 and StartLimitIntervalSec=0 (systemd's default start
//   limit would give up for good after a database outage of about 10 s), so the restart loop is not bounded: each start
//   takes the lock if it is free, or exits 1 at once, minting nothing, while another process holds it.
// - then it waits until its clock passes the time of the largest id stored, read as the max of each
//   (table, column) of `sn_server::ids::MINTED_IDS`, the one declared list of columns holding minted
//   ids (every primary key `id` and `posts.feed_id`): every node's ids, a superset of its own, since
//   one node's largest id cannot be found without reading every row. A test fails when a migration
//   adds a bigint column that alone is a primary key or unique, refers to no other table, and is not
//   in the list. When that id is more than 60 s ahead of the clock (CLOCK_WAIT_LIMIT), serve exits 1
//   naming the column and the time, unless started with `--wait-for-clock`, which waits however long
//   it takes. The listeners are bound only after the wait, so no connection waits in a backlog.
// - every `snd` command that mints ids holds pg_advisory_lock(727100 + cli_node_id) on its database
//   connection for as long as it mints ids, so two such commands never run at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdError { NodeOutOfRange(u16), BeforeEpoch, ClockBehind { by_ms: i64 },
                   TimeExhausted,   // past the 41 bit time field, or a sequence carry past its last millisecond
                   Halted }         // after IdGen::halt
impl std::fmt::Display for IdParseError; impl std::error::Error for IdParseError;
impl std::fmt::Display for IdError; impl std::error::Error for IdError;
impl IdError { pub fn is_unavailable(&self) -> bool; } // ClockBehind or Halted: the request may be tried again shortly
impl From<IdError> for ApiError; // is_unavailable -> Unavailable (503) "try again shortly", logged at warn as the id
                                 // generator refusing an id; else Internal
impl IdGen {
    pub fn new(node: u16) -> Result<IdGen, IdError>;   // node < 1024
    pub fn next_id(&self) -> Result<Id, IdError>;      // SystemTime::now(); waits up to 1 s on a backward step
    // The wait is std::thread::sleep and blocks the calling thread, a runtime worker included. In normal
    // running it lasts at most 1 ms (after 4,096 ids in one millisecond), so ids are minted outside hot loops.
    pub fn next_id_at(&self, unix_ms: i64) -> Result<Id, IdError>; // past 4,096 ids, takes the next millisecond
    pub fn halt(&self);                                // every later call fails with Halted; never undone
}

// enums.rs  (serialise as snake_case strings, store as SMALLINT with these values)
#[repr(i16)] pub enum PostKind { Photo = 1, Video = 2, Reel = 3, Story = 4 }
#[repr(i16)] pub enum FeedMode { Chronological = 1, Popular = 2, Ranked = 3 }
#[repr(i16)] pub enum Surface { Home = 1, Reels = 2, Profile = 3, Stories = 4 }
#[repr(i16)] pub enum Role { User = 0, Moderator = 1, Admin = 2 }
#[repr(i16)] pub enum EngagementKind { Like = 1, Unlike = 2, Comment = 3, Follow = 4, NotInterested = 5, Report = 6, ProfileOpen = 7, Share = 8, Save = 9 }
// Save is reserved: no save feature exists in the first public version (PRD section 9), so nothing emits it yet.
impl PostKind { pub fn from_i16(v: i16) -> Option<PostKind>; }
impl FeedMode { pub fn from_i16(v: i16) -> Option<FeedMode>; pub fn is_profiled(self) -> bool; } // true only for Ranked
impl Surface { pub fn from_i16(v: i16) -> Option<Surface>; }
impl Role { pub fn from_i16(v: i16) -> Option<Role>; }
impl EngagementKind { pub fn from_i16(v: i16) -> Option<EngagementKind>; }

// error.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    BadRequest, ValidationFailed, Unauthenticated, InvalidCredentials, Forbidden, StepUpRequired, QuotaExceeded,
    NotFound, Conflict, UsernameTaken, EpochConflict, RemovalPending, OffsetMismatch, PayloadTooLarge, UnsupportedMediaType,
    RateLimited, UnderMinimumAge, AccountRestricted, Gone, Unavailable, Internal,
}
impl ErrorCode { pub const fn as_str(self) -> &'static str; pub const fn status(self) -> u16; }
#[derive(Debug)]
pub struct ApiError { pub code: ErrorCode, pub message: String, pub retry_after_s: Option<u32>, pub extra: Option<serde_json::Value> }
impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> ApiError; // RateLimited starts with retry_after_s = Some(1)
    pub fn with_extra(self, extra: serde_json::Value) -> ApiError;   // serialised as error.extra (section 4.4.1)
    pub fn internal(context: &str, err: &dyn std::fmt::Display) -> ApiError; // logs err, message "internal error"
}
impl axum::response::IntoResponse for ApiError; // body of section 4.4.1, Retry-After when set,
                                                // Upload-Offset from extra.offset for offset_mismatch; a 429 and a
                                                // 503 carry Retry-After (1 when retry_after_s is None), except a 429 built with
                                                // without_retry_after(), which sends none (DECISIONS Revision 86)
impl std::fmt::Display for ApiError;            // "<code>: <message>"
impl std::error::Error for ApiError;

// json.rs: the one JSON extractor every crate uses
pub struct Json<T>(pub T);
impl<S: Send + Sync, T: serde::de::DeserializeOwned> axum::extract::FromRequest<S> for Json<T> { type Rejection = ApiError; }
// Rejections: wrong Content-Type -> 415 unsupported_media_type; body over the route's limit -> 413 payload_too_large;
// a body whose first byte after JSON whitespace is not `{` (an array, string, number, true, false or null) -> 400
// bad_request "the request body must be a JSON object", since serde fills a struct from an array by position;
// syntax error or unknown field (request types use #[serde(deny_unknown_fields)]) -> 400 bad_request with the serde message;
// a body that fails while it is read -> 400 bad_request "the request body could not be read", never the transport's text.
impl<T: serde::Serialize> axum::response::IntoResponse for Json<T>;

// dto.rs: response shapes shared by several crates (JSON shapes in section 4.4.2)
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct SizedUrl { pub url: String, pub width: u32, pub height: u32 }
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ImageRef { pub thumbhash: String, pub width: u32, pub height: u32, pub renditions: Vec<SizedUrl> }
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct MediaView {
    pub id: Id, pub kind: String /* image | video */, pub state: String /* uploaded | processing | ready | failed */,
    pub failure: Option<String> /* FailCode string */, pub width: Option<u32>, pub height: Option<u32>, pub duration_ms: Option<u32>,
    pub thumbhash: Option<String>, pub renditions: Vec<SizedUrl>, pub poster: Option<SizedUrl>, pub hls: Option<String>,
}

// events.rs: the in-process bus, lossy by design (CONTEXT: social event)
#[derive(Clone, Debug)]
pub enum SocialEvent {
    PostPublished { post_id: Id, feed_id: Id, author_id: Id, author_dense: u32, kind: PostKind, restricted: bool },
    PostGone { post_id: Id, author_id: Id },
    Followed { follower_id: Id, follower_dense: u32, followee_id: Id, followee_dense: u32 },
    Unfollowed { follower_id: Id, follower_dense: u32, followee_id: Id, followee_dense: u32 },
    HiddenChanged { user_id: Id },        // block, unblock, mute, unmute, not interested by this user
    HiddenLifted { user_id: Id, user_dense: u32 }, // unmute: posts may come back to this user's timeline
    Engaged { viewer_id: Id, post_id: Option<Id>, author_id: Id, kind: EngagementKind, request_id: Option<[u8; 16]> },
}
#[derive(Clone)] pub struct Bus { /* tokio::sync::broadcast::Sender<SocialEvent> */ }
impl Bus {
    pub fn new(capacity: usize) -> Bus;                                     // 65,536 in production (design choice); 0 is raised to 1
    pub fn publish(&self, ev: SocialEvent);                                 // never blocks; no receiver is fine
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<SocialEvent>;
}

// page.rs
#[derive(serde::Serialize)]
pub struct Page<T: serde::Serialize> { pub items: Vec<T>, pub next_cursor: Option<String> }
pub fn clamp_limit(requested: Option<u32>, default: u32, max: u32) -> u32;

// config.rs: types in section 4.13, all re-exported at the crate root (sn_core::Config, sn_core::DatabaseConfig and the rest).
// RateAction and RateKeyKind live here, because Config needs them; limits.rs uses them from here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateAction { Signup, Login, Recover, StepUp, Post, Comment, Like, Follow, FollowNewUser, Report, Notice, Upload,
                      ChatSend, ConversationCreate, KeyPackageClaim, Search, Feed, Export }
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)] #[serde(rename_all = "snake_case")]
pub enum RateKeyKind { User, Ip, Name, Pair }
impl Config {
    pub fn load(path: &std::path::Path) -> Result<Config, ConfigError>; // TOML, then the env overrides of section 4.13, then validate
    pub fn for_tests() -> Config;
}
#[derive(Debug)] pub enum ConfigError { Io(std::io::Error), Parse(String), Invalid(String) }
// Parse holds toml's message and the line and column only, never the source line (it may hold a password),
// and any double quoted value inside the message is shown as "***".
impl std::fmt::Display for ConfigError; impl std::error::Error for ConfigError;
impl std::fmt::Debug for DatabaseConfig; // written by hand: in url and migrate_url, the password of the user
                                         // information (up to the last @ of the URL, query included, so a raw
                                         // /, ? or @ in the password is covered) and any query
                                         // parameter named like password show as ***; text that is not a URL,
                                         // such as a key and value connection string, shows as *** whole

// limits.rs: GCRA limiter, sharded, in memory; uses config::{RateAction, RateKeyKind, RateRule}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RateKey { User(Id), Ip(std::net::IpAddr), Name(String), Pair(Id, Id) } // Pair: the caller, then the user the request is about
/// The most keys one rule holds over all shards. At the budget a rule drops its idle keys (at most
/// once a second) and then refuses a new key of that rule only (RateLimited, Retry-After 1).
pub const MAX_KEYS_PER_RULE: usize = 100_000;
/// The most keys one shard of 16 holds: the 23 budgets spread over 16 shards with 20 percent of room.
/// It bounds the time a sweep holds a shard lock; a new key in a full shard is refused with Retry-After 1.
pub const MAX_KEYS_PER_SHARD: usize = 226_100;
#[derive(Clone)] pub struct RateLimiter { /* Arc<inner> */ }
#[derive(Debug)] pub struct RateRefusal { pub error: ApiError, pub refused: Vec<RateKeyKind> } // re-exported at the crate root
impl RateLimiter {
    pub fn new(rules: &[RateRule]) -> RateLimiter;
    pub fn check(&self, action: RateAction, key: &RateKey) -> Result<(), ApiError>; // RateLimited with retry_after_s
    pub fn check_at(&self, action: RateAction, key: &RateKey, now: std::time::Instant) -> Result<(), ApiError>;
    /// Admits only if every key admits, and then spends all of them; if any key is denied nothing is
    /// spent and the error carries the longest wait. A key listed twice counts once.
    pub fn check_all(&self, action: RateAction, keys: &[RateKey]) -> Result<(), ApiError>;
    pub fn check_all_at(&self, action: RateAction, keys: &[RateKey], now: std::time::Instant) -> Result<(), ApiError>;
    /// check_all, and on a refusal the kinds of the keys that refused, each once, in the order of the keys. The same
    /// all or nothing rule: nothing is spent unless every key admits. check_all is this with the kinds dropped.
    pub fn check_all_detailed(&self, action: RateAction, keys: &[RateKey]) -> Result<(), RateRefusal>;
    pub fn check_all_detailed_at(&self, action: RateAction, keys: &[RateKey], now: std::time::Instant) -> Result<(), RateRefusal>;
    /// Drops every idle key; the server calls it on a timer.
    pub fn sweep(&self);
    pub fn sweep_at(&self, now: std::time::Instant);
    pub fn tracked_keys(&self) -> usize;     // keys holding state
    pub fn tracked_capacity(&self) -> usize; // keys the tables hold without growing
}
// A check with no rule for its action and key kind is a programming error: it asserts in debug builds and is
// denied in release builds. An IPv6 key counts as its /64 prefix, an IPv4 key as the whole address, and a mapped
// IPv4 address as plain IPv4. A name key is its lowercase form stored as a keyed 128 bit hash. The emission
// interval is 3600 / per_hour seconds rounded up to the nanosecond. A denial writes nothing and an admitted
// request only moves a stored arrival time forward, so a clock that returns after a step back grants no new burst.
/// The client address: the rightmost entry of the last X-Forwarded-For header line when the TCP peer is a
/// loopback address (127.0.0.0/8, ::1, or either as IPv4 mapped IPv6), else the peer. See client_ip_trusted.
pub fn client_ip(headers: &axum::http::HeaderMap, peer: std::net::SocketAddr) -> std::net::IpAddr;
/// client_ip with a flag that is true when the address came from the header. An entry may carry a port and IPv6
/// brackets (1.2.3.4:80, [::1], [::1]:80); an empty or unparseable entry gives the peer, never an entry to its left.
/// An IPv4 mapped IPv6 address is returned as plain IPv4. A loopback peer with the flag false is a proxy that sent
/// no usable header, so every client behind it shares one rate key; the caller should count that case.
pub fn client_ip_trusted(headers: &axum::http::HeaderMap, peer: std::net::SocketAddr) -> (std::net::IpAddr, bool);

// metrics.rs: tiny registry, Prometheus text format. Names are written in full by the caller (no prefix is added).
// render emits one # TYPE line per family and no # HELP lines; families sort by name, series by label set.
// A series that cannot render validly (an invalid name or label key, a label key starting with __, a repeated label
// key, the label le on a histogram, a name used for two types, a name equal to a histogram's _bucket, _sum or
// _count) asserts in debug builds; in release builds the call returns a handle that is not rendered and adds one
// to sn_metrics_conflicts_total, which new() registers and render always shows.
#[derive(Clone)] pub struct Metrics { /* Arc<inner> */ }
impl Metrics {
    pub fn new() -> Metrics;
    pub fn counter(&self, name: &'static str, labels: &[(&'static str, &'static str)]) -> Counter;
    pub fn histogram(&self, name: &'static str, labels: &[(&'static str, &'static str)]) -> Histogram;
    pub fn gauge(&self, name: &'static str, labels: &[(&'static str, &'static str)]) -> Gauge;
    pub fn render(&self) -> String;
}
impl Default for Metrics; // Metrics::new()
#[derive(Clone)] pub struct Counter; impl Counter { pub fn inc(&self); pub fn add(&self, n: u64); }
#[derive(Clone)] pub struct Gauge; impl Gauge { pub fn set(&self, v: i64); }
#[derive(Clone)] pub struct Histogram; impl Histogram { pub fn observe_us(&self, micros: u64); }
// Histogram buckets have the bounds 2^0 to 2^26 us (1 us to about 67 s), then +Inf. One observation adds at most
// 2^40 to the sum. Counters and histogram sums saturate: a value of 2^63 or more renders as u64::MAX and stays there.
```

#### 4.2.2 sn-db

```rust
pub use sqlx::PgPool;
pub async fn connect(url: &str, cfg: &sn_core::DatabaseConfig) -> Result<PgPool, sqlx::Error>;
pub static MIGRATOR: sqlx::migrate::Migrator;          // sqlx::migrate!("../../migrations")
/// Runs MIGRATOR on a connection whose role is a member of sn_owner, after `SET ROLE sn_owner`, so every object is owned by
/// the NOLOGIN role sn_owner whatever login role ran it (section 4.3.0). snd serve never calls it.
pub async fn migrate(owner_pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError>;
pub async fn migrate_with(owner_pool: &PgPool, migrator: &sqlx::migrate::Migrator) -> Result<(), sqlx::migrate::MigrateError>;
/// SHA-256 over every migration in migrator order, each as its version (i64, 8 bytes big-endian) followed by its sqlx checksum
/// bytes; lower case hex. Its first 12 digits name the test template.
pub fn migrations_fingerprint(migrator: &sqlx::migrate::Migrator) -> String;
pub fn map_err(context: &str, e: sqlx::Error) -> sn_core::ApiError; // unique violation -> Conflict ("conflict"); PoolTimedOut,
                                                                       // SQLSTATE 57014 (statement timeout or cancel), and 08001, 08004,
                                                                       // 53300, 57P03 or 55000 (a refused connection) -> Unavailable (503) with
                                                                       // the message "the database is busy, try again shortly", logged at warn,
                                                                       // never the statement text; an IdError carried as sqlx::Error::Encode
                                                                       // whose is_unavailable holds -> what ApiError::from(IdError) answers
                                                                       // ("try again shortly"), since the database was not the cause; else Internal

pub mod roles {
    /// Creates the NOLOGIN group roles sn_owner and sn_app if missing, and the login roles `owner_login` (member of sn_owner)
    /// and `app_login` (member of sn_app) if missing, with the given passwords. A role that already exists is never altered:
    /// its password and memberships stay as they are. Used by tests (login roles snd_owner_test and snd_app_test) and by
    /// `snd admin bootstrap` (login roles snd_owner and snd_app); deploy/roles.sql is the psql equivalent. Each login role is
    /// created on a connection of its own with sqlx statement logging off, in a transaction that sets log_statement = 'none',
    /// log_min_duration_statement = -1 and log_min_error_statement = 'panic' locally, so the password reaches no log.
    /// Role and database names must be 1 to 63 characters of a-z, 0-9 and _, not starting with a digit.
    pub async fn ensure_roles(superuser: &sqlx::PgPool, owner_login: &str, owner_password: &str,
                              app_login: &str, app_password: &str) -> Result<(), sqlx::Error>;
    /// Creates the database with owner sn_owner if missing.
    pub async fn ensure_database(superuser: &sqlx::PgPool, name: &str) -> Result<(), sqlx::Error>;
}

pub mod audit {
    pub struct AuditEntry {
        pub actor_id: Option<sn_core::Id>,
        pub action: &'static str,       // values in section 4.3.1
        pub object_type: &'static str,
        pub object_id: sn_core::Id,
        pub detail: serde_json::Value,
    }
    /// Refuses unless the transaction isolation is READ COMMITTED, because a snapshot older than the lock would fork the chain.
    /// Takes pg_advisory_xact_lock(7001), reads the last row's id and hash, mints an id and writes the larger of that id and
    /// the last row's id plus one, sets `at` to the current UTC time by the application's clock truncated to microseconds,
    /// serialises detail once with serde_json::to_string, computes the hash in Rust over the id written (section 4.3.1 gives
    /// the exact bytes) and inserts the row with that detail text. Every append holds the lock, so the id is unique in the
    /// table and ids increase in chain order whichever node minted the last one; the id's time part may differ a little
    /// from `at`, which stays the row's time. It never waits for the clock and never fails because an id does not follow;
    /// only past i64::MAX does it fail. On its own connection it runs in a transaction it always commits or rolls back
    /// before returning. Inside a caller's transaction it runs in a savepoint, and the lock is released by the caller's
    /// COMMIT or ROLLBACK.
    pub async fn append(conn: &mut sqlx::PgConnection, ids: &sn_core::IdGen, entry: AuditEntry) -> Result<sn_core::Id, sqlx::Error>;
    #[derive(Debug, PartialEq, Eq)]
    pub enum ChainStatus { Intact { rows: u64 }, Broken { first_bad_id: sn_core::Id } }
    /// Recomputes every hash in id order from the smallest id. The oldest row's prev_hash is trusted and every later row must
    /// name the hash before it, so a deleted row with a successor is reported at that successor. A row whose id is more than
    /// 5 s ahead of the clock is logged as a warning, because every later append continues from that id until the clock
    /// passes it.
    pub async fn verify_chain(pool: &sqlx::PgPool) -> Result<ChainStatus, sqlx::Error>;
}

pub mod testing {
    /// Dropping a TestDb drops its database WITH (FORCE), waiting at most 2 s for a superuser connection; step 6 of section 6.5
    /// removes any database a crashed process left. Its fields cannot be moved out, because it implements Drop.
    pub struct TestDb { pub app: sqlx::PgPool, pub owner: sqlx::PgPool, pub name: String }
    /// test_db_with(test_path, &MIGRATOR). See section 6.5 for the exact steps. None (and a
    /// "SKIPPED <test_path>: SN_TEST_DATABASE_URL not set" line on stderr) when the variable is absent,
    /// unless SN_REQUIRE_DB=1, then panics.
    pub async fn test_db(test_path: &str) -> Option<TestDb>;
    /// The same with any migrator; tests of the template logic pass a migrator with one extra migration.
    pub async fn test_db_with(test_path: &str, migrator: &'static sqlx::migrate::Migrator) -> Option<TestDb>;
}
#[macro_export]
macro_rules! db_or_skip { () => { match $crate::testing::test_db(module_path!()).await { Some(d) => d, None => return } }; }
```

#### 4.2.3 sn-store

```rust
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BlobKey(pub [u8; 32]);
impl BlobKey { pub fn to_hex(&self) -> String; pub fn from_hex(s: &str) -> Option<BlobKey>; }
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ext { Jpg, M3u8, M4s, Mp4, Bin, Tar }       // stored as 1..6 in that order
impl Ext { pub fn as_str(self) -> &'static str; pub fn content_type(self) -> &'static str; pub fn as_i16(self) -> i16; pub fn from_i16(v: i16) -> Option<Ext>; }
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BlobName { pub key: BlobKey, pub ext: Ext }
impl BlobName {
    pub fn rel_path(&self) -> String;                    // "ab/cd/<64 hex>.<ext>"
    pub fn parse(s: &str) -> Option<BlobName>;           // "<64 hex>.<ext>"
    pub fn to_api(&self) -> String;                      // "<64 hex>.<ext>"
}

/// The secret is not zeroed on drop: no zeroize crate is in the dependency table.
pub struct KeyDeriver { /* secret: [u8; 32] */ }
impl KeyDeriver {
    pub fn new(secret: [u8; 32]) -> KeyDeriver;
    /// Reads or creates the 32 byte file by writing a temporary file and linking it into place, so racing callers share one secret.
    /// Unix: created 0600; an existing file readable by group or others is PermissionDenied. A wrong length is InvalidData.
    /// Temporary files of this secret older than one hour are removed.
    pub fn load_or_create(path: &std::path::Path) -> std::io::Result<KeyDeriver>;
    pub fn hasher(&self) -> KeyHasher;
    pub fn key_of_file(&self, path: &std::path::Path) -> std::io::Result<BlobKey>; // streams 64 KiB reads
}
pub struct KeyHasher { /* Hmac<Sha256> */ }
impl KeyHasher { pub fn update(&mut self, bytes: &[u8]); pub fn finish(self) -> BlobKey; }

#[derive(Debug, PartialEq, Eq)] pub enum PutOutcome { Stored, AlreadyPresent }
/// Also implements Display, std::error::Error and From<std::io::Error>. A refused source, prefix, range or link is Io(InvalidInput).
#[derive(Debug)] pub enum StoreError { NotFound, Io(std::io::Error) }
pub const MAX_READ_RANGE: u64 = 8 * 1024 * 1024; // the longest range read_range returns
pub trait BlobStore: Send + Sync + 'static {
    /// Moves a finished file into place under its name. Same name present: deletes src, AlreadyPresent.
    /// The store never checks that the bytes match the name; the caller derives the key with the KeyDeriver.
    /// src must be a regular file under staging/ or work/ that the server can open for writing (a symlink, junction, directory,
    /// other path, read only file or, on unix, a source with a foreign hard link is InvalidInput). A source path belongs to one
    /// put at a time: of two concurrent puts of the same path the second may fail, and no wrong answer results. The store root must be writable only by the server's account.
    /// The file is flushed, hard linked to a temporary name in staging/ that is checked, that name is hard linked (a link fails
    /// when the name exists) to the blob name, and the temporary name and the source are unlinked; on unix the shard
    /// directories are flushed too. After a crash a blob name never holds partial bytes. An interrupted put can leave a
    /// staging name that points at the blob's bytes, which the staging sweep removes.
    fn put_file<'a>(&'a self, name: BlobName, src: &'a std::path::Path) -> sn_core::BoxFut<'a, Result<PutOutcome, StoreError>>;
    /// The end is clamped to the blob size; an empty, reversed or past-the-end range gives no bytes; an absent blob is NotFound;
    /// a clamped range longer than MAX_READ_RANGE is InvalidInput. A shard directory that is a link is InvalidInput.
    fn read_range<'a>(&'a self, name: BlobName, range: std::ops::Range<u64>) -> sn_core::BoxFut<'a, Result<Vec<u8>, StoreError>>;
    fn delete<'a>(&'a self, name: BlobName) -> sn_core::BoxFut<'a, Result<(), StoreError>>; // absent is Ok
    /// At most 64 lower case hex characters, else InvalidInput. Ordered by key, then by the stored number of the extension.
    fn list_prefix<'a>(&'a self, hex_prefix: &'a str) -> sn_core::BoxFut<'a, Result<Vec<BlobName>, StoreError>>;
    /// A name of 1 to 128 characters from a-z0-9._- (lower case only, because NTFS folds case and `A` and `a` would share a file) that neither starts nor ends with a dot and is not a Windows device
    /// name is used as it is ({upload_id}.part and {random}.tmp fit when `random` is lower case hex). Any other name maps to '%' and 32 hex digits of its
    /// SHA-256, so distinct names never share a path and none leaves staging/.
    fn staging_path(&self, file_name: &str) -> std::path::PathBuf;
    fn work_dir(&self, job_id: sn_core::Id) -> std::path::PathBuf;
    fn blobs_root(&self) -> std::path::PathBuf;           // for the development media server and Caddy
}
pub struct FsStore { /* root */ }
impl FsStore { pub fn open(root: &std::path::Path) -> std::io::Result<FsStore>; } // creates blobs/, staging/, work/; a link among the shard directories is InvalidInput
impl BlobStore for FsStore;
pub fn media_url(public_media_prefix: &str, name: BlobName) -> String; // prefix + rel_path
```

#### 4.2.4 sn-jobs

```rust
pub struct NewJob { pub kind: &'static str, pub dedup_key: String, pub payload: serde_json::Value,
                    pub delay: std::time::Duration, pub owner_id: Option<sn_core::Id>, pub max_attempts: i32 }
#[derive(Debug, PartialEq, Eq)] pub enum EnqueueOutcome { Inserted(sn_core::Id), Duplicate }
#[derive(Debug, Clone)]
pub struct ClaimedJob { pub id: sn_core::Id, pub kind: String, pub payload: serde_json::Value, pub attempt: i32,
                        pub max_attempts: i32, pub lease_token: i64, pub owner_id: Option<sn_core::Id> }
#[derive(Debug, PartialEq, Eq)] pub enum LeaseStatus { Held, Lost }
/// Retryable: back off and run again until max_attempts. Permanent: deterministic, never retried.
/// RetryOnce (timeouts and kills): retried only if the job's `timeouts` column is 0, which fail() then sets to 1;
/// a second RetryOnce makes the job dead whatever its attempts. The same definition is used in section 4.11.
#[derive(Debug)] pub enum JobError { Retryable(String), RetryOnce(String), Permanent(String) }

#[derive(Clone)] pub struct JobQueue { /* pool, heartbeat pool, ids, metrics, owner hop cursors */ }
impl JobQueue {
    /// The heartbeat pool (2 connections) is built from the pool's connect options on first use.
    pub fn new(pool: sqlx::PgPool, ids: std::sync::Arc<sn_core::IdGen>, metrics: sn_core::Metrics) -> JobQueue;
    pub async fn enqueue(&self, conn: &mut sqlx::PgConnection, job: NewJob) -> Result<EnqueueOutcome, sqlx::Error>;
    /// Skips a job with an owner_id when that owner already has `per_owner` running jobs of any kind. Only media jobs set
    /// owner_id, so for them this is a cap on all of a user's running media jobs together. The cap is exact and the
    /// cost is bounded by `max`, not by the backlog (section 4.11). Each kind of `kinds` is claimed by statements on
    /// that kind alone, in the order given, until `max` jobs are claimed; the runner always passes one kind.
    pub async fn claim(&self, kinds: &[&'static str], lease: std::time::Duration, max: i64, per_owner: i64) -> Result<Vec<ClaimedJob>, sqlx::Error>;
    /// Renews only a lease that has not passed, on the heartbeat pool.
    pub async fn heartbeat(&self, job: &ClaimedJob, lease: std::time::Duration) -> Result<LeaseStatus, sqlx::Error>;
    pub async fn complete(&self, job: &ClaimedJob) -> Result<LeaseStatus, sqlx::Error>;
    /// Marks the job ready again or dead; when it becomes dead, runs handler.on_dead in the same transaction.
    /// When on_dead fails or panics, the transaction rolls back, `dead_hook_failures` is counted and the error returned;
    /// the third such failure marks the job dead without on_dead (section 4.11).
    pub async fn fail(&self, job: &ClaimedJob, err: &JobError, handler: &dyn JobHandler) -> Result<LeaseStatus, sqlx::Error>;
    /// Gives a running job back to ready at once without spending its attempt, recording `reason`; fenced by the
    /// lease token. For an attempt stopped from outside (a shutdown), never one that failed.
    pub async fn release(&self, job: &ClaimedJob, reason: &str) -> Result<LeaseStatus, sqlx::Error>;
    pub async fn reap_expired(&self) -> Result<u64, sqlx::Error>;
    /// Deletes at most 10,000 rows per statement, oldest finished first, until a statement deletes fewer.
    pub async fn purge_finished(&self, older_than: std::time::Duration) -> Result<u64, sqlx::Error>;
}
pub trait JobHandler: Send + Sync + 'static {
    fn kind(&self) -> &'static str;
    fn lease(&self) -> std::time::Duration;
    fn concurrency(&self) -> usize;
    fn per_owner(&self) -> i64;                         // i64::MAX when the kind has no owner cap
    fn min_retry_delay(&self) -> std::time::Duration { std::time::Duration::ZERO } // least wait before a retry (media.process_video: 30 s)
    fn run<'a>(&'a self, job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>>;
    /// Called at a shutdown past the drain limit for a dropped job once its drop finished, while the job still holds its
    /// lease, which is released after it returns; media removes the job's work folder. Nothing by default.
    fn stopped<'a>(&'a self, job: &'a ClaimedJob) -> sn_core::BoxFut<'a, ()> { Box::pin(async {}) }
    /// Runs inside the transaction that marks the job dead. Media marks its asset failed and enqueues media.settled here.
    fn on_dead<'a>(&'a self, conn: &'a mut sqlx::PgConnection, job: &'a ClaimedJob, last_error: &'a str) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>>;
}
pub struct Periodic { pub kind: &'static str, pub every: std::time::Duration }
pub const SHUTDOWN_DRAIN_LIMIT: std::time::Duration;   // 30 s
/// Besides the handlers, the runner itself calls reap_expired and records the queue depth every 30 s, and calls
/// purge_finished(7 days) every 24 h. On shutdown it stops claiming, waits at most SHUTDOWN_DRAIN_LIMIT for jobs in
/// flight, then drops the rest: each hands its handler's future to the blocking pool to be dropped there. Within
/// SHUTDOWN_RELEASE_LIMIT (2 s), for every dropped job side by side, it waits for the drop, runs handler.stopped and
/// then releases the lease without spending the attempt (JobQueue::release), before it returns; a job whose drop or
/// stopped did not finish keeps its lease until it passes, and is counted as abandoned. A job claimed with
/// attempt > max_attempts is failed Permanent("lease expired at max attempts") without running.
pub fn spawn_runner(queue: JobQueue, handlers: Vec<std::sync::Arc<dyn JobHandler>>, periodic: Vec<Periodic>,
                    shutdown: tokio::sync::watch::Receiver<bool>) -> tokio::task::JoinHandle<()>;
/// spawn_runner with the drain limit given; tests pass a short one.
pub fn spawn_runner_with_drain_limit(queue: JobQueue, handlers: Vec<std::sync::Arc<dyn JobHandler>>,
                    periodic: Vec<Periodic>, shutdown: tokio::sync::watch::Receiver<bool>,
                    drain_limit: std::time::Duration) -> tokio::task::JoinHandle<()>;
```

#### 4.2.5 sn-accounts

Authentication happens once per request in a middleware, never in an extractor, so that a rotated token can reach the response.

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum UserState { Active, PendingDeletion }
/// Why a session is refused now (Accounts::ended_sessions); the wiring maps it onto sn_hub::EndReason one to one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum SessionEnd { Ended, AccountPending }
#[derive(Clone, Debug)]
pub struct CurrentUser { pub user_id: sn_core::Id, pub dense_id: u32, pub session_id: sn_core::Id, pub session_created_at: sn_core::Timestamp,
                         pub role: sn_core::Role, pub is_minor: bool, pub state: UserState }
/// Put into request extensions by session_layer. user is None for a request without a valid session.
#[derive(Clone, Debug)] pub struct SessionContext { pub user: Option<CurrentUser> }
/// Reads SessionContext; 401 unauthenticated when user is None. Never touches the database.
impl<S: Send + Sync> axum::extract::FromRequestParts<S> for CurrentUser { type Rejection = sn_core::ApiError; }
pub struct MaybeUser(pub Option<CurrentUser>);
impl<S: Send + Sync> axum::extract::FromRequestParts<S> for MaybeUser { type Rejection = sn_core::ApiError; }
#[derive(Clone)] pub struct SessionToken(pub String); // 43 chars base64url of 32 random bytes

/// The middleware, mounted by sn-api around every /api/v1 route (section 4.4.4 gives the steps):
/// reads the sid cookie, authenticates and rotates, enforces the pending deletion allowlist, runs the handler,
/// and appends Set-Cookie for a rotated token unless the handler already set sid.
pub async fn session_layer(axum::extract::State(accounts): axum::extract::State<Accounts>,
                           req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response;
/// Routes a user pending deletion may still call.
pub const PENDING_DELETION_ALLOWED: &[(&str, &str)] = &[("GET", "/api/v1/me"), ("POST", "/api/v1/me/restore"), ("POST", "/api/v1/auth/logout")];

#[derive(Clone, Debug, serde::Serialize)]
pub struct UserBrief { pub id: sn_core::Id, pub username: String, pub display_name: String,
                       pub avatar: Option<sn_core::ImageRef>, pub is_private: bool }

#[derive(Clone)] pub struct Accounts { /* pool, ids, cfg, webauthn, argon2 permits, challenge cache, brief cache, limiter */ }
impl Accounts {
    /// metrics receives the hashing gate's gauges and counter (section 4.14). public_media_prefix is unused: avatars are stored
    /// as complete ImageRef values.
    pub fn new(pool: sqlx::PgPool, ids: std::sync::Arc<sn_core::IdGen>, cfg: &sn_core::AuthConfig,
               limiter: sn_core::RateLimiter, public_media_prefix: &str, metrics: sn_core::Metrics) -> Result<Accounts, String>;
    pub async fn authenticate(&self, cookie_token: &str) -> Result<Option<(CurrentUser, Option<SessionToken>)>, sn_core::ApiError>;
    pub async fn briefs(&self, ids: &[sn_core::Id]) -> Result<Vec<UserBrief>, sn_core::ApiError>; // missing ids omitted
    pub async fn id_by_username(&self, username: &str) -> Result<Option<sn_core::Id>, sn_core::ApiError>;
    pub async fn dense_of(&self, user_id: sn_core::Id) -> Result<Option<u32>, sn_core::ApiError>;
    pub async fn is_minor(&self, user_id: sn_core::Id) -> Result<bool, sqlx::Error>;
    pub async fn created_at(&self, user_id: sn_core::Id) -> Result<Option<sn_core::Timestamp>, sqlx::Error>;
    /// Step up (CONTEXT): Ok when `password` is the user's password, or when this session completed a passkey assertion through
    /// POST /me/step-up/passkey/finish within auth.step_up_window_minutes (sessions.stepped_up_at). A fresh session alone never
    /// counts. Else 403 step_up_required, or 401 invalid_credentials for a wrong password. A password check spends one unit of
    /// the user's step_up rate budget before its hash. A route that writes after a step up checks it again inside its
    /// transaction (the credential write rule of section 4.4.3).
    pub async fn step_up(&self, user: &CurrentUser, password: Option<&str>) -> Result<(), sn_core::ApiError>;
    /// The identity reset rule (ADR-49): step_up, and either the session is older than auth.identity_reset_session_hours
    /// (counted from its creation, whatever its token rotations) or `recovery_code` is one of the user's unused recovery codes.
    /// The code is consumed and `auth.recovery_used` (detail {"for":"identity_reset"}) is audited in a transaction of this call,
    /// under the credential write rule, before the caller's reset runs: a code is spent even when the reset then fails, so
    /// callers validate everything else first. A missing code on a young session is 403 step_up_required; a code that is not
    /// one of them is 401. The call spends one unit of the step_up budget: the password check's, or after a passkey step up the
    /// code check's.
    pub async fn step_up_for_reset(&self, user: &CurrentUser, password: Option<&str>, recovery_code: Option<&str>) -> Result<(), sn_core::ApiError>;
    /// step_up and step_up_for_reset returning what the step up rested on (StepUp, opaque), for a write of another crate
    /// (sn-devices' rotation and reset) that checks it again inside its own transaction with lock_for_step_up_write: the
    /// user row lock, the caller's session live, and the step up still valid, as the credential write rule of section
    /// 4.4.3 says; else 401 or 403.
    pub async fn step_up_checked(&self, user: &CurrentUser, password: Option<&str>) -> Result<StepUp, sn_core::ApiError>;
    pub async fn step_up_for_reset_checked(&self, user: &CurrentUser, password: Option<&str>, recovery_code: Option<&str>) -> Result<StepUp, sn_core::ApiError>;
    pub async fn lock_for_step_up_write(&self, conn: &mut sqlx::PgConnection, user: &CurrentUser, step_up: &StepUp) -> Result<(), sn_core::ApiError>;
    /// The user row lock, then the caller's session live, else 401; true when a passkey step up on the session is still
    /// within its window. The first call of every identity and device write of sn-devices without a step up.
    pub async fn lock_live_session(&self, conn: &mut sqlx::PgConnection, user: &CurrentUser) -> Result<bool, sn_core::ApiError>;
    /// The device the caller's session is bound to (sessions.device_id), and setting it, in the caller's transaction.
    pub async fn bound_device(&self, conn: &mut sqlx::PgConnection, user: &CurrentUser) -> Result<Option<sn_core::Id>, sn_core::ApiError>;
    pub async fn bind_device(&self, conn: &mut sqlx::PgConnection, user: &CurrentUser, device_id: Option<sn_core::Id>) -> Result<(), sn_core::ApiError>;
    /// Ends every live session of the user bound to one of `devices`, in the caller's transaction; returns their ids,
    /// whose sockets the caller closes after its commit.
    pub async fn end_device_sessions(&self, conn: &mut sqlx::PgConnection, user_id: sn_core::Id, devices: &[sn_core::Id]) -> Result<Vec<sn_core::Id>, sn_core::ApiError>;
    /// The identity key row written at sign up (identities table, migration 0001).
    pub async fn identity(&self, user_id: sn_core::Id) -> Result<Option<IdentityRow>, sqlx::Error>;
    /// Replaces the identity key in the caller's transaction; `rotation` carries the old key's signature and the new seq for a
    /// rotation, None for a reset. It does NOT verify the rotation signature, the session, the device or the reset rule. The
    /// caller, in the same transaction and in this order: locks the user row (SELECT 1 FROM users WHERE id = $1 FOR UPDATE),
    /// checks that its session is live, locks the identities row (SELECT ... FROM identities WHERE user_id = $1 FOR UPDATE),
    /// checks that its device is active, verifies the signature under the key it just read, then calls this; for a reset,
    /// step_up_for_reset comes first. replace_identity takes the same two locks again, refuses a seq other than current + 1
    /// with InvalidArgument, keeps reset_at on a rotation, clears the signature and the previous key and sets reset_at on a
    /// reset, clears rotation_due, and audits identity.rotated or identity.reset with {"seq":n}, so a rollback by the caller
    /// undoes the audit row too. An escrow other than 48 bytes is InvalidArgument; a user without an identity is RowNotFound.
    pub async fn replace_identity(&self, conn: &mut sqlx::PgConnection, user_id: sn_core::Id, new_key: &[u8; 32], escrow: &[u8],
                                  escrow_salt: &[u8; 16], rotation: Option<(&[u8; 64], i64)>) -> Result<(), sqlx::Error>;
    pub async fn set_avatar(&self, conn: &mut sqlx::PgConnection, user_id: sn_core::Id, media_id: Option<sn_core::Id>,
                            image: Option<&sn_core::ImageRef>) -> Result<(), sqlx::Error>;
    pub async fn set_restricted(&self, conn: &mut sqlx::PgConnection, user_id: sn_core::Id, restricted: bool) -> Result<(), sqlx::Error>;
    /// The lifecycle hooks (DECISIONS Revision 36). Each one that changes a user takes that user's row
    /// (SELECT ... FROM users WHERE id = $1 FOR UPDATE) first and no other users row. A caller passing its transaction
    /// may hold users rows of lower ids only (Revision 28's ascending order) and must not hold any row of sessions,
    /// passkeys, password_credentials, recovery_codes or identities, which every sign in path locks after the users row.
    /// The hook runs before the caller's audit append, never with the audit lock (pg_advisory_xact_lock(7001)) held: a sign
    /// in holds the users row and then appends its own audit row, so a caller that breaks this order deadlocks with it
    /// rather than waits (the sign in then answers 500).
    /// suspend: state 1, every session ended and every step up cleared; idempotent; RowNotFound for an unknown user.
    pub async fn suspend(&self, conn: &mut sqlx::PgConnection, user_id: sn_core::Id) -> Result<(), sqlx::Error>;
    /// state 2 and deletion_due_at = due (the caller's one clock read, answered as purge_at), every session ended and
    /// every step up cleared; a user already marked keeps the first due; a suspended user stays suspended and gets the
    /// due. RowNotFound for an unknown user.
    pub async fn mark_pending_deletion(&self, conn: &mut sqlx::PgConnection, user_id: sn_core::Id, due: sn_core::Timestamp) -> Result<(), sqlx::Error>;
    /// state 2 becomes 0 and the due is cleared; sessions are kept. RowNotFound for an unknown user or one with no
    /// deletion pending (POST /me/restore answers 404).
    pub async fn clear_pending_deletion(&self, conn: &mut sqlx::PgConnection, user_id: sn_core::Id) -> Result<(), sqlx::Error>;
    /// Step 8 of section 6.2 in a transaction of its own; idempotent (an unknown user is Ok and writes nothing).
    pub async fn purge_user(&self, user_id: sn_core::Id) -> Result<(), sqlx::Error>;
    /// The shape of Revision 36; no secret. RowNotFound for an unknown user.
    pub async fn export_user(&self, user_id: sn_core::Id) -> Result<serde_json::Value, sqlx::Error>;
    /// The hub's session check (section 4.2.11), in one query with = ANY, by the session layer's live rule and state
    /// check: AccountPending for every session of a user pending deletion, ended or live (the session layer still admits a
    /// live one on the three routes of PENDING_DELETION_ALLOWED, but the hub serves none of them), Ended for every other
    /// refusal, an unknown id included. A live session of an active user is left out.
    pub async fn ended_sessions(&self, session_ids: &[sn_core::Id]) -> Result<Vec<(sn_core::Id, SessionEnd)>, sqlx::Error>;
    /// CLI only (no route reaches it); one transaction with `role.granted`, no actor, detail {"role":"<role>"}. RowNotFound for an
    /// unknown user.
    pub async fn grant_role(&self, user_id: sn_core::Id, role: sn_core::Role) -> Result<(), sqlx::Error>;
    /// CLI only; 1 to 10,000 codes per call, else InvalidArgument; stores SHA-256 of each canonical code and audits
    /// `admin.invites_created` (no actor, object_type invite_batch, detail {"count":n}) in one transaction; returns the codes
    /// as shown, four groups of four.
    pub async fn create_invites(&self, count: u32) -> Result<Vec<String>, sqlx::Error>;
    pub fn handlers(&self) -> Vec<std::sync::Arc<dyn sn_jobs::JobHandler>>; // sessions.prune (section 4.11)
}
#[derive(Clone, Debug)]
pub struct IdentityRow { pub identity_key: [u8; 32], pub escrow: Vec<u8>, pub escrow_salt: [u8; 16], pub seq: i64,
                         pub rotation_signature: Option<[u8; 64]>, pub prev_identity_key: Option<[u8; 32]>,
                         pub reset_at: Option<sn_core::Timestamp>, pub created_at: sn_core::Timestamp }
pub fn session_cookie(token: &SessionToken, max_age_s: u64) -> axum::http::HeaderValue; // sid=..; Path=/; HttpOnly; Secure; SameSite=Lax
pub fn clear_session_cookie() -> axum::http::HeaderValue;
pub fn router<S>() -> axum::Router<S>
where S: Clone + Send + Sync + 'static, Accounts: axum::extract::FromRef<S>, sn_core::RateLimiter: axum::extract::FromRef<S>;
```

webauthn-rs 0.6.2 is MPL-2.0 with file level copyleft. The dependency spike built it on the development machine with default features: it uses RustCrypto (`crypto-glue`) and needs no OpenSSL (ADR-48).

#### 4.2.6 sn-media

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadPurpose { PostImage, PostVideo, ReelVideo, StoryVideo, Avatar, ChatAttachment, HistoryArchive, Backup } // stored 1..8 in that order
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaState { Uploaded, Processing, Ready, Failed, Deleted }
pub use sn_core::MediaView;
#[derive(Clone, Debug)]
pub struct MediaSummary { pub media_id: sn_core::Id, pub owner_id: sn_core::Id, pub purpose: UploadPurpose, pub state: MediaState,
                          pub duration_ms: Option<i32>, pub width: Option<i32>, pub height: Option<i32> }

#[derive(Clone)] pub struct Media { /* pool, store, keys, jobs, ids, cfg, metrics */ }
impl Media {
    pub fn new(pool: sqlx::PgPool, store: std::sync::Arc<dyn sn_store::BlobStore>, keys: std::sync::Arc<sn_store::KeyDeriver>,
               jobs: sn_jobs::JobQueue, ids: std::sync::Arc<sn_core::IdGen>, cfg: &sn_core::MediaConfig,
               public_media_prefix: &str, metrics: sn_core::Metrics) -> Media;
    /// Locks the rows FOR UPDATE, checks owner and purpose, sets attached_at. Err NotFound or ValidationFailed.
    pub async fn attach(&self, conn: &mut sqlx::PgConnection, owner: sn_core::Id, ids: &[sn_core::Id]) -> Result<Vec<MediaSummary>, sn_core::ApiError>;
    pub async fn views(&self, ids: &[sn_core::Id]) -> Result<Vec<MediaView>, sn_core::ApiError>; // order preserved
    pub async fn image_ref(&self, media_id: sn_core::Id) -> Result<Option<sn_core::ImageRef>, sqlx::Error>; // ready images only
    /// Decrements blob refcounts of every file of the asset, marks it deleted, returns the user's storage. Idempotent.
    pub async fn release(&self, conn: &mut sqlx::PgConnection, media_id: sn_core::Id) -> Result<(), sqlx::Error>;
    /// For chat and devices: the blob came from a completed upload of this owner with this purpose and is not yet registered.
    pub async fn claim_ciphertext(&self, conn: &mut sqlx::PgConnection, owner: sn_core::Id, name: sn_store::BlobName,
                                  purpose: UploadPurpose) -> Result<u64, sn_core::ApiError>; // byte size; marks the upload registered
    /// Gives back one registration of a ciphertext blob that `owner` claimed: sets `released_at` on the owner's oldest
    /// registered, unreleased upload of the blob, takes exactly its declared size off the owner's `user_storage.total_bytes`
    /// (never below 0) and one reference off the blob, in that order (the lock order of section 4.6), and answers the bytes
    /// freed. NotFound, with no counter or reference moved, when the owner holds no such registration: another user's blob,
    /// a blob never claimed, a registration released already. Of parallel releases of one registration exactly one wins;
    /// a blob registered twice is released one registration at a time.
    pub async fn release_blob(&self, conn: &mut sqlx::PgConnection, owner: sn_core::Id, name: sn_store::BlobName)
        -> Result<u64, sn_core::ApiError>;
    pub async fn add_blocked_hash(&self, conn: &mut sqlx::PgConnection, media_id: sn_core::Id, action_id: sn_core::Id) -> Result<(), sqlx::Error>;
    /// Evidence preservation: blob.gc keeps every file of these assets until `until`. Locks the assets' `blobs` rows FOR SHARE
    /// before inserting the hold rows (DESIGN 4.6), so blob.gc waits and then sees the hold.
    pub async fn hold(&self, conn: &mut sqlx::PgConnection, media_ids: &[sn_core::Id], report_id: sn_core::Id, until: sn_core::Timestamp) -> Result<(), sqlx::Error>;
    pub async fn purge_user(&self, user_id: sn_core::Id) -> Result<(), sqlx::Error>;
    pub async fn export_files(&self, user_id: sn_core::Id) -> Result<Vec<(String, sn_store::BlobName)>, sqlx::Error>; // (archive path, blob)
    /// media.video_enabled, ffmpeg and ffprobe found at start (`-version`), and the sandbox usable or allowed weak.
    pub fn video_available(&self) -> bool;
    pub fn handlers(&self) -> Vec<std::sync::Arc<dyn sn_jobs::JobHandler>>; // media.process_image, media.process_video, upload.gc, blob.gc
}
pub fn router<S>() -> axum::Router<S>
where S: Clone + Send + Sync + 'static, Media: axum::extract::FromRef<S>, sn_core::RateLimiter: axum::extract::FromRef<S>;

pub mod sandbox {
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct SandboxSpec { pub read_dirs: Vec<std::path::PathBuf>, pub write_dir: std::path::PathBuf, pub exec: std::path::PathBuf,
                             pub memory_bytes: u64, pub cpu_seconds: u64, pub file_bytes: u64, pub open_files: u64, pub no_new_processes: bool,
                             pub allow_weak: bool, pub log_denied: bool }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum SandboxLevel { Full, Weak }
    #[derive(Clone, Debug, PartialEq, Eq)] pub struct Confinement { pub level: SandboxLevel, pub detail: String }
    pub const CONFINE: &str = "confine"; pub const CONFINE_PROBE: &str = "confine-probe"; pub const EXIT_CONFINE_FAILED: i32 = 125;
    pub const LOG_DENIED_ENV: &str = "SN_SECCOMP_LOG_DENIED";
    pub type Launch = (std::path::PathBuf, Vec<std::ffi::OsString>);
    /// Confines the calling process (section 4.9.5) and reports what applied; a layer the kernel cannot apply makes the level
    /// Weak with the reason in the detail. Refuses a process with more than one thread. Other targets: nothing, level Weak.
    pub fn confine_self(spec: &SandboxSpec) -> Result<Confinement, String>;
    /// Confines with execute rights on `program` and its ELF interpreter, then execs it. Returns only on failure, including a
    /// level below what `spec.allow_weak` allows.
    pub fn confine_and_exec(spec: &SandboxSpec, program: &std::path::Path, args: &[std::ffi::OsString]) -> std::io::Error;
    /// Parses the spec from arguments, confines, refuses a level below what the spec allows.
    pub fn confine_from_args(args: &[std::ffi::OsString]) -> Result<Confinement, String>;
    /// The launcher modes `confine <spec> -- <program> <args>` and `confine-probe <spec>`; None for any other first argument.
    pub fn launcher_main(args: &[std::ffi::OsString]) -> Option<i32>;
    pub fn launcher_args(spec: &SandboxSpec, program: Option<&std::path::Path>) -> Vec<std::ffi::OsString>;
    pub fn parse_launcher_args(args: &[std::ffi::OsString]) -> Result<(SandboxSpec, Option<Launch>), String>;
    /// current_exe(); env SN_MEDIA_WORKER_BIN names another program only when allow_weak (development) or in this crate's
    /// own test build, so production never runs a program its environment names.
    pub fn launcher_program(allow_weak: bool) -> Result<std::path::PathBuf, String>;
    /// Runs `<launcher> confine-probe` once, with a 5 s timeout, and reads the confined process's own report; the parent never
    /// assumes a level.
    pub fn probe(allow_weak: bool) -> &'static Confinement;
    pub fn level(allow_weak: bool) -> SandboxLevel; // probe(allow_weak).level
    #[derive(Debug)] pub struct Prepared { /* spec, working directory, launcher */ }
    /// Checks directories and program, locates the launcher; other targets refuse a spec without allow_weak.
    pub fn prepare(spec: &SandboxSpec) -> Result<Prepared, String>;
    /// Linux: `<launcher> confine <spec> -- <program>`; other targets: the program. Environment cleared but for
    /// MALLOC_ARENA_MAX=2, working directory set to the job folder.
    pub fn command(prepared: &Prepared, program: &std::path::Path) -> tokio::process::Command;
    /// `<program> <mode> <spec>` for a program that confines itself (the image worker).
    pub fn self_confined_command(prepared: &Prepared, program: &std::path::Path, mode: &str) -> tokio::process::Command;
    pub const MAX_CHILD_FILE_BYTES: u64 = 64 << 20;
    /// Opens `root/relative` in a tree a confined child wrote, after the child exited: plain components only, every
    /// intermediate a real directory (no link, junction or reparse point), the file regular, one name on unix, at most
    /// MAX_CHILD_FILE_BYTES, opened without following a link and checked again. Every reader of a child written tree uses it.
    pub fn open_child_output(root: &std::path::Path, relative: &std::path::Path) -> std::io::Result<std::fs::File>;
}
pub mod worker {
    #[derive(serde::Serialize, serde::Deserialize, Debug)]
    pub struct ImageRequest { pub input: std::path::PathBuf, pub out_dir: std::path::PathBuf, pub max_pixels: u64,
                              pub max_input_bytes: u64, pub widths: Vec<u32>, pub jpeg_quality: u8, pub max_memory_bytes: u64 }
    #[derive(serde::Serialize, serde::Deserialize, Debug)]
    pub struct ImageOutput { pub name: String, pub file: String, pub width: u32, pub height: u32, pub byte_size: u64 }
    #[derive(serde::Serialize, serde::Deserialize, Debug)]
    pub struct ImageResult { pub width: u32, pub height: u32, pub thumbhash: Vec<u8>, pub outputs: Vec<ImageOutput> }
    #[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum FailCode { UnsupportedFormat, BadContainer, TooManyPixels, TooLarge, Corrupt, TooLong, NotVertical, NoVideoStream, Timeout, Killed,
                        Internal, TooSmall, FrameRateTooHigh }
    impl FailCode { pub fn is_deterministic(self) -> bool; } // all except Timeout, Killed, Internal
    #[derive(serde::Serialize, serde::Deserialize, Debug)]
    #[serde(tag = "t", rename_all = "snake_case")]
    pub enum WorkerResponse { Ok { result: ImageResult }, Err { code: FailCode, detail: String } }
    /// Pure, in-process. Called by the child and by unit tests, never by snd serve.
    pub fn process_image(req: &ImageRequest) -> Result<ImageResult, (FailCode, String)>;
    /// The request and reply protocol on stdin and stdout. Returns the process exit code.
    pub fn child_main(stdin: impl std::io::Read, stdout: impl std::io::Write) -> i32;
    /// Entry of `snd media-worker <confinement arguments>`: confines itself from its arguments before reading stdin,
    /// refuses below the allowed level with an `internal` reply (exit 2), then runs child_main.
    pub fn media_worker_main(args: &[std::ffi::OsString], stdin: impl std::io::Read, stdout: impl std::io::Write) -> i32;
    pub fn write_reply(stdout: &mut impl std::io::Write, response: &WorkerResponse) -> std::io::Result<()>;
    /// Parent side: refuses paths other than an absolute, normal `work/<job>/in/<file>` and `work/<job>/out`; spawns the
    /// program sandbox::launcher_program(cfg.allow_weak_sandbox) as `<program> media-worker <confinement
    /// arguments>` (sandbox::self_confined_command); writes the request, reads the reply, watches the output quota, kills on
    /// timeout, and checks the outputs on a blocking thread through the safe access path of section 4.9.5.
    /// Tests locate the program with Cargo's CARGO_BIN_EXE_<name>, which exists only for binaries of the test's own package:
    /// sn-media tests use CARGO_BIN_EXE_media-worker-test, and tests in sn-server use CARGO_BIN_EXE_snd. A test sets
    /// SN_MEDIA_WORKER_BIN by running itself again in a child copy of the test binary, because `std::env::set_var` is unsafe
    /// in edition 2024. No test reaches into another package's target directory.
    pub async fn run_image(cfg: &sn_core::MediaConfig, req: &ImageRequest) -> Result<ImageResult, (FailCode, String)>;
}
pub mod video {
    #[derive(Debug, Clone, PartialEq)]
    pub struct Probe { pub format_name: String, pub duration_ms: Option<u32>, pub width: u32, pub height: u32, pub rotation: i32,
                       pub video_index: u32, pub audio_index: Option<u32>, pub video_codec: String, pub stream_count: u32,
                       pub sample_aspect: (u32, u32), pub frame_rate_milli: u32 }
    #[derive(Debug, Clone, PartialEq)]
    pub struct Rung { pub name: &'static str, pub width: u32, pub height: u32, pub video_kbps: u32, pub audio_kbps: u32, pub profile: &'static str }
    pub fn parse_ffprobe_json(json: &[u8]) -> Result<Probe, (super::worker::FailCode, String)>;
    /// The only place video limits are checked (section 4.9.4): container, streams, duration (a known one up to
    /// max_duration_ms + 1,000 passes, an unknown one passes), stored and shown size, a side under 2 px, a frame rate above
    /// 120, and vertical for reels.
    pub fn check(probe: &Probe, purpose: super::UploadPurpose, max_duration_ms: u32) -> Result<(), (super::worker::FailCode, String)>;
    /// Each rung fits inside its box (720 x 1280, 480 x 854, 360 x 640, swapped for horizontal sources) keeping the shown aspect
    /// ratio (stored width times the sample aspect ratio, then the rotation), the bounding side exact and the other rounded to
    /// the nearest even number, never larger than the source. A source whose short side is under 360 px gets one rung "src"
    /// at its own shown size rounded down to even numbers, 450 kbit/s video, 48 kbit/s audio, profile "main". A source without
    /// an audio stream gets audio_kbps 0 on every rung; ffmpeg_args then leaves audio out.
    pub fn ladder(probe: &Probe) -> Vec<Rung>;
    /// The golden argument list is in section 4.9.4; `cut_ms` is media.max_video_duration_ms, `threads` min(4, cores).
    pub fn ffmpeg_args(input: &std::path::Path, out_dir: &std::path::Path, probe: &Probe, ladder: &[Rung], cut_ms: u32,
                       threads: u32) -> Vec<std::ffi::OsString>;
    pub async fn probe(cfg: &sn_core::MediaConfig, input: &std::path::Path) -> Result<Probe, (super::worker::FailCode, String)>;
    pub async fn transcode(cfg: &sn_core::MediaConfig, input: &std::path::Path, out_dir: &std::path::Path, probe: &Probe,
                           ladder: &[Rung]) -> Result<(), (super::worker::FailCode, String)>;
    /// Test helper: Some((ffmpeg, ffprobe)) when both are on PATH; else prints "SKIPPED <test>: ffmpeg not on PATH"
    /// and returns None, unless SN_REQUIRE_FFMPEG=1, then panics.
    pub fn ffmpeg_or_skip(test_path: &str) -> Option<(std::path::PathBuf, std::path::PathBuf)>;
}
```

#### 4.2.7 sn-graph

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Relationship { pub a_follows_b: bool, pub b_follows_a: bool, pub a_requested_b: bool, pub a_blocks_b: bool,
                          pub b_blocks_a: bool, pub a_mutes_b: bool }
/// Section 4.10.8. Denied is answered as 404 by every caller, so a block looks like a missing user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum MessagePermission { Accepted, Request, Denied }
#[repr(i16)] pub enum NotificationKind { Like = 1, Comment = 2, Follow = 3, FollowRequest = 4, FollowApproved = 5, Statement = 6, ReportDecision = 7 }
pub struct NewNotification { pub user_id: sn_core::Id, pub kind: NotificationKind, pub actor_id: Option<sn_core::Id>,
                             pub post_id: Option<sn_core::Id>, pub comment_id: Option<sn_core::Id>, pub statement_id: Option<sn_core::Id>,
                             pub report_id: Option<sn_core::Id> }

#[derive(Clone)] pub struct Graph { /* pool, ids, accounts, bus, caches, metrics */ }
impl Graph {
    pub fn new(pool: sqlx::PgPool, ids: std::sync::Arc<sn_core::IdGen>, accounts: sn_accounts::Accounts, bus: sn_core::Bus,
               cfg: &sn_core::SafetyConfig, metrics: sn_core::Metrics) -> Graph; // prune retention: cfg.notification_retention_days
    pub async fn relationship(&self, a: sn_core::Id, b: sn_core::Id) -> Result<Relationship, sqlx::Error>;
    /// Users the viewer blocks, users who block the viewer, users the viewer mutes. Cached for at most 10 minutes;
    /// sn-graph's block, unblock, mute, unmute and purge writers hold a guard on each set they change from before
    /// their commit until after it, so a set read before a commit is never cached after it (section 4.7.1).
    pub async fn hidden_set(&self, viewer: sn_core::Id) -> Result<std::sync::Arc<roaring::RoaringTreemap>, sqlx::Error>;
    /// Authors of `authors` whose posts the viewer may see (section 6 of THREAT-MODEL): public or followed, not hidden, not self excluded.
    pub async fn visible_authors(&self, viewer: Option<sn_core::Id>, authors: &[sn_core::Id]) -> Result<std::collections::HashSet<sn_core::Id>, sqlx::Error>;
    pub async fn followers_dense(&self, author_id: sn_core::Id) -> Result<std::sync::Arc<roaring::RoaringBitmap>, sqlx::Error>;
    pub async fn follower_counts(&self, authors: &[sn_core::Id]) -> Result<std::collections::HashMap<sn_core::Id, u64>, sqlx::Error>;
    pub async fn followee_ids(&self, viewer: sn_core::Id) -> Result<Vec<sn_core::Id>, sqlx::Error>;
    pub async fn may_message(&self, from: sn_core::Id, to: sn_core::Id) -> Result<MessagePermission, sqlx::Error>;
    /// For group adds: whether `minor` follows every user in `others` (section 4.10.8).
    pub async fn follows_all(&self, user: sn_core::Id, others: &[sn_core::Id]) -> Result<bool, sqlx::Error>;
    pub async fn adjust_post_count(&self, conn: &mut sqlx::PgConnection, user_id: sn_core::Id, delta: i64) -> Result<(), sqlx::Error>;
    /// Stores nothing and returns None when the actor is the user or a block stands between them; a like, follow,
    /// follow request or approval that repeats one from the same actor about the same post within 24 hours
    /// returns the earlier notification's id. Concurrent repeats add exactly one row: each takes
    /// pg_advisory_xact_lock(7004, the repeat folded to 31 bits) before its check (read committed callers).
    pub async fn notify(&self, conn: &mut sqlx::PgConnection, n: NewNotification) -> Result<Option<sn_core::Id>, sqlx::Error>;
    /// Step 4 of section 6.2 in one transaction: follows, requests, blocks and mutes either way, the notifications
    /// to and by the user, its counter row, and the others' counters; idempotent; the users row stays.
    pub async fn purge_user(&self, user_id: sn_core::Id) -> Result<(), sqlx::Error>;
    /// One repeatable read snapshot: following, followers, follow_requests_sent, follow_requests_received, blocks,
    /// mutes (each [{user_id, created_at}]), the notifications the inbox shows and counts; nothing others decided.
    pub async fn export_user(&self, user_id: sn_core::Id) -> Result<serde_json::Value, sqlx::Error>;
    pub fn handlers(&self) -> Vec<std::sync::Arc<dyn sn_jobs::JobHandler>>; // notifications.prune
}
/// The router publishes SocialEvent::Engaged { kind: Follow } after a follow commits (post_id None, author_id the followee) and
/// { kind: ProfileOpen } on GET /users/by-username/{username} for another user's profile.
pub fn router<S>() -> axum::Router<S>
where S: Clone + Send + Sync + 'static, Graph: axum::extract::FromRef<S>, sn_core::RateLimiter: axum::extract::FromRef<S>;
```

#### 4.2.8 sn-social

```rust
/// The port through which sn-social uses media. Implemented by sn-api over sn_media::Media; faked in sn-social's tests.
#[derive(Clone, Debug)]
pub struct AttachedMedia { pub media_id: sn_core::Id, pub purpose: String /* UploadPurpose snake_case */, pub ready: bool, pub failed: bool,
                           pub duration_ms: Option<i32>, pub width: Option<i32>, pub height: Option<i32> }
pub trait MediaForPosts: Send + Sync + 'static {
    fn attach<'a>(&'a self, conn: &'a mut sqlx::PgConnection, owner: sn_core::Id, ids: &'a [sn_core::Id])
        -> sn_core::BoxFut<'a, Result<Vec<AttachedMedia>, sn_core::ApiError>>;
    fn views<'a>(&'a self, ids: &'a [sn_core::Id]) -> sn_core::BoxFut<'a, Result<Vec<sn_core::MediaView>, sn_core::ApiError>>;
    fn image_ref<'a>(&'a self, media_id: sn_core::Id) -> sn_core::BoxFut<'a, Result<Option<sn_core::ImageRef>, sqlx::Error>>;
    fn release<'a>(&'a self, conn: &'a mut sqlx::PgConnection, media_id: sn_core::Id) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>>;
}
// Blocked hashes and evidence holds are not on this port: sn-safety calls sn_media::Media directly (it depends on sn-media).

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct Counts { pub likes: i64, pub comments: i64, pub views: i64, pub completions: i64 }
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct PostCounts { pub likes: i64, pub comments: i64 }
#[derive(Clone, Debug, serde::Serialize)]
pub struct PostView { pub id: sn_core::Id, pub author: sn_accounts::UserBrief, pub kind: String /* photo|video|reel|story */,
                      pub state: String /* processing|published|failed|removed */, pub caption: String, pub media: Vec<sn_core::MediaView>,
                      pub created_at: String, pub published_at: Option<String>, pub expires_at: Option<String> /* RFC 3339 */,
                      pub counts: PostCounts, pub liked: bool }
/// `GET /users/{user_id}/posts`: Page<PostView> plus, on the author's own first page only, their waiting and failed posts,
/// newest first, at most 50; the field is left out when empty, so an author with none gets the shape any viewer gets.
#[derive(serde::Serialize)]
pub struct ProfilePage { pub items: Vec<PostView>, pub next_cursor: Option<String>,
                         #[serde(skip_serializing_if = "Vec::is_empty")] pub unpublished: Vec<PostView> }
/// Only ever of a published post, so `feed_id` is never null.
#[derive(Clone, Copy, Debug)]
pub struct PostMeta { pub post_id: sn_core::Id, pub feed_id: sn_core::Id, pub author_id: sn_core::Id, pub kind: sn_core::PostKind,
                      pub restricted: bool, pub is_video: bool, pub caption_chars: i32 }
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetType { Unknown = 0, Post = 1, Comment = 2, User = 3, Message = 4, Note = 5, Instant = 6 }
// Stored in `reports.target_type` and the moderation tables and written in SQL: a number never moves
// and two targets never share one (a unit test in sn-social pins them).
#[derive(Debug)] pub struct RemovedContent { pub owner_id: sn_core::Id, pub media_ids: Vec<sn_core::Id> }

#[derive(Clone)] pub struct Social { /* pool, ids, accounts, graph, media, jobs, bus, counters, caches */ }
impl Social {
    pub fn new(pool: sqlx::PgPool, ids: std::sync::Arc<sn_core::IdGen>, accounts: sn_accounts::Accounts, graph: sn_graph::Graph,
               media: std::sync::Arc<dyn MediaForPosts>, jobs: sn_jobs::JobQueue, bus: sn_core::Bus, metrics: sn_core::Metrics) -> Social;
    pub fn spawn_counter_flusher(&self, every: std::time::Duration, shutdown: tokio::sync::watch::Receiver<bool>) -> tokio::task::JoinHandle<()>;
    pub fn counts(&self, post_id: sn_core::Id) -> Option<Counts>;         // flushed value plus pending delta; None when not in memory
    pub async fn load_counts(&self, ids: &[sn_core::Id]) -> Result<std::collections::HashMap<sn_core::Id, Counts>, sqlx::Error>;
    pub fn end_streams(&self);                                            // ends every counter stream at once, called at the drain's start
    pub fn record_view(&self, post_id: sn_core::Id, completed: bool);
    /// Visible posts only, order preserved, invisible ids dropped.
    pub async fn hydrate(&self, viewer: Option<&sn_accounts::CurrentUser>, ids: &[sn_core::Id]) -> Result<Vec<PostView>, sn_core::ApiError>;
    /// Moderators only: any state, any visibility.
    pub async fn hydrate_for_moderation(&self, ids: &[sn_core::Id]) -> Result<Vec<PostView>, sn_core::ApiError>;
    pub async fn post_meta(&self, ids: &[sn_core::Id]) -> Result<Vec<PostMeta>, sqlx::Error>;
    pub async fn not_interested(&self, viewer: sn_core::Id) -> Result<std::sync::Arc<roaring::RoaringTreemap>, sqlx::Error>; // post ids
    /// The SQL pull path: newest published non-story, non-restricted posts of the viewer's followees with feed_id < before.
    /// A window of the newest posts first, then one probe per followee below the window's end, which is the common path
    /// (a viewer's followees rarely fill a page from the newest 256 posts of everyone); all in one read only REPEATABLE READ
    /// transaction, so a publish between the statements cannot shift the window under the page. Posts the viewer marked
    /// not interested are left out inside each followee's probe, before its limit (Revision 45).
    pub async fn followee_posts(&self, viewer: sn_core::Id, before: Option<sn_core::Id>, limit: i64) -> Result<Vec<PostMeta>, sqlx::Error>;
    pub async fn author_posts(&self, author: sn_core::Id, kinds: &[sn_core::PostKind], before: Option<sn_core::Id>, limit: i64) -> Result<Vec<PostMeta>, sqlx::Error>;
    /// Public, published, non-restricted reels with feed_id >= since.
    pub async fn recent_public_reels(&self, since: sn_core::Id, limit: i64) -> Result<Vec<PostMeta>, sqlx::Error>;
    /// Followees with at least one unexpired story: (author, newest story feed_id, count).
    pub async fn story_authors(&self, followees: &[sn_core::Id]) -> Result<Vec<(sn_core::Id, sn_core::Id, i64)>, sqlx::Error>;
    /// The moderation hooks take the owner's users row before any content; one hook per transaction (the caller's contract: DECISIONS Revision 35).
    pub async fn remove_by_moderation(&self, conn: &mut sqlx::PgConnection, target_type: TargetType, target_id: sn_core::Id) -> Result<Option<RemovedContent>, sqlx::Error>;
    pub async fn restrict_post(&self, conn: &mut sqlx::PgConnection, post_id: sn_core::Id) -> Result<Option<sn_core::Id>, sqlx::Error>; // owner
    pub async fn media_of(&self, target_type: TargetType, target_id: sn_core::Id) -> Result<Vec<sn_core::Id>, sqlx::Error>;
    pub async fn owner_of(&self, target_type: TargetType, target_id: sn_core::Id) -> Result<Option<sn_core::Id>, sqlx::Error>;
    pub fn emit(&self, ev: sn_core::SocialEvent);
    pub async fn purge_user(&self, user_id: sn_core::Id) -> Result<(), sqlx::Error>;
    pub async fn export_user(&self, user_id: sn_core::Id) -> Result<serde_json::Value, sqlx::Error>;
    pub fn handlers(&self) -> Vec<std::sync::Arc<dyn sn_jobs::JobHandler>>; // media.settled, posts.sweep, story.expire, counters.reconcile
    pub fn periodic() -> Vec<sn_jobs::Periodic>; // posts.sweep every SWEEP_EVERY, story.expire hourly, counters.reconcile daily; sn-api passes these to spawn_runner
}
pub const SWEEP_EVERY: std::time::Duration; // 10 minutes
pub fn router<S>() -> axum::Router<S>
where S: Clone + Send + Sync + 'static, Social: axum::extract::FromRef<S>, sn_core::RateLimiter: axum::extract::FromRef<S>;
```

#### 4.2.9 sn-events

```rust
pub const FEATURES_V1: &[&str] = &["age_hours", "likes", "comments", "views", "completions", "author_followers", "is_video",
    "is_reel", "caption_chars", "viewer_follows_author", "viewer_author_likes_30d", "viewer_author_comments_30d",
    "position"];
#[derive(Clone, Debug)]
pub struct ImpressionItem { pub post_id: sn_core::Id, pub author_id: sn_core::Id, pub post_kind: sn_core::PostKind, pub position: i16,
                            pub score: Option<f32>, pub features: Option<Vec<f32>> } // features: FEATURES_V1 order, profiled only
pub struct RequestInfo { pub request_id: [u8; 16], pub profiled: bool }
pub struct ViewReport { pub request_id: [u8; 16], pub post_id: sn_core::Id, pub position: i16, pub dwell_ms: i32,
                        pub watch_ms: Option<i32>, pub video_duration_ms: Option<i32>, pub completed: bool }
#[derive(Clone, Copy, Debug, Default)]
pub struct Affinity { pub likes_30d: u32, pub comments_30d: u32 }

#[derive(Clone)] pub struct EventLog { /* pool, buffers, hourly totals, request map, affinity cache, metrics */ }
impl EventLog {
    /// The partition function fixes the retention (section 4.3.7), so nothing of cfg is read.
    pub fn new(pool: sqlx::PgPool, cfg: &sn_core::FeedConfig, metrics: sn_core::Metrics) -> EventLog;
    /// Issues a request id and remembers (request id -> user, session, wanted profiled) in memory for 1 hour; nothing
    /// is stored. Every id is listed under its session, and each user's sessions in a per-user index, which purge_user
    /// ends the user's ids through: it takes the map's lock for 8 sessions (at most 8,000 ids) at a time and leaves it
    /// for 100 us between, so another user's page never waits for all of a user's ids. Measured in the debug build
    /// with 400,000 ids of one user in 400 sessions: test `ending_many_ids_never_stalls_other_users` ended them in 0.34
    /// to 0.63 s with another user's page waiting 7 to 24 ms at worst; the gate's x03 and w05, purge_user with its
    /// deletes, took 0.48 to 0.87 s with the worst page and view 5.6 to 30.7 ms, where review pass 5 took 5.5 to 5.8 s
    /// (one run of seven took 3.5 s with a worst page of 168 ms, and its later purges failed on the database). For a user purged within 2 hours it returns an all zero id that is never remembered. The map expires each id 1 hour after issue, holds at most 1,000 live ids per session (a page every 3.6 s
    /// for an hour, which no person scrolling reaches; past it that session's oldest id goes) and 400,000 in all (more
    /// than twice the 169,200 pages of an hour at the peak of section 3.3; past it the oldest id goes). No admission
    /// policy: a fresh id is never refused or evicted ahead of older ones. RequestInfo.profiled says the request wants a
    /// profiled page; it becomes profiled only when log_impressions serves it profiled.
    pub fn issue_request(&self, viewer: &sn_accounts::CurrentUser, profiled: bool) -> RequestInfo;
    /// Profiled only when the request was issued to this session wanting a profiled page and no page of it was served
    /// non-profiled, req.profiled is true, the mode is ranked and the viewer is not a minor. A profiled page stores, per
    /// impression, viewer id, request id, exact ts, score and features, and makes the request profiled for this viewer.
    /// Any other page makes the request non-profiled for good and adds its number of impressions to the count of its
    /// hour, surface and mode as served (section 4.8.2); nothing else of it is stored, and only the in-memory map keeps
    /// its request id and post ids, to validate view reports.
    pub fn log_impressions(&self, viewer: &sn_accounts::CurrentUser, req: &RequestInfo, surface: sn_core::Surface,
                           mode: sn_core::FeedMode, model_version: &str, items: &[ImpressionItem]);
    /// Accepted only for request ids issued to this session, naming a post logged under that id. A request id remembers
    /// at most 1,000 posts; a report naming a post shown past that cap is ignored and counted in
    /// sn_events_views_ignored_total{reason="post_cap"}, and the rest of the batch is served. A post counts once per
    /// request id: a repeat is accepted and ignored (no row, no hook call). A view of a page profiled for this viewer is
    /// stored as a row at its exact time; any other adds one to the views of its hour, surface and mode as served. Calls
    /// the on_view hook, at once, for every report counted, profiled or not. A batch with any refused report is refused
    /// whole (422) and nothing is counted.
    pub fn record_views(&self, viewer: &sn_accounts::CurrentUser, reports: Vec<ViewReport>) -> Result<(), sn_core::ApiError>;
    /// sn-api wires this to Social::record_view (sn-events does not depend on sn-social). Set once.
    pub fn set_on_view(&self, hook: std::sync::Arc<dyn Fn(sn_core::Id, bool) + Send + Sync>); // (post_id, completed)
    /// Stored only when a profiled feed page produced it: a like, comment, not interested, share or save whose
    /// request_id is profiled for viewer (as is_profiled_request), naming a post that request id served. Follow, profile
    /// open, report and unlike never carry a request id (their routes take none), so they are never stored. Anything
    /// else is not logged either: an engagement from a non-profiled page, by a minor, from no page, naming another
    /// viewer's request id, or naming no post or a post the page never showed leaves no row. A post shown past the
    /// request id's cap of 1,000 remembered posts counts as never shown, and a request id more than 1 hour after its
    /// issue is unknown, so an engagement on either is dropped; a post from an earlier page of the same request id is
    /// still shown by it, so an engagement on it is stored.
    pub fn record_engagement(&self, viewer: sn_core::Id, post_id: Option<sn_core::Id>, author_id: sn_core::Id,
                             kind: sn_core::EngagementKind, request_id: Option<[u8; 16]>);
    /// True when request_id is live and its impressions were logged profiled for viewer: issued to a session of that
    /// user, who is not a minor, and no page of it served non-profiled. The bus carries the user id, not the session, so
    /// the check is on the user the issuing session belongs to.
    pub fn is_profiled_request(&self, viewer: sn_core::Id, request_id: &[u8; 16]) -> bool;
    /// Deletes every impression, view and engagement user_id made, written or still buffered, and forgets their cached
    /// affinity; the totals hold no viewer and stay. The purge calls it when an account is erased (section 6.2). In
    /// this order: it first ends every live request id issued to the user, served or not, and remembers the user as
    /// purged for 2 hours, twice an id's lifetime, checked at issue, at serve and in every record call, so nothing of
    /// theirs arriving later, under an old id or a new one, is stored; a call already deciding under an old id has
    /// pushed its rows before the end takes effect, and the next step drops them. Then it drops the user's buffered
    /// rows, then it deletes the stored ones. No window is left for anything that goes through the log; what is not
    /// reached is a row in an expired partition the owner detached (section 4.3.7). It holds the flusher's lock only to drop the buffered rows and wait out a
    /// flush in flight. A flush holds that lock for at most its budget of 10 s: each of its statements runs under a
    /// statement timeout of 5 s or what is left of the budget, whichever is less, and its one partition repair waits
    /// only for what is left. So the purge waits for a flush about 10 s at most, plus the commit of the statement
    /// running at the end of the budget (a commit time deferred trigger is outside the statement timeout; the gate
    /// measured a 7 s one run in full). Measured: behind a lock that blocks an insert, 4.7 s (the gate's x07 with a 40 s SHARE lock 4.67 s, test `purge_waits_for_a_stuck_flush_at_most_its_statement_timeout` with a 20 s one 4.70 s, each flush 5.0 s); behind a
    /// flush that keeps moving, every insert 4.5 s and none timed out (test `purge_waits_at_most_the_flush_budget`, the
    /// gate's z03), 9.76 s with the flush 10.01 s (z03: 9.65 s and 10.02 s, two chunks written and the rest owed); behind a flush repairing while another call holds the partition function
    /// (test `purge_wait_with_a_repair_stays_within_the_flush_budget`), 9.70 s with the flush 10.00 s. The rows a flush did not
    /// write stay owed in the buffers, and the purge drops the user's from them like any buffered row. It releases the lock before any delete, and then deletes one partition at a time,
    /// each in its own short transaction through the partition's (viewer_id, ts) index, so it never stalls the flusher
    /// or holds locks on many partitions at once. A partition holding no row of the user is only read, so a lock that
    /// blocks writes there does not hold the purge up. A partition holding rows of the user waits for its lock like
    /// any delete, for as long as the lock is held: the review measured 19.95 s behind an ACCESS EXCLUSIVE lock and 19.83 s
    /// behind a SHARE lock, each held 20 s. That wait is not bounded.
    pub async fn purge_user(&self, user_id: sn_core::Id) -> Result<(), sqlx::Error>;
    /// Per author counts of the viewer's likes and comments in 30 days, cached 10 minutes per viewer. Only engagements a
    /// profiled page produced are logged, so only profiled data is read; an unlike, never logged, takes no like back.
    pub async fn affinity(&self, viewer: sn_core::Id) -> Result<std::sync::Arc<std::collections::HashMap<sn_core::Id, Affinity>>, sqlx::Error>;
    pub fn spawn_listener(&self, rx: tokio::sync::broadcast::Receiver<sn_core::SocialEvent>) -> tokio::task::JoinHandle<()>;
    /// On an insert that fails because no partition covers the rows (SQLSTATE 23514), the flusher calls
    /// ensure_event_partitions(), calling again every 100 ms for up to 10 s while another call holds it, and retries the
    /// batch; it repairs at most once per flush, waiting only for what is left of the flush's budget, and adds the
    /// expired partitions the repair could not drop to sn_events_partition_drops_skipped_total. A flush has a budget of
    /// 10 s, and each insert runs in its own transaction under a statement timeout of 5 s or what is left of the
    /// budget, whichever is less. Each table is written on its own: impressions, views, engagements, then the totals.
    /// A batch that fails otherwise is retried once and then dropped and counted. A batch whose statement times out, or
    /// that finds the budget spent, is not retried: that batch and every later row of the same table stay owed in its
    /// buffer for the next flush (past 50,000 rows a buffer drops the newest and counts them), and the flush goes on
    /// with the next table, so one stuck or slow table never keeps the others from being written. The cells of the
    /// totals leave memory only when their insert succeeds; after any other outcome they go back to the counts and a
    /// later flush writes them. At shutdown no flush follows, so whatever the final flush could not write, rows of any
    /// table and cells alike, is dropped and counted in sn_events_dropped_total. The counts of an hour are
    /// written on the first flush after it ends, each rounded down to a multiple of 5; a cell that fewer than 5
    /// distinct users contributed to within its hour is dropped and counted, as one cell, in
    /// sn_events_dropped_total{reason="small_cell"}, and a cell already stored is skipped and counted as dropped
    /// (section 4.8.2). At shutdown the log closes
    /// first, so anything arriving during or after the final flush is dropped and counted in sn_events_dropped_total;
    /// the counts of the hour still running are dropped and counted (section 4.8.2).
    pub fn spawn_flusher(&self, every: std::time::Duration, shutdown: tokio::sync::watch::Receiver<bool>) -> tokio::task::JoinHandle<()>;
    pub fn handlers(&self) -> Vec<std::sync::Arc<dyn sn_jobs::JobHandler>>; // events.partitions
}
/// POST /events/views. In order: the session layer (401 without a session), the body limit (413), the JSON body (400
/// when malformed), then the session's event_views rate (429 with Retry-After; the body is read and parsed before this
/// check), then at most 100 reports and well formed request ids (422), then EventLog::record_views.
pub fn router<S>() -> axum::Router<S>
where S: Clone + Send + Sync + 'static, EventLog: axum::extract::FromRef<S>;   // POST /events/views
```

#### 4.2.10 sn-feed

```rust
#[derive(Debug, Clone, serde::Serialize)]
pub struct FeedPage { pub items: Vec<sn_social::PostView>, pub next_cursor: Option<String>, pub request_id: String, pub mode: sn_core::FeedMode }
#[derive(Debug, Clone, serde::Serialize)]
pub struct StoryTrayEntry { pub user: sn_accounts::UserBrief, pub latest_story_at: String, pub story_count: i64 }
#[derive(Clone)] pub struct Feed { /* graph, social, events, accounts, timelines, author lists, recent publish ring, popular cache, snapshots, cfg */ }
impl Feed {
    pub fn new(graph: sn_graph::Graph, social: sn_social::Social, events: sn_events::EventLog, accounts: sn_accounts::Accounts,
               cfg: &sn_core::FeedConfig, metrics: sn_core::Metrics) -> Feed;
    /// The stored mode defaults, the story authors and the serve time check, until the consumed crates offer them (DECISIONS Revision 34). Without it the feed fails closed.
    pub fn set_store(&self, store: std::sync::Arc<dyn FeedStore>);
    /// Turns stage 2 ranking on (section 4.7.3), called only when `rank.enabled`, with what `Stage2::load(&cfg.rank)` returned. With an `Err` ranking is on and has no model: every ranked request is served by the plain feed and counted. Set once.
    pub fn enable_stage2(&self, loaded: Result<Stage2, sn_rank::RankError>);
    pub fn spawn_listener(&self, rx: tokio::sync::broadcast::Receiver<sn_core::SocialEvent>) -> tokio::task::JoinHandle<()>;
    /// The mode of a request without `mode`: the stored default, lowered for a minor or while ranked is off.
    pub async fn default_mode(&self, viewer: &sn_accounts::CurrentUser, surface: sn_core::Surface) -> Result<sn_core::FeedMode, sn_core::ApiError>;
    pub async fn home(&self, viewer: &sn_accounts::CurrentUser, mode: sn_core::FeedMode, cursor: Option<&str>, limit: u32) -> Result<FeedPage, sn_core::ApiError>;
    pub async fn reels(&self, viewer: &sn_accounts::CurrentUser, mode: sn_core::FeedMode, cursor: Option<&str>, limit: u32) -> Result<FeedPage, sn_core::ApiError>;
    pub async fn story_tray(&self, viewer: &sn_accounts::CurrentUser) -> Result<Vec<StoryTrayEntry>, sn_core::ApiError>;
    /// Bench builds only (feature "bench"): forces the SQL pull path for baseline B-P1a.
    #[cfg(feature = "bench")] pub async fn home_sql_pull(&self, viewer: &sn_accounts::CurrentUser, cursor: Option<&str>, limit: u32) -> Result<FeedPage, sn_core::ApiError>;
}
pub trait FeedStore: Send + Sync + 'static {
    fn mode_defaults(&self, user_id: sn_core::Id) -> sn_core::BoxFut<'_, Result<Option<(sn_core::FeedMode, sn_core::FeedMode)>, sqlx::Error>>;
    fn story_authors<'a>(&'a self, followees: &'a [sn_core::Id]) -> sn_core::BoxFut<'a, Result<Vec<(sn_core::Id, sn_core::Id, i64)>, sqlx::Error>>;
    fn servable<'a>(&'a self, ids: &'a [sn_core::Id], followed_by: Option<sn_core::Id>) -> sn_core::BoxFut<'a, Result<std::collections::HashSet<sn_core::Id>, sqlx::Error>>;
}
pub struct PgFeedStore { /* pool */ }
impl PgFeedStore { pub fn new(pool: sqlx::PgPool) -> PgFeedStore; }
impl FeedStore for PgFeedStore {}
/// The loaded stage 2: a `sn_rank::Ranker`, the nearest item retrieval when both vector files exist, the budget and the model version `ranked-<hash>`.
pub struct Stage2 { /* ranker, retriever, budget, model */ }
impl Stage2 {
    pub fn new(ranker: sn_rank::Ranker, retriever: Option<sn_rank::Retriever>, budget: std::time::Duration, model: impl AsRef<str>) -> Stage2;
    /// Reads `[rank]` once: the value model, one `model_<event>.txt` (the recipe names: `completed`, `rewatch`, `shared`, `commented`, `fast_skip`, `not_interested`) for each event whose weight is not 0 (13 features each), and `user_vectors.snv` with `item_vectors.snv`, both: without them there is no profile for Reels, so models alone are an error and the server is in the missing state. Any failure is an error and nothing partial is kept.
    pub fn load(cfg: &sn_core::RankConfig) -> Result<Stage2, sn_rank::RankError>;
    pub fn model_version(&self) -> &str;
}
pub const MAX_FANOUT_THRESHOLD: u32 = 250_000;
pub const MAX_LIMIT: u32 = 50;
pub fn router<S>() -> axum::Router<S>
where S: Clone + Send + Sync + 'static, Feed: axum::extract::FromRef<S>, sn_core::RateLimiter: axum::extract::FromRef<S>;
```

#### 4.2.11 sn-hub

```rust
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Envelope { pub conversation_id: sn_core::Id, pub seq: i64, pub sender_device_id: sn_core::Id,
                      pub content_type: String /* application | proposal | commit */, pub epoch: i64,
                      pub mls_message: String /* base64 */,
                      pub declared: Option<serde_json::Value> /* {"adds":[Id],"removes":[Id]} */, pub created_at: String }
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct WelcomeView { pub id: sn_core::Id, pub conversation_id: sn_core::Id, pub commit_seq: i64, pub welcome: String }
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerFrame {
    Ready { server_time: String },
    Ping,
    Msg { envelope: Envelope },
    Fetch { conversation_id: sn_core::Id, seq: i64 },     // sent instead of Msg when the envelope is over chat.ws_push_max_bytes
    Welcome { welcome: WelcomeView },
    PendingAdd { conversation_id: sn_core::Id, device_id: sn_core::Id, user_id: sn_core::Id, readd: bool },
    PendingRemoval { conversation_id: sn_core::Id, device_ids: Vec<sn_core::Id> },
    MemberLeft { conversation_id: sn_core::Id, user_id: sn_core::Id },
    Conversation { conversation: serde_json::Value /* Conversation shape, section 4.4.2 */ },
    Presence { user_id: sn_core::Id, online: bool },
    Typing { conversation_id: sn_core::Id, user_id: sn_core::Id },
    Resync,
}
#[derive(Clone, Debug, serde::Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientFrame {
    Hello { device_id: Option<sn_core::Id> },
    Pong,
    Ack { conversation_id: sn_core::Id, device_id: sn_core::Id, seq: i64 },
    Typing { conversation_id: sn_core::Id, device_id: sn_core::Id },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct CloseCode(pub u16);
impl CloseCode { pub const GOING_AWAY: CloseCode = CloseCode(1001); pub const UNSUPPORTED: CloseCode = CloseCode(1003);
                 pub const TOO_BIG: CloseCode = CloseCode(1009); pub const IDLE: CloseCode = CloseCode(4000);
                 pub const QUEUE_FULL: CloseCode = CloseCode(4001); pub const SESSION_ENDED: CloseCode = CloseCode(4002);
                 pub const FORBIDDEN_DEVICE: CloseCode = CloseCode(4003); pub const POLICY: CloseCode = CloseCode(1008);
                 pub const SUPERSEDED: CloseCode = CloseCode(4004); pub const INTERNAL: CloseCode = CloseCode(1011);
                 pub const TRY_AGAIN_LATER: CloseCode = CloseCode(1013); pub const ACCOUNT_PENDING: CloseCode = CloseCode(4005); }
                 // what each means to a client: section 4.5.1
impl ServerFrame { pub fn name(&self) -> &'static str; } // its `t`, the label of ws_frames_sent_total
/// Given session ids, returns those that have ended and why, in one query. Asked for the sessions of the hellos of each 100 ms
/// window before their ready (a hello still alone after 10 ms, with no hello check in flight, is asked for then), one hello check
/// at a time: hellos that come while one runs make the next, asked when it ends. Then once per 30 s tick for every session
/// holding a socket past on_connect. Each call is cut off after 5 s; a failed, panicking or timed out call closes nobody (counted
/// in ws_session_check_failures_total, a panic also in ws_session_check_panics_total, warned once a minute and counted in
/// ws_session_check_warnings_total). While the clock's last check, which covers every active session, failed, a socket past
/// on_connect that no answered check has confirmed for HubConfig::unconfirmed_close is closed with 1013 at a moment of its own:
/// its last confirmation, plus the limit, plus a jitter of its own within 60 s, checked every second whether the check fails at
/// once or runs to its 5 s limit: the clock's check runs as a task of its own, one in flight at most, beside the round that
/// closes. A clock that ends while its hub lives starts again at once, counted in ws_clock_restarts_total, warned about,
/// and checks on its first round. The clock's next answer stops those closes; a
/// hello's check confirms the sessions it asked about and changes nothing else. A hello queued behind a stalled check waits
/// up to about 10 s, and is let in should its check fail or its checker end.
pub type SessionCheck = std::sync::Arc<dyn Fn(Vec<sn_core::Id>) -> sn_core::BoxFut<'static, Result<Vec<(sn_core::Id, EndReason)>, String>> + Send + Sync>;
/// Ended (ended, expired, idle, gone, or the user suspended): 4002. AccountPending (the user is pending deletion): 4005.
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum EndReason { Ended, AccountPending }
pub trait InboundHandler: Send + Sync + 'static {
    /// Must check that device_id, when Some, belongs to user and is certified and not revoked; Err closes with the code (4003).
    /// Bounded at 10 s, then 1013. on_frame works on one frame at a time beside the socket's loop, 16 more wait, then 1008; it
    /// has no time bound and is dropped when the socket ends, so it must be cancel safe. on_disconnect is bounded at 5 s and runs
    /// for every socket whose on_connect succeeded. A panic is caught: in on_frame it closes 1011 and on_disconnect runs; in
    /// on_connect it closes 1011 and on_disconnect does not run, since the socket never connected; in on_disconnect it is
    /// caught and logged. A panic may come at any await of a call, so a handler must leave its state consistent on unwind.
    fn on_connect<'a>(&'a self, user: &'a sn_accounts::CurrentUser, device_id: Option<sn_core::Id>) -> sn_core::BoxFut<'a, Result<(), CloseCode>>;
    /// Called only after on_connect succeeded; the frame's device_id must equal the connection's device id or the frame is dropped.
    fn on_frame<'a>(&'a self, user: &'a sn_accounts::CurrentUser, device_id: Option<sn_core::Id>, frame: ClientFrame) -> sn_core::BoxFut<'a, ()>;
    fn on_disconnect<'a>(&'a self, user_id: sn_core::Id, device_id: Option<sn_core::Id>) -> sn_core::BoxFut<'a, ()>;
}
#[derive(Clone)] pub struct Hub { /* per socket bounded queues, per user, session, device and address indexes */ }
/// max_connections: sockets in the whole hub, past which the upgrade answers 503 (`DEFAULT_MAX_CONNECTIONS`, 20,000); one client
/// address may hold a tenth of it, past which 429. unconfirmed_close: `hub.unconfirmed_close_minutes`, default 10 minutes.
#[derive(Clone, Copy, Debug)] pub struct HubConfig { /* private: max_connections, unconfirmed_close */ }
impl HubConfig {
    /// Err outside 1 to 1,000,000 sockets or 1 minute to 24 hours: 0 lets no socket open or closes every healthy one at once,
    /// and a huge limit once overflowed the clock's arithmetic.
    pub fn new(max_connections: usize, unconfirmed_close_minutes: u64) -> Result<HubConfig, String>;
    pub fn max_connections(&self) -> usize;
    pub fn unconfirmed_close(&self) -> std::time::Duration;
}
impl Default for HubConfig { /* 20,000 sockets, 10 minutes */ }
impl Hub {
    pub fn new(metrics: sn_core::Metrics, public_origin: &str, session_check: SessionCheck, config: HubConfig) -> Hub;
    /// false: offline, the socket's queue full and the socket closed, or the frame's JSON over 1 MiB (refused and counted
    /// in ws_frames_too_big_total, the socket left open).
    pub fn send_to_device(&self, device_id: sn_core::Id, frame: ServerFrame) -> bool;
    pub fn send_to_user(&self, user_id: sn_core::Id, frame: ServerFrame) -> usize;   // connections reached
    pub fn online(&self, user_id: sn_core::Id) -> bool;
    pub fn device_online(&self, device_id: sn_core::Id) -> bool;
    pub fn connection_count(&self) -> usize;
    /// Close at once with 4002 every socket of the session, or of the user; for the code that ends sessions. Return the sockets told.
    pub fn close_session(&self, session_id: sn_core::Id) -> usize;
    pub fn close_user(&self, user_id: sn_core::Id) -> usize;
    /// Close at once with `code` every socket of the user; a deletion request passes 4005 ACCOUNT_PENDING.
    pub fn close_user_with(&self, user_id: sn_core::Id, code: CloseCode) -> usize;
    /// Close at once with `code` every socket whose hello named this device, on_connect still running or not, for a revoked
    /// device (4003). Returns the sockets told.
    pub fn close_device(&self, device_id: sn_core::Id, code: CloseCode) -> usize;
    /// Shutdown, before the server's drain: new upgrades answer 503 and every socket is told to close with 1001. A socket's close
    /// frame gets CLOSE_GRACE (5 s), then 1 s to read off what the client still sends, then on_disconnect its 5 s; a client that
    /// reads nothing is dropped without its close frame. Waits at most grace; returns the socket tasks still running.
    pub async fn close_all(&self, grace: std::time::Duration) -> usize;
}
/// GET /api/v1/ws. Requires an Origin header equal to http.public_origin (else 403 before upgrade). Runs hello, ping and idle close,
/// the 16 KiB cap on client frames, the per user, per session and per address caps and the 256 frame queue.
/// The session layer's own answers come first. Then the hub's, before the upgrade, in order: 405 first among them, with
/// Allow: GET, for a method other than GET, HEAD included; 403 for a missing, repeated or
/// foreign Origin; 401 without a session; 400 unless HTTP/1.1 with the Connection token upgrade and the Upgrade token websocket;
/// 426 with Sec-WebSocket-Version: 13 unless exactly one Sec-WebSocket-Version, equal to 13; 400 unless exactly one
/// Sec-WebSocket-Key, decoding to 16 bytes; 429 past 4 sockets of one session waiting for hello, 10 of one user waiting, 100 of
/// one address waiting, or a tenth of max_connections from one address (the trusted client address, an IPv6 address counted as
/// its /64); 503 after close_all or past max_connections.
/// Needs ConnectInfo<SocketAddr> and a server that serves connections with upgrades.
pub fn router<S>(handler: std::sync::Arc<dyn InboundHandler>) -> axum::Router<S>
where S: Clone + Send + Sync + 'static, Hub: axum::extract::FromRef<S>;
```

Until `sn-chat` exists (milestone 5), `sn-api` mounts the hub with `NoChatYet`, whose `on_connect` refuses any `device_id` and accepts `None`.

The hub swaps no `msg` for `fetch`: it knows no `chat.ws_push_max_bytes`, so the sender (`sn-chat`) builds the `fetch` frame. A device may hold several sockets (one per tab); `send_to_device` queues on each and is true when any took the frame. Eviction is decided when a socket gets past `on_connect`, never before: a session at its 4 gives up its own oldest, and with the user at 10, a session takes a place from another session only while that one holds at least two more than its own; otherwise it closes its own oldest; a session holding none takes from the largest, the largest being the session holding the most, a tie going to the one whose newest socket is the most recent; each closes the oldest socket of the session it takes from with 4004, so a user never holds more than 10 active sockets and a session holding none is let in. A stolen session churns its own sockets rather than the owner's: it can take at most 2 places from an owner holding all ten. `online` and `device_online` count only sockets past `hello`, and a socket leaves the registry before `on_disconnect` runs. `on_disconnect` is called only for a socket whose `on_connect` succeeded.

#### 4.2.12 sn-devices

```rust
#[derive(Clone, Debug, serde::Serialize)]
pub struct OwnDevice { pub id: sn_core::Id, pub name: String, pub signature_key: String, pub certificate: Option<String>,
                       pub issued_at_ms: Option<i64>, pub expires_at_ms: Option<i64>, pub created_at: String,
                       pub state: String /* pending | active | revoked */, pub identity_seq: Option<i64> }
#[derive(Clone, Debug, serde::Serialize)]
pub struct PublicDevice { pub id: sn_core::Id, pub signature_key: String, pub certificate: String, pub issued_at_ms: i64, pub expires_at_ms: i64 }
/// identity_seq starts at 1 and grows by one per rotation; prev_identity_key and rotation_signature are set after a rotation.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Directory { pub user_id: sn_core::Id, pub identity_key: String, pub identity_seq: i64, pub prev_identity_key: Option<String>,
                       pub rotation_signature: Option<String>, pub rotation_due: bool, pub identity_reset_at: Option<String>,
                       pub devices: Vec<PublicDevice> }
#[derive(Clone, Debug)]
pub struct DeviceRow { pub id: sn_core::Id, pub user_id: sn_core::Id, pub signature_key: [u8; 32], pub certified: bool, pub revoked: bool }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyPackageHead { pub cipher_suite: u16, pub signature_key: Vec<u8>, pub identity: Vec<u8>, pub not_before: u64, pub not_after: u64 }
/// Reads an MLSMessage of wire format mls_key_package (RFC 9420 sections 6, 7.2 and 10) up to the leaf node's lifetime
/// (seconds since the Unix epoch). At most 4,096 bytes; vector lengths in their shortest form of at most 4 bytes; basic
/// credentials only. Allocates only the two fields it returns (DECISIONS Revision 47).
pub fn parse_key_package_head(bytes: &[u8]) -> Result<KeyPackageHead, String>;
/// The exact bytes an identity key signs for a device: b"sn-device-cert-v2" || user_id be8 || device_id be8 || signature_key 32
/// || issued_at_ms be8 || expires_at_ms be8. expires_at_ms - issued_at_ms is at most 14 days (chat.certificate_days).
pub fn certificate_message(user_id: sn_core::Id, device_id: sn_core::Id, signature_key: &[u8; 32], issued_at_ms: i64, expires_at_ms: i64) -> Vec<u8>;
/// The exact bytes the old identity key signs to hand over to a new one:
/// b"sn-identity-rotation-v1" || user_id be8 || new_seq be8 || new_identity_key 32.
pub fn rotation_message(user_id: sn_core::Id, new_seq: i64, new_identity_key: &[u8; 32]) -> Vec<u8>;

#[derive(Clone)] pub struct Devices { /* pool, ids, accounts, graph, media, hub, cfg, metrics */ }
impl Devices {
    pub fn new(pool: sqlx::PgPool, ids: std::sync::Arc<sn_core::IdGen>, accounts: sn_accounts::Accounts, graph: sn_graph::Graph,
               media: sn_media::Media, hub: sn_hub::Hub, cfg: &sn_core::ChatConfig, metrics: sn_core::Metrics) -> Devices;
    pub async fn device(&self, device_id: sn_core::Id) -> Result<Option<DeviceRow>, sqlx::Error>;
    /// Ok only when the device exists, belongs to user, is certified and not revoked, and its certificate is unexpired, at the
    /// current identity seq and verifies under the current key now; else NotFound. The hub's device check at connect.
    pub async fn owned_active(&self, user_id: sn_core::Id, device_id: sn_core::Id) -> Result<DeviceRow, sn_core::ApiError>;
    /// Lists only devices certified at the current identity seq, not revoked, not expired, whose stored certificate verifies
    /// under the current key at the time of the read; a row that fails is left out and logged. No visibility check.
    pub async fn directory(&self, user_id: sn_core::Id) -> Result<Option<Directory>, sqlx::Error>;
    /// Takes one one-time key package of the device (FOR UPDATE SKIP LOCKED) and deletes it in the caller's transaction,
    /// or the last-resort one, which is kept. The statement that takes it also requires the device live (certified, not
    /// revoked, at the current identity seq, certificate unexpired), so it serves nothing of another device whoever calls
    /// it, and it locks no device row. A one-time package whose lifetime has ended is deleted and the next taken; an
    /// expired last-resort package is not served (DECISIONS Revision 47).
    pub async fn take_key_package(&self, conn: &mut sqlx::PgConnection, device_id: sn_core::Id) -> Result<Option<Vec<u8>>, sqlx::Error>;
    /// Subscribes chat to device lifecycle: revocation and new certified devices (sn-api wires it to sn-chat).
    pub fn set_on_device_change(&self, hook: std::sync::Arc<dyn Fn(DeviceChange) -> sn_core::BoxFut<'static, ()> + Send + Sync>);
    /// Step 1 of section 6.2 in one transaction: the users row FOR UPDATE first, then the identities row, then the backup,
    /// the devices (their key packages and history transfers cascade) and the identity. Idempotent.
    pub async fn purge_user(&self, user_id: sn_core::Id) -> Result<(), sqlx::Error>;
    /// {"devices":[{"id","name","state","created_at","certified_at","revoked_at"}]}; no key and no certificate.
    pub async fn export_user(&self, user_id: sn_core::Id) -> Result<serde_json::Value, sqlx::Error>;
    pub fn handlers(&self) -> Vec<std::sync::Arc<dyn sn_jobs::JobHandler>>; // devices.gc
}
/// A reset is told as IdentityReset alone (every device of the user is revoked); a rotation as IdentityRotated and one
/// Revoked per device it revoked; a certificate as Certified only the first time a device is certified.
#[derive(Clone, Debug)]
pub enum DeviceChange { Certified { user_id: sn_core::Id, device_id: sn_core::Id }, Revoked { user_id: sn_core::Id, device_id: sn_core::Id },
                        IdentityRotated { user_id: sn_core::Id }, IdentityReset { user_id: sn_core::Id } }
pub fn router<S>() -> axum::Router<S>
where S: Clone + Send + Sync + 'static, Devices: axum::extract::FromRef<S>, sn_core::RateLimiter: axum::extract::FromRef<S>;
```

`DeviceChange` is delivered through a hook stored in a `OnceLock`, set by `sn-api` at build. The hook is in memory and called after commit. The durable record is the `pending_removals` and `pending_device_adds` rows, which `sn-chat` also reconciles every minute (job `chat.reconcile`), so a crash between commit and hook loses nothing.

#### 4.2.13 sn-chat

```rust
pub mod mls_header {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum WireFormat { Public = 1, Private = 2, Welcome = 3, GroupInfo = 4, KeyPackage = 5 }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum ContentType { Application = 1, Proposal = 2, Commit = 3 }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MlsHeader { pub wire_format: WireFormat, pub group_id: Vec<u8>, pub epoch: u64, pub content_type: ContentType }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum HeaderError { Truncated, BadVersion(u16), BadWireFormat(u16), BadContentType(u8), BadSender(u8), VarintTooLong, NotAGroupMessage, TooLarge }
    /// Reads only the RFC 9420 section 6 framing: version, wire_format, group_id, epoch, content_type. Input at most 512 KiB.
    pub fn parse(bytes: &[u8]) -> Result<MlsHeader, HeaderError>;
}
#[derive(Clone)] pub struct Chat { /* pool, ids, accounts, graph, devices, media, hub, cfg */ }
impl Chat {
    pub fn new(pool: sqlx::PgPool, ids: std::sync::Arc<sn_core::IdGen>, accounts: sn_accounts::Accounts, graph: sn_graph::Graph,
               devices: sn_devices::Devices, media: sn_media::Media, hub: sn_hub::Hub, cfg: &sn_core::ChatConfig, metrics: sn_core::Metrics) -> Chat;
    pub async fn is_member(&self, user_id: sn_core::Id, conversation_id: sn_core::Id) -> Result<bool, sqlx::Error>;
    /// For message reports: the stored envelope at (conversation, seq) if still retained.
    pub async fn envelope(&self, conversation_id: sn_core::Id, seq: i64) -> Result<Option<(sn_core::Id, i64, Vec<u8>)>, sqlx::Error>; // (sender device, epoch, body)
    pub async fn on_device_change(&self, change: sn_devices::DeviceChange) -> Result<(), sqlx::Error>;
    pub async fn purge_user(&self, user_id: sn_core::Id) -> Result<(), sqlx::Error>;
    pub async fn export_user(&self, user_id: sn_core::Id) -> Result<serde_json::Value, sqlx::Error>; // conversation ids and membership, never ciphertext
    pub fn handlers(&self) -> Vec<std::sync::Arc<dyn sn_jobs::JobHandler>>; // chat.gc, chat.reconcile; `collector()` is chat.gc alone, scheduled whatever `chat.enabled` says
}
impl sn_hub::InboundHandler for Chat; // device ownership on connect, ack with ownership check, typing relay, presence
pub fn router<S>() -> axum::Router<S>
where S: Clone + Send + Sync + 'static, Chat: axum::extract::FromRef<S>, sn_core::RateLimiter: axum::extract::FromRef<S>;
```

#### 4.2.14 sn-mls (client crypto, native and wasm32)

The native API is used by tests and by `sn-bench`. The `wasm` module wraps every function with the same name, `&str` and `&[u8]` arguments, and `Result<_, wasm_bindgen::JsError>`; the functions of `stream` are named `stream_random_key`, `stream_derive_key`, `stream_seal` and `stream_open`, the stream classes are `StreamSealer` and `StreamOpener`, and i64 and u64 are BigInt in JavaScript. JSON strings carry structured results, so the JS side needs no extra bindings. The crate documentation lists what each function returns. `MlsClient` keeps OpenMLS state in sn-mls's own storage, which uses the keys and values of openmls_memory_storage 0.6.0 and returns an error wherever that crate unwraps, so a crafted saved state returns `MlsError` instead of stopping the client (section 4.10.9).

```rust
#[derive(Debug)] pub enum MlsError { Codec(String), Crypto(String), State(String), UnknownGroup, Input(String), Untrusted(String), NotAccepted(String) } // NotAccepted: a proposal
pub const CIPHERSUITE: u16 = 0x0001; // MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519

// identity and device certificates (section 4.10.2)
pub fn generate_identity() -> Result<String, MlsError>;                              // {"seed":"<b64 32>","public":"<b64 32>"}
pub fn recovery_key_generate() -> String;                                             // 52 Crockford base32 chars, 256 bits
pub fn recovery_key_parse(text: &str) -> Result<[u8; 32], MlsError>;                  // ignores spaces, hyphens and case; refuses I, L, O, U
                                                      // the 52 digits are the 256 bit big-endian number, so the first is 0 or 1
pub fn seal_identity_escrow(seed: &[u8], recovery_key: &[u8; 32], salt: &[u8; 16]) -> Result<Vec<u8>, MlsError>; // exactly 48 bytes:
                                                      // the 32 byte ciphertext then the 16 byte tag; the nonce is not stored
pub fn open_identity_escrow(escrow: &[u8], recovery_key: &[u8; 32], salt: &[u8; 16]) -> Result<Vec<u8>, MlsError>; // 32 byte seed
/// The escrow with a salt drawn inside the crate: {"escrow":"<b64 48>","escrow_salt":"<b64 16>"}, the fields of IdentityUpload.
/// seal_identity_escrow's salt must likewise be 16 random bytes drawn for that seal.
pub fn new_identity_escrow(seed: &[u8], recovery_key: &[u8; 32]) -> Result<String, MlsError>;
pub fn sign_device_certificate(identity_seed: &[u8], user_id: &str, device_id: &str, signature_key: &[u8], issued_at_ms: i64, expires_at_ms: i64) -> Result<Vec<u8>, MlsError>;
/// False when the signature fails, when expires_at_ms - issued_at_ms exceeds 14 days, or when now_ms is outside [issued_at_ms, expires_at_ms].
pub fn verify_device_certificate(identity_key: &[u8], user_id: &str, device_id: &str, signature_key: &[u8], issued_at_ms: i64,
                                 expires_at_ms: i64, certificate: &[u8], now_ms: i64) -> bool;
/// The old seed signs the hand-over to a new identity key (rotation_message of section 4.2.12).
pub fn sign_rotation(old_seed: &[u8], user_id: &str, new_seq: i64, new_identity_key: &[u8]) -> Result<Vec<u8>, MlsError>;
pub fn verify_rotation(old_identity_key: &[u8], user_id: &str, new_seq: i64, new_identity_key: &[u8], signature: &[u8]) -> bool;
/// Updates a pin set from fresh directories: a key that changed through a valid rotation signature from the pinned key with
/// seq = pinned seq + 1 replaces the pin without confirmation and is listed as rotated; any other change is reported and the
/// pin is kept until the user confirms. Two different keys for one user in one call are unexplained; the pinned key served at
/// another seq changes nothing (only a verified rotation moves the seq); a seq outside 1 to 2^32 is refused; a user seen for
/// the first time is pinned as served and not listed.
/// Returns {"pins":Pins,"changed":[{"user_id":"<Id>","kind":"rotated"|"reset"|"unexplained"}]}.
pub fn update_pins(directories_json: &str, pins_json: &str) -> Result<String, MlsError>;

// signature keys and MLS state
pub fn generate_signature_keypair() -> Result<Vec<u8>, MlsError>;                    // opaque serialized keypair
pub fn signature_public_key(keypair: &[u8]) -> Result<Vec<u8>, MlsError>;            // 32 bytes Ed25519
pub struct MlsClient { /* provider storage, signer, credential "user_id:device_id" */ }
impl MlsClient {
    pub fn create(keypair: &[u8], user_id: &str, device_id: &str) -> Result<MlsClient, MlsError>;
    pub fn load(state: &[u8]) -> Result<MlsClient, MlsError>;
    pub fn save(&self) -> Result<Vec<u8>, MlsError>;
    pub fn new_key_packages(&mut self, count: u32) -> Result<String, MlsError>;  // JSON ["<b64 MLSMessage>", ...]
    pub fn new_last_resort_key_package(&mut self) -> Result<String, MlsError>;  // "<b64>"
    pub fn create_group(&mut self) -> Result<String, MlsError>;                 // b64 group_id
    /// Before adding, checks every key package: its user's directory has the pinned identity key, the device's certificate
    /// verifies under it and is valid at now_ms, and the key package's leaf signature key and credential match the device.
    /// Err(Untrusted) names the first failure. JSON shapes are listed under this block. Every commit this client builds
    /// (add_devices, remove_devices, readd_device, self_update) holds only the proposals of that call: the proposal store is
    /// never consumed, the staged commit is checked to hold exactly those proposals, and CommitOut's added and removed are
    /// read back from the staged commit. The commit stays pending until merge_pending_commit or clear_pending_commit, and
    /// none of the four builds another commit meanwhile (State).
    pub fn add_devices(&mut self, group_id: &str, key_packages_json: &str, directories_json: &str, pins_json: &str, now_ms: i64) -> Result<String, MlsError>; // CommitOut
    pub fn remove_devices(&mut self, group_id: &str, devices_json: &str) -> Result<String, MlsError>;    // CommitOut, welcome null
    /// Remove the device's old leaf and add its new key package in one commit (rejoin, section 4.10.6).
    pub fn readd_device(&mut self, group_id: &str, device_json: &str, key_package_b64: &str, directories_json: &str, pins_json: &str, now_ms: i64) -> Result<String, MlsError>;
    pub fn self_update(&mut self, group_id: &str) -> Result<String, MlsError>;                          // CommitOut
    /// State when nothing is pending, as after a received commit dropped this client's own: the caller learns its commit lost.
    pub fn merge_pending_commit(&mut self, group_id: &str) -> Result<(), MlsError>;
    /// Ok when nothing is pending: clearing is idempotent.
    pub fn clear_pending_commit(&mut self, group_id: &str) -> Result<(), MlsError>;
    /// All four expectations come from the server's conversation view. Input unless added_devices holds the joining device
    /// and is a sub-multiset of expected_devices (so never empty). Untrusted unless: the Welcome's group id is
    /// expected_group_id and its epoch equals expected_epoch, both compared as soon as the GroupInfo is readable and before
    /// the Welcome is staged; its roster's device ids equal expected_devices (the joiner included) as a multiset; its epoch
    /// is above the highest epoch this client ever held of the group (a record kept after forget_group and a replacement,
    /// saved with the state; none for a group never held; it protects against replayed older Welcomes, nothing more); and
    /// every member leaf passes the leaf checks of section 4.10.2: the leaves of added_devices and the joiner's own all of
    /// them, every other leaf the checks of a member already in the group (an expired certificate and a rotation due
    /// tolerated). A member with no directory or no pin is Untrusted. A refused Welcome leaves the storage as it was: no
    /// group is kept, a held copy stays, the record is not raised and the one-time key package is not spent. A Welcome
    /// that passes for a group this client holds replaces the stored copy (rejoin, section 4.10.6). The wasm binding takes
    /// expected_epoch as a canonical decimal string (Input otherwise) and the two device lists as JSON arrays.
    pub fn join(&mut self, welcome_b64: &str, expected_group_id: &str, expected_epoch: u64, expected_devices: &[String], added_devices: &[String], directories_json: &str, pins_json: &str, now_ms: i64) -> Result<String, MlsError>; // Joined
    /// Removes one group's state (OpenMLS MlsGroup::delete) and keeps the highest epoch it held; every other group, the key
    /// packages and the signature key stay. UnknownGroup when the client holds no such group.
    pub fn forget_group(&mut self, group_id: &str) -> Result<(), MlsError>;
    pub fn encrypt(&mut self, group_id: &str, plaintext: &[u8]) -> Result<String, MlsError>;           // Encrypted
    /// One call checks and applies a message; nothing is held between calls. An application message ignores the other
    /// arguments. A commit: (1) the declared lists (canonical decimal device ids) are read and every declared add must be a
    /// device of a directory in directories_json whose user has a pin, else Input before OpenMLS sees the message; (2) the
    /// commit is processed and staged; (3) Untrusted for any proposal other than Add, Remove and Update (external commits
    /// included), for an UpdatePath that gives the committer's leaf another credential or signature key, for adds or removes
    /// that differ from the declared lists as multisets, and for an added leaf that fails the checks add_devices makes on a
    /// key package; (4) a commit that passes is merged, which also drops this client's own pending commit; one that removes
    /// this device answers kind evicted and the group is forgotten as by forget_group. Any refusal leaves the storage as it
    /// was (every writing call is one change that undoes itself unless committed), the group at its old epoch and an own
    /// pending commit in place, so the same commit can be processed again. The echo of this client's own message or last
    /// commit answers kind own and changes nothing (the last 8 own commits of the group are recognised). A proposal is
    /// NotAccepted and stores nothing. Input means a missing or malformed argument, a mangled message included: fetch it and
    /// call again, at most 3 times, then treat it as State. For a commit, any other error means the device is behind and requests
    /// a rejoin (section 4.10.6). The declared lists are read only for a commit.
    pub fn process(&mut self, mls_message_b64: &str, declared_adds: &[String], declared_removes: &[String], directories_json: &str, pins_json: &str, now_ms: i64) -> Result<String, MlsError>; // Processed
    pub fn members(&self, group_id: &str) -> Result<String, MlsError>;                                 // Members
    pub fn epoch(&self, group_id: &str) -> Result<u64, MlsError>;
    /// 60 digits from the group's leaf credentials of the two users, each leaf bound to its user's identity key by a
    /// certificate in directories_json. The identity key of each user, this client's own included, is that user's pin in
    /// pins_json, never the directory's key: Err(Untrusted) when a user has no pin, when a directory shows another key,
    /// and when any leaf of either user lacks a valid certificate under the key.
    pub fn security_code(&self, group_id: &str, user_a: &str, user_b: &str, directories_json: &str, pins_json: &str, now_ms: i64) -> Result<String, MlsError>;
}
// JSON shapes (inputs):
// key_packages_json = [{"user_id":"<Id>","device_id":"<Id>","key_package":"<b64>"}]
// directories_json  = [Directory]                       the Directory shape of section 4.4.2, one entry per user involved
// pins_json / Pins   = {"<user_id>":{"identity_key":"<b64>","seq":int}}
// devices_json      = [Dev]                             device_json = Dev
// JSON shapes (outputs):
// CommitOut  = {"commit":"<b64>","welcome":"<b64>"|null,"epoch":<u64 before commit>,"added":[Dev],"removed":[Dev]}
// Dev        = {"user_id":"<Id>","device_id":"<Id>"}
// Joined     = {"group_id":"<b64>","epoch":<u64>,"members":[Member]}
// Encrypted  = {"mls_message":"<b64>","epoch":<u64>}
// Processed  = {"kind":"application","sender":Dev,"plaintext":"<b64>"}
//            | {"kind":"commit","group_id":"<b64>","epoch":<u64 after>,"added":[Member],"removed":[Member]}   (checked and merged)
//            | {"kind":"own","group_id":"<b64>","epoch":<u64>}       this client's own message or one of its last 8 commits,
//                                                                 sent back; epoch: the message's for an application message, the
//                                                                 current one for a commit
//            | {"kind":"evicted","group_id":"<b64>","epoch":<u64 after>}   the commit removed this device; the group is forgotten
// Member     = {"user_id":"<Id>","device_id":"<Id>","signature_key":"<b64>"}, the element of Members
// Members    = [{"user_id":"<Id>","device_id":"<Id>","signature_key":"<b64>"}]
pub mod stream {
    pub const CHUNK: usize = 65_536;
    pub const SALT: usize = 16;                                                        // the random salt that starts every stream
    pub fn random_key() -> [u8; 32];
    pub fn derive_key(ikm: &[u8], salt: &[u8], info: &str) -> [u8; 32];                // HKDF-SHA256
    pub fn seal(key: &[u8; 32], plaintext: &[u8]) -> Vec<u8>;                          // section 4.10.9, a wrapper of StreamSealer
    pub fn open(key: &[u8; 32], ciphertext: &[u8]) -> Result<Vec<u8>, super::MlsError>; // a wrapper of StreamOpener
    pub struct StreamSealer;  // holds at most one chunk
    impl StreamSealer { pub fn new(key: [u8; 32]) -> StreamSealer; pub fn update(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, super::MlsError>;
                        pub fn finish(self, last: &[u8]) -> Result<Vec<u8>, super::MlsError>; }
    pub struct StreamOpener;  // holds at most one chunk and a byte of the next
    impl StreamOpener { pub fn new(key: [u8; 32]) -> StreamOpener; pub fn update(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, super::MlsError>;
                        pub fn finish(self, last: &[u8]) -> Result<Vec<u8>, super::MlsError>; } // only Ok here proves the stream complete
}
pub mod archive {
    /// History archive plaintext (section 4.10.9): one JSON object per line, then {"end":true,"count":n}.
    pub fn encode(lines: &[String]) -> Vec<u8>;
    pub fn decode(bytes: &[u8]) -> Result<Vec<String>, super::MlsError>; // Err when the end line is missing or count differs; count is every line before it, the first line included
    /// The two archives of section 4.10.9, sealed with `stream::seal` (a salt per stream): keys `derive_key(content_key, b"", "sn history v1")` and
    /// `derive_key(backup_key, kdf_salt, "sn backup v1")`. A backup has no argument for MLS state or a key. Pins are the Pins JSON, checked on both sides.
    /// `seal_link_to` and `open_link_with` (Revision 65, amended) seal the content key of a link archive to a device's HPKE public key (X25519, HKDF-SHA256, AES-256-GCM),
    /// `new_link_keys` makes the pair, and `backup_key_from_recovery` derives the key a backup device keeps from the recovery key.
    pub fn seal_link(link_secret: &[u8; 32], identity_seed: &[u8], identity_seq: i64, pins_json: &str, messages: &[String]) -> Result<Vec<u8>, super::MlsError>;
    pub fn open_link(link_secret: &[u8; 32], ciphertext: &[u8]) -> Result<LinkArchive, super::MlsError>;   // { identity_seed, identity_seq, pins_json, messages }
    pub fn new_backup_salt() -> Result<[u8; 16], super::MlsError>;
    pub fn seal_backup(recovery_key: &[u8; 32], kdf_salt: &[u8; 16], pins_json: &str, messages: &[String]) -> Result<Vec<u8>, super::MlsError>;
    pub fn open_backup(recovery_key: &[u8; 32], kdf_salt: &[u8; 16], ciphertext: &[u8]) -> Result<BackupArchive, super::MlsError>; // { pins_json, messages }
}
```

#### 4.2.15 sn-safety

```rust
/// The port through which sn-safety reaches chat. sn-api implements it over sn_chat::Chat from milestone 5;
/// before that NoChatYet answers Ok(false) and Ok(MessageEvidence::Unreadable), so message reports answer 404.
pub trait ChatEvidence: Send + Sync + 'static {
    fn is_member<'a>(&'a self, user_id: sn_core::Id, conversation_id: sn_core::Id) -> sn_core::BoxFut<'a, Result<bool, sqlx::Error>>;
    /// Unreadable: seq < 1, seq >= conversations.next_seq, or no device of the reporter in conversation_devices
    /// with added_at_seq <= seq. Otherwise the envelope while retained, else Gone.
    fn envelope<'a>(&'a self, reporter_id: sn_core::Id, conversation_id: sn_core::Id, seq: i64)
        -> sn_core::BoxFut<'a, Result<MessageEvidence, sqlx::Error>>;
}
pub enum MessageEvidence { Unreadable, Gone, Retained(Envelope) }
pub struct Envelope { pub sender_device_id: sn_core::Id, pub sender_user_id: Option<sn_core::Id>, pub epoch: i64, pub body: Vec<u8> }
#[derive(Clone)] pub struct Safety { /* pool, ids, accounts, graph, social, media, chat evidence, cfg, metrics */ }
impl Safety {
    pub fn new(pool: sqlx::PgPool, ids: std::sync::Arc<sn_core::IdGen>, accounts: sn_accounts::Accounts, graph: sn_graph::Graph,
               social: sn_social::Social, media: sn_media::Media, jobs: sn_jobs::JobQueue, chat: std::sync::Arc<dyn ChatEvidence>,
               cfg: &sn_core::SafetyConfig, public_origin: &str, metrics: sn_core::Metrics) -> Safety;
    pub async fn purge_user(&self, user_id: sn_core::Id) -> Result<(), sqlx::Error>;   // reports made: reporter_id set NULL, plaintext kept
    pub async fn export_user(&self, user_id: sn_core::Id) -> Result<serde_json::Value, sqlx::Error>; // reports made, statements received
    pub fn handlers(&self) -> Vec<std::sync::Arc<dyn sn_jobs::JobHandler>>; // reports.prune, audit.verify, audit.prune, moderation.decided
    /// The StatementView of the newest suspend_user statement of a user suspended now; None otherwise.
    /// The sign in refusal of a suspended account carries it, after the credentials verified (DECISIONS Revision 48).
    pub async fn suspension_statement(&self, user_id: sn_core::Id) -> Result<Option<serde_json::Value>, sqlx::Error>;
    pub fn set_state_dir(&self, dir: &std::path::Path);   // storage.root: where audit.verify keeps audit_anchor.json; set once
    pub fn set_on_suspend(&self, hook: OnSuspend);        // called by the moderation.decided job of a suspension (sn-api: Hub::close_user)
}
pub type OnSuspend = std::sync::Arc<dyn Fn(sn_core::Id) + Send + Sync>;
pub const ANCHOR_FILE: &str = "audit_anchor.json";
pub const ACCEPT_FILE: &str = "audit_anchor.accept";   // written by an operator to accept the log as found, once
pub fn router<S>() -> axum::Router<S>
where S: Clone + Send + Sync + 'static, Safety: axum::extract::FromRef<S>, sn_core::RateLimiter: axum::extract::FromRef<S>;
```

A moderation action's evidence holds are keyed by the action's id in `evidence_holds.report_id`, which has no foreign key: one hold per blob and action however many reports it decides, `action_reports` linking the action to its reports. A moderator whose account is scheduled for deletion gets the session layer's own 403 (section 4.4.4), the same body on every `/mod` route and id (DECISIONS Revision 48).

#### 4.2.16 sn-privacy

```rust
#[derive(Clone)] pub struct Privacy { /* pool, ids, accounts, graph, social, media, devices, chat, safety, store, keys, jobs, cfg */ }
impl Privacy {
    pub fn new(pool: sqlx::PgPool, ids: std::sync::Arc<sn_core::IdGen>, accounts: sn_accounts::Accounts, graph: sn_graph::Graph,
               social: sn_social::Social, media: sn_media::Media, devices: sn_devices::Devices, chat: sn_chat::Chat,
               safety: sn_safety::Safety, store: std::sync::Arc<dyn sn_store::BlobStore>, keys: std::sync::Arc<sn_store::KeyDeriver>,
               jobs: sn_jobs::JobQueue, cfg: &sn_core::SafetyConfig, public_media_prefix: &str) -> Privacy;
    pub fn handlers(&self) -> Vec<std::sync::Arc<dyn sn_jobs::JobHandler>>; // user.export, user.purge, exports.expire
}
pub fn router<S>() -> axum::Router<S>
where S: Clone + Send + Sync + 'static, Privacy: axum::extract::FromRef<S>, sn_core::RateLimiter: axum::extract::FromRef<S>;
pub mod tar {
    pub struct TarWriter<W: std::io::Write> { /* inner: W */ }
    impl<W: std::io::Write> TarWriter<W> {
        pub fn new(w: W) -> TarWriter<W>;
        pub fn append(&mut self, path: &str, data: &[u8], mtime: u64) -> std::io::Result<()>;            // ustar, path at most 100 bytes
        pub fn append_file(&mut self, path: &str, file: &std::path::Path, mtime: u64) -> std::io::Result<()>;
        pub fn finish(self) -> std::io::Result<W>;                                                        // two zero blocks
    }
}
```

#### 4.2.17 sn-api and sn-server

```rust
// sn-api. Final shape at milestone 6. Fields arrive with their crates: accounts, media, graph, social, limiter, metrics,
// cfg, pool at milestone 2; events, feed and hub at 3; safety and devices at 4; chat at 5; privacy at 6.
#[derive(Clone)]
pub struct AppState { pub accounts: sn_accounts::Accounts, pub media: sn_media::Media, pub graph: sn_graph::Graph,
                      pub social: sn_social::Social, pub events: sn_events::EventLog, pub feed: sn_feed::Feed, pub hub: sn_hub::Hub,
                      pub devices: sn_devices::Devices, pub chat: sn_chat::Chat, pub safety: sn_safety::Safety, pub privacy: sn_privacy::Privacy,
                      pub limiter: sn_core::RateLimiter, pub metrics: sn_core::Metrics, pub cfg: std::sync::Arc<sn_core::Config>,
                      pub pool: sqlx::PgPool }
// impl axum::extract::FromRef<AppState> for each field type above
pub struct MediaAdapter(pub sn_media::Media);      // impl sn_social::MediaForPosts
pub struct ChatEvidenceAdapter(pub sn_chat::Chat); // impl sn_safety::ChatEvidence
pub struct NoChatYet;                              // impl sn_safety::ChatEvidence and sn_hub::InboundHandler (section 4.2.11)
pub struct AppService(/* private */);             // what a listener serves; built only by sn-api; impl tower::Service<axum::extract::Request>
pub struct App(/* private */);                    // the assembled application; App::new (private) is its one constructor and the one place that layers
impl App { pub fn into_service(self) -> AppService; }
pub struct Built { pub state: AppState, pub app: App, pub metrics_app: AppService, pub ids: std::sync::Arc<sn_core::IdGen>,
                   pub background: Vec<tokio::task::JoinHandle<()>>, pub shutdown: tokio::sync::watch::Sender<bool> }
pub async fn build(cfg: sn_core::Config, pool: sqlx::PgPool) -> Result<Built, String>;
pub async fn build_with_sweep(cfg: sn_core::Config, pool: sqlx::PgPool, sweep_every: std::time::Duration) -> Result<Built, String>; // build, the limiter swept every sweep_every (tests)
pub fn test_app(state: AppState) -> App;          // the assembly `build` uses: the routes, layered by App::new; no background tasks
/// Origin check for every request whose method is not GET, HEAD or OPTIONS, and for GET /api/v1/stream/counters when Origin is present.
pub async fn origin_layer(axum::extract::State(cfg): axum::extract::State<std::sync::Arc<sn_core::Config>>,
                          req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response;

// sn-server: binary `snd`
// snd serve --config <path> [--wait-for-clock]    login role snd_app (database.url), id node node_id
// snd migrate --config <path>                     login role snd_owner (database.migrate_url), SET ROLE sn_owner; refuses to run when unset
// snd media-worker                                reads one ImageRequest line from stdin
// snd confine <spec> -- <program> [args]         the launcher of section 4.9.5: confines itself, then execs the program
// snd confine-probe <spec>                       confines itself and prints what it could apply
// snd admin bootstrap [--superuser-url-file <f>] --database <name> --owner-password-file <f> --app-password-file <f>
//                                                 superuser URL: first line of --superuser-url-file, else SND_SUPERUSER_URL;
//                                                 never an argument, which the process list shows to every user
//                                                 refuses, changing nothing, a database that exists under another owner
//                                                 than sn_owner; then sn_db::roles::ensure_roles(su, "snd_owner", .., "snd_app", ..)
//                                                 and ensure_database; a login role that exists keeps its password, and says so
// snd admin grant-role --config <path> --username <name> --role moderator|admin|user           id node cli_node_id
// snd admin create-invites --config <path> --count <n>
// snd admin verify-audit --config <path>
// snd --version                                   prints "<PRODUCT_NAME> snd <cargo version> AGPL-3.0"
// Commands that mint ids with cli_node_id hold pg_advisory_lock(727100 + cli_node_id) while they do (section 4.2.1):
// grant-role and create-invites, on a connection of their own without a statement timeout, so a second one waits.
// snd serve waits at start until its clock passes the time of the largest id stored (section 4.2.1).
// snd serve logs to stdout; the other commands log to stderr, so their own output (invite codes) stays alone on stdout.
// Exit codes: 0 done, 1 failed, 2 arguments not understood (with the usage text).
```

Notes on the assembly (tracks 2-F and 3-L):

- Middleware from the outside in: the request id, the request metrics, `origin_layer`, then for `/api/v1` the session layer, the body read deadline (`http.body_read_timeout_ms`, every route but the upload `PUT`), the body limit (`http.max_json_body_bytes`) and the layer that closes the hub's sockets of the sessions a request ended (below). The request id and the metrics are outermost, so every answer carries `X-Request-Id` and is counted: a refused origin, a failed session lookup, a 404 and `/m/` included, an unknown path under the route label `unmatched`. The request id, the metrics and `origin_layer` wrap the finished router as a tower service in `App::new`, the one constructor of `App`, so every route of that router is behind them, and a refused origin, answered before routing, counts under `unmatched`. What the types prevent: `App` turns only into `sn_api::AppService`, whose constructor is private to sn-api; `sn_server::http::serve` takes only that type, and so does the connection loop it runs, except in that module's own unit tests, where the loop takes any boxed service. What they do not prevent, three stated limits: Outside sn-api, only `sn_server::http` sees a request before the sealed service: its `service` function must do nothing but hand each request to it, which no type enforces. A route written into `App::new` after its router layers skips the session layer, the body limits and its own route label (it is counted as `unmatched`), though never the origin check or the request id. Code inside sn-api can build an `AppService` from any service. The test through `serve_on`, `serve_refuses_foreign_origin_writes_on_every_path`, sends a foreign origin write to four fixed paths and 16 random ones each run (half under `/api/v1/`, half at the root, the seed in every failure); it samples and does not prove, so code in `service` that answered one fixed path it does not draw would pass it. The platform routes of section 4.4.3 live under `/api/v1` with the others; `/m/{rel_path}` sits at the root outside the session layer, and `/metrics` is served only on `http.metrics_listen`.
- `GET /meta` reports `chat_enabled` and `ranked_enabled` as the configuration and what this build serves together: `chat_enabled` is false until the chat routes (milestone 5) exist; `ranked_enabled` is `feed.ranked_enabled`, the ranked feed being served. `video_enabled` is `Media::video_available`, decided once by `build` on a blocking thread: `media.process_video` is registered, so video is on wherever the configuration, ffmpeg, ffprobe and the sandbox allow it; where they do not, `/meta` reports false and `POST /uploads` refuses a video purpose with 503 `unavailable` (section 4.15), and `POST /uploads/{id}/complete` refuses a video upload the same way, queuing nothing.
- `build` starts the services in this order: Accounts, the blob store, the job queue, Media, the bus with its two subscribers (taken before any service can publish, so the listeners miss nothing), Graph, Social, EventLog (`set_on_view` wired to `Social::record_view`), Feed (`set_store` with the store whose mode defaults and serve time check are `PgFeedStore`'s and whose story tray is `Social::story_authors`; without a store the feed serves no post) and the Hub (`HubConfig::new` from `hub.max_connections` and `hub.unconfirmed_close_minutes`, the session check `Accounts::ended_sessions` mapped onto `EndReason`). It then spawns, in order: the event listener and the feed listener (each aborted when the shutdown watch turns, since they otherwise read the bus until it closes; one that ends or panics before is logged as an error, counted in `sn_bus_listener_restarts_total{listener}` and started again after 1 s on a fresh subscription, the feed's timelines dropped first), the event flusher (`feed.event_flush_ms`), the counter flusher (`feed.counter_flush_ms`), the job runner and the limiter sweep, all on the one shutdown watch. The feed listener skips a published story (sn-feed). The hub's clock starts with its first socket and is not a background task of `build`.
- The hub is mounted at `GET /api/v1/ws` with `NoChatYet`, inside the session layer. Where a request ends sessions in sn-accounts, which cannot name the hub, a layer of sn-api closes their sockets after a 2xx answer, that is after the commit, with 4002: the caller's session on `POST /auth/logout`; the named one on `DELETE /me/sessions/{id}`; the caller's other live sessions, read before the handler runs, on `POST /me/password` and `DELETE /me/passkeys/{id}`; every socket of the account the `{"me":Me}` answer names on `POST /auth/recover` and on a resumed `POST /auth/signup/password`. `DELETE /me` closes every socket of the caller with 4005 after its commit.
- The job runner gets the handlers of every crate (`sessions.prune`, `events.partitions` and `media.process_video` included) and the periodic jobs of section 4.11 that no crate names itself: `upload.gc` and `blob.gc` every hour, `sessions.prune`, `notifications.prune` and `events.partitions` every 24 hours, plus `Social::periodic` (`posts.sweep`, `story.expire`, `counters.reconcile`). The rate limiter's idle keys are swept every 60 s.
- The HTTP server is hyper's HTTP/1.1 with upgrades, a header read timeout of 10 s and a write stall timeout of 30 s (design choices): a write that waits 30 s with no byte taken by the client ends the connection, so a client that stops reading a counter stream, whose last chunk hyper would otherwise hold, loses its connection and its place. 30 s because a phone on a poor link can take nothing for tens of seconds (a cell handover, TCP's retransmission backoff) and still be reading. Each write hands the kernel at most 16 KiB: Windows takes a whole write while its send buffer has any room and then reports no room until most of it is gone, so a larger write would wait as long as the client takes to read all of it; with 16 KiB slices the wait is the time the client takes to read 16 KiB, and a reader taking 16 KiB a second, or pausing 9 s, gets a body of any size. Each request carries the TCP peer as `ConnectInfo`. Each connection watches the stop itself (hyper-util's `GracefulShutdown` cannot watch an upgradeable HTTP/1 connection); HTTP/2 is not served. Each listener serves at most `http.max_connections` connections at once (512 by default, design choice: with 16 database connections, requests past a few hundred at once only queue for the pool, and 512 keeps their buffers to tens of MiB and far under the unit's `LimitNOFILE` of 65,536); the next is accepted only when one ends, so more wait in the kernel's backlog. Every connection task is in a `JoinSet`. On SIGTERM or Ctrl-C it first calls `Social::end_streams`, so no counter stream holds the drain, and `Hub::close_all` for up to 11 s (a socket ends at most 5 + 1 + 5 s after it is told; an upgraded socket has left the drain and the connection cap), then stops accepting, lets requests in flight finish for up to 30 s, aborts the connections still open, then stops the background tasks and waits up to 70 s for them (the job runner's drain and its wait for dropped jobs, the event flusher's and the counter flusher's last flushes beside it), then closes the pool and releases the node lock, both within 5 s; the hub's clock check may outlive `close_all` by up to 5 s and ends before the pool closes: a connection held by a statement blocked on a lock, or a lock connection that no longer answers, is left to end with the process, and the node lock goes with its own connection. A stop is honoured at once while a lock check is waiting for an answer. The runtime then shuts down waiting at most 3 s for blocking work still running (a media probe, a file read), which otherwise would hold the exit without a bound; what is left ends with the process. The whole stop takes at most 119 s (11 + 30 + 70 + 5 + 3), under the unit's `TimeoutStopSec` of 120 s. The stop reaches the server, not its media workers, so the jobs in flight finish within that limit and none is tried twice: on Windows each worker starts in a process group of its own, which a console Ctrl-C does not reach (`ctrl_c_lets_media_jobs_in_flight_finish`, run by hand); on Linux `deploy/snd.service` sets `KillMode=mixed`, so SIGTERM goes to snd alone (not yet tested on Linux).

#### 4.2.18 sn-rank (stage 2 ranking, milestone 8)

`sn-rank` depends on `sn-core` (for `Id`), `hnsw_rs` and `toml`, and on no other workspace crate. It does no I/O but reading the files it is told to load, writes nothing anywhere, holds no clock and no random source. Its one dependent is `sn-feed`, which asks for it without the `hnsw` feature: `hnsw_rs` and the 33 packages it brings stay out of the server build, whose count stays 288, and the server retrieves by the exact scan. The feature is on by default so that this crate's own gates test the graph index. Until the gate of section 4.8.4 passes, nothing here is reachable from the running server: `rank.enabled` is false.

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RankError { Vectors(String), Model(String), Config(String), Input(String), Io(String) }

// vectors.rs: the file of iALS vectors, one for users and one for items (section 4.8.5)
pub const MAX_DIM: usize = 1024;
/// `load` refuses a file larger than this, 256 MiB, before it reads any of it.
pub const MAX_VECTOR_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// Rows in ascending id order, `dim` finite f32 each of absolute value at most 1,000,000 (the graph index computes in f32), no zero row. File format "SNV1", little endian:
/// the bytes `SNV1`, `dim` u32, `count` u64, then `count` rows of an i64 id and `dim` f32. The size must match exactly.
#[derive(Clone, Debug, PartialEq)] pub struct VectorSet { /* dim, ids, row major data */ }
impl VectorSet {
    pub fn new(dim: usize) -> Result<VectorSet, RankError>;               // 1 <= dim <= MAX_DIM
    pub fn push(&mut self, id: sn_core::Id, v: &[f32]) -> Result<(), RankError>; // ids strictly ascending, finite, not all zero
    pub fn get(&self, id: sn_core::Id) -> Option<&[f32]>;
    pub fn dim(&self) -> usize; pub fn len(&self) -> usize; pub fn is_empty(&self) -> bool;
    pub fn from_bytes(bytes: &[u8]) -> Result<VectorSet, RankError>;
    pub fn load(path: &std::path::Path) -> Result<VectorSet, RankError>;
    pub fn to_bytes(&self) -> Vec<u8>;
}

// retrieval.rs: nearest items by cosine similarity, highest first, equal similarities to the lower id
#[derive(Clone, Copy, Debug, PartialEq)] pub struct Neighbour { pub id: sn_core::Id, pub similarity: f64 }
/// `exact` is true when the answer is the exact scan, whether the index was an exact one or the HNSW graph fell back.
#[derive(Clone, Debug, PartialEq)] pub struct Nearest { pub neighbours: Vec<Neighbour>, pub exact: bool }
pub trait ItemIndex: Send + Sync {
    fn nearest(&self, query: &[f32], k: usize) -> Nearest;               // k = 0 or a wrong length query gives none, a k above len() is len()
    fn len(&self) -> usize; fn dim(&self) -> usize;
    fn is_empty(&self) -> bool { self.len() == 0 }
}
pub struct ExactIndex { /* items */ }  impl ExactIndex { pub fn new(items: VectorSet) -> ExactIndex; }
/// `hnsw_rs` 0.3.5, items inserted in ascending id order from a fixed seed, so one file builds one graph. Any answer with
/// fewer neighbours than min(k, len) is replaced by the exact scan.
#[cfg(feature = "hnsw")] pub struct HnswIndex { /* graph, items */ }  #[cfg(feature = "hnsw")] impl HnswIndex { pub fn build(items: VectorSet) -> Result<HnswIndex, RankError>; }
pub struct Retriever { /* users, index */ }
impl Retriever {
    pub fn new(users: VectorSet, index: Box<dyn ItemIndex>) -> Result<Retriever, RankError>; // the dimensions must agree
    /// None when the viewer has no vector: the candidates are then the timeline alone (section 4.8.5).
    pub fn for_viewer(&self, viewer: sn_core::Id, k: usize) -> Option<Nearest>;
}

// scorer.rs: the model that turns one FEATURES_V1 row into a number
/// `load` refuses a model file larger than 16 MiB before it reads any of it, and `parse` a line longer than 4 MiB; an error text quotes at most 120 characters of the file.
pub const MAX_MODEL_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_MODEL_LINE_BYTES: usize = 4 * 1024 * 1024;
pub trait Scorer: Send + Sync { fn n_features(&self) -> usize; fn predict(&self, row: &[f32]) -> f64; }
#[derive(Clone, Copy, Debug, PartialEq)] pub enum Objective { Identity, Sigmoid(f64) }
/// Our own evaluator of the LightGBM text model (`lightgbm` 4.7.0, `Tree::ToString`): numerical splits with the default
/// direction and the missing type (none, zero, NaN) of each node, leaf values with the shrinkage already applied, the sum
/// of the trees, then the objective's output transform. Categorical splits, linear trees, `average_output` and a model
/// with more than one tree per iteration are refused when the file is read, and so is every objective but `regression` and `binary` (ADR-60). A feature value of 1e-35 or less in size (`kZeroThreshold`) is read as 0 before any tree runs, as the tool's predictor does; a threshold may be `inf` or `-inf`, as the tool writes it, and is never NaN.
pub struct LightGbmModel { /* trees, n_features, objective */ }
impl LightGbmModel {
    pub fn parse(text: &str) -> Result<LightGbmModel, RankError>;
    pub fn load(path: &std::path::Path) -> Result<LightGbmModel, RankError>;
    pub fn predict_raw(&self, row: &[f32]) -> f64;                       // sum of the trees
    pub fn objective(&self) -> Objective; pub fn n_trees(&self) -> usize;
}
impl Scorer for LightGbmModel {}                                        // predict = the objective applied to predict_raw

// value.rs: [rank.value_model]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Event { Completion, Rewatch, Share, Comment, Save, FastSkip, NotInterested }
impl Event {
    pub const ALL: [Event; 7];
    pub fn key(self) -> &'static str;                                    // "completion", "rewatch", "share", "comment", "save", "fast_skip", "not_interested"
    pub fn rewarded(self) -> bool;                                       // false for FastSkip and NotInterested
}
/// A weight above this in size is refused, so the sum of seven weights times probabilities cannot overflow.
pub const MAX_WEIGHT: f64 = 1.0e6;
#[derive(Clone, Debug, PartialEq)] pub struct ValueModel { /* one f64 per event */ }
impl ValueModel {
    pub fn new(weights: &[(Event, f64)]) -> Result<ValueModel, RankError>;
    /// Reads the `[rank.value_model]` table of a whole configuration file and ignores every other table.
    pub fn from_toml(config: &str) -> Result<ValueModel, RankError>;
    pub fn weight(&self, e: Event) -> f64;
}

// ranker.rs
pub struct EventScorers { /* one optional scorer per event */ }
impl EventScorers { pub fn new() -> EventScorers; pub fn with(self, e: Event, s: Box<dyn Scorer>) -> EventScorers; }
#[derive(Clone, Debug, PartialEq)] pub struct Candidate { pub post: sn_core::Id, pub author: sn_core::Id, pub features: Vec<f32> }
#[derive(Clone, Copy, Debug, PartialEq)] pub struct Ranked { pub post: sn_core::Id, pub author: sn_core::Id, pub score: f64 }
pub struct Ranker { /* value model, scorers, n_features */ }
impl Ranker {
    /// Every event with a non zero weight needs exactly one scorer, and those scorers must take the same number of features; a scorer of an event with weight 0 is dropped.
    pub fn new(value: ValueModel, scorers: EventScorers) -> Result<Ranker, RankError>;
    /// `score = sum(w_e * p_e)`, highest first, equal scores to the lower post id. A repeated post keeps its first row.
    pub fn score(&self, candidates: &[Candidate]) -> Result<Vec<Ranked>, RankError>;
    /// `score`, then `diversify`: the whole ordered list, which the caller pages.
    pub fn rank(&self, candidates: &[Candidate]) -> Result<Vec<Ranked>, RankError>;
}
/// The author rerank (section 4.8.5): the same items, no two consecutive from one author whenever an order without
/// such a pair exists, and among those orders the one that keeps the score order longest.
pub fn diversify(ranked: Vec<Ranked>) -> Vec<Ranked>;
```

Notes: the scorer is a trait because the choice between `lightgbm3` and our own evaluator is the spike (ADR-52); `LightGbmModel` is our own evaluator and no `lightgbm3` binding is added. `[rank.value_model]` holds the six keys `completion`, `rewatch`, `share`, `comment`, `fast_skip` and `not_interested`, and `save` (0 when absent); an unknown key, a missing one of the six, a value that is not a number or not finite (TOML `nan` and `inf` included), a rewarded event below 0 or a penalised one above 0 is refused. The model of an event gives that event's probability; `FEATURES_V1` has no categorical feature, and its `position` is set by the caller. The vector files are written by `sn-eval` in the `SNV1` format. A viewer with no vector gets no neighbours (`for_viewer` answers `None`) and the candidates are the timeline alone; the features of `FEATURES_V1` hold no vector, so scoring does not change. The HNSW graph is built from the item file when it is loaded, from a fixed seed and in id order, and ranks by cosine similarity, the same measure as the exact scan; the exact scan is the fallback whenever the graph returns fewer neighbours than asked for. A page is served from the ordered list of `rank`, never from a truncation of it before `diversify`.

### 4.3 PostgreSQL schema

PostgreSQL 18.7. All ids are `BIGINT` holding an `Id`. All enums are `SMALLINT` with the values of section 4.2 or the comments below.

#### 4.3.0 Roles and grants

Two NOLOGIN group roles own and use everything, and login roles join them (ADR-33):

- `sn_owner` owns the database and every object. Migrations run as a login role that is a member of `sn_owner` and do `SET ROLE sn_owner` first, so ownership never depends on which login ran them.
- `sn_app` owns nothing; it receives the grants below.
- Login roles: `snd_owner` (member of `sn_owner`) and `snd_app` (member of `sn_app`) for development and production; `snd_owner_test` and `snd_app_test` for tests only, so a test run never touches the development roles or their passwords (section 6.5).

`deploy/roles.sql` is run once by a superuser with psql variables naming two files that hold the passwords, for example `psql -X -v db=snd -v owner_pw_file=/run/snd-setup/owner.pw -v app_pw_file=/run/snd-setup/app.pw -f deploy/roles.sql`; psql reads the files itself, so no password is on a command line or in the process list, and an empty or missing file stops the run before any role is made. It also creates the login role `postgres_exporter` in `pg_monitor` with no password, reached only over the local socket through `deploy/pg_hba.conf` and the map of `deploy/pg_ident.conf` (the alert `SndWalArchiveFailing` reads `pg_stat_archiver` through it). It never changes a role that already exists, stops at the first error, and creates the roles in one transaction that turns statement logging off for itself, so the passwords reach no server log:

```sql
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL log_statement = 'none';
SET LOCAL log_min_duration_statement = -1;
SET LOCAL log_min_error_statement = 'panic';
SELECT format('CREATE ROLE sn_owner NOLOGIN') WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'sn_owner') \gexec
SELECT format('CREATE ROLE sn_app NOLOGIN') WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'sn_app') \gexec
SELECT format('CREATE ROLE snd_owner LOGIN PASSWORD %L IN ROLE sn_owner', :'owner_password')
  WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'snd_owner') \gexec
SELECT format('CREATE ROLE snd_app LOGIN PASSWORD %L IN ROLE sn_app', :'app_password')
  WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'snd_app') \gexec
-- CREATE DATABASE cannot run inside a transaction, and its statement holds no secret.
COMMIT;
SELECT format('CREATE DATABASE %I OWNER sn_owner', :'db') WHERE NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = :'db') \gexec
```

Grants live in migration 0000, which runs as `sn_owner`. `_sqlx_migrations` already exists before 0000 runs, so the default privileges below never reach it and `sn_app` cannot touch it.

The PostgreSQL connection is plaintext over the loopback interface, on the same host; sqlx is built with no TLS feature (the dependency spike A2). A database on another host would need `tls-rustls-ring-webpki` and a new ADR.

#### 4.3.1 0000_base.sql

```sql
REVOKE ALL ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO sn_app;
ALTER DEFAULT PRIVILEGES FOR ROLE sn_owner IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO sn_app;
ALTER DEFAULT PRIVILEGES FOR ROLE sn_owner IN SCHEMA public GRANT USAGE, SELECT, UPDATE ON SEQUENCES TO sn_app;
ALTER DEFAULT PRIVILEGES FOR ROLE sn_owner IN SCHEMA public REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC;
CREATE TABLE audit_log (
    id          BIGINT PRIMARY KEY,
    at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    actor_id    BIGINT,
    action      TEXT NOT NULL,
    object_type TEXT NOT NULL,
    object_id   BIGINT NOT NULL,
    detail      TEXT NOT NULL,                      -- JSON text exactly as hashed (not JSONB, which would reorder it)
    prev_hash   BYTEA NOT NULL,                     -- 32 zero bytes for the first row
    hash        BYTEA NOT NULL                      -- see the encoding below
);
-- hash = SHA-256(prev_hash (32 bytes) || id (i64 BE) || at (microseconds since the Unix epoch, i64 BE)
--   || actor_id (i64 BE, 0 when NULL) || len(action) (u32 BE) || action || len(object_type) (u32 BE)
--   || object_type || object_id (i64 BE) || len(detail) (u32 BE) || detail), computed by sn_db::audit.
REVOKE UPDATE, DELETE, TRUNCATE ON audit_log FROM sn_app;
-- A row more than 60 s ahead of the clock, by the time in its id or by `at`, is refused, so no
-- forged row can make every append wait for the clock. A non positive id is refused too: it
-- would sort before every minted id and become the head of the chain. An id holds 41 bits of milliseconds
-- since sn_core::EPOCH_UNIX_MS (1767225600000, 2026-01-01T00:00:00Z) above 22 bits of node and
-- sequence. The function is owned by sn_owner; only the table owner may disable the trigger.
CREATE FUNCTION audit_log_refuse_future() RETURNS trigger
    LANGUAGE plpgsql SET search_path = public
    AS $$
BEGIN
    IF NEW.id <= 0 THEN
        RAISE EXCEPTION 'audit_log id % is not positive', NEW.id
            USING ERRCODE = 'check_violation';
    END IF;
    IF (NEW.id >> 22) + 1767225600000 > (extract(epoch FROM clock_timestamp()) * 1000)::bigint + 60000
       OR NEW.at > clock_timestamp() + interval '60 seconds' THEN
        RAISE EXCEPTION 'audit_log row % is more than 60 s ahead of the clock', NEW.id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER audit_log_refuse_future BEFORE INSERT ON audit_log
    FOR EACH ROW EXECUTE FUNCTION audit_log_refuse_future();
-- Pruning never reaches a row inside the 3 year retention, whatever date the caller passes.
CREATE FUNCTION audit_prune(before TIMESTAMPTZ) RETURNS BIGINT
    LANGUAGE sql SECURITY DEFINER SET search_path = public
    AS $$ WITH d AS (DELETE FROM audit_log WHERE at < least(before, now() - interval '3 years') RETURNING 1) SELECT count(*) FROM d $$;
GRANT EXECUTE ON FUNCTION audit_prune(TIMESTAMPTZ) TO sn_app;
```

Hash encoding, computed in Rust by `audit::append` and recomputed by `verify_chain`: `hash = SHA-256(prev_hash (32 bytes) || id (i64, 8 bytes big-endian) || at (microseconds since 1970-01-01T00:00:00Z UTC, i64, 8 bytes big-endian) || actor_id (i64 big-endian, 0 when NULL) || len(action) (u32 big-endian) || action (UTF-8) || len(object_type) (u32 big-endian) || object_type (UTF-8) || object_id (i64 big-endian) || len(detail) (u32 big-endian) || detail (UTF-8, the stored text))`. `at` is set by the application, truncated to microseconds, so PostgreSQL stores it unchanged.

The line `ALTER DEFAULT PRIVILEGES FOR ROLE sn_owner IN SCHEMA public REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC` above does nothing. PostgreSQL grants EXECUTE on a new function to PUBLIC as a global default, and a per schema default privilege can only add to the global defaults, never revoke them, so it records no entry at all. Both functions of this migration are therefore executable by PUBLIC: `audit_prune` has the ACL `{=X/sn_owner,sn_owner=X/sn_owner,sn_app=X/sn_owner}`, and `audit_log_refuse_future` has a NULL ACL, which means the built in default, PUBLIC included. It is contained, because schema USAGE is revoked from PUBLIC, so only `sn_app`, which may call `audit_prune` by design, can reach either. Migration 0000 is frozen, so the correction is the first statements of `0003_media.sql` (section 4.3.4).

The id hashed is the id written, which is the last row's id plus one whenever the freshly minted id is not larger (section 4.2.2). Audit ids are therefore unique within `audit_log` only: their node and sequence bits carry no meaning, the same value may be minted by that node for a row of another table, and nothing references an audit id from another table. Their time part may lag or lead `at`, so no reader selects audit rows by time through the id (`Id::min_at`); readers use `at`.

Pruning breaks the chain at its new first row by design, so `verify_chain` starts from the oldest remaining row and trusts its `prev_hash`. `audit_prune` never deletes a row inside the 3 year retention, whatever date the caller passes, so the application role cannot empty the log through it.

The anchor. `audit.verify` keeps `audit_anchor.json` under `storage.root`, outside the database: the chain's first row (id, `prev_hash`, `at`), the newest row it last found intact (id, hash, `at`), and while a prune runs `pending_first`, the row the prune will leave first; an empty log's anchor says only that it is empty. It reads the file first, then reports Broken when the chain does not verify, when the anchored newest row is gone or changed, when the chain's first row is neither the anchored first row nor the pending one (id and hash alike; a pending row found first is a prune that stopped after its delete, and is promoted), when the anchor names rows and the log is empty, when the file is not an anchor, or when there is no file and the log holds rows. An empty log with no file anchors itself. Only an intact run rewrites the file, atomically (a temporary file flushed, then renamed). Only `audit.prune` moves the first row: it verifies against the anchor and refuses a log that does not verify, cuts at the earliest of the retention, 3 years, and the newest row's `at`, so the anchored newest row survives, writes the new first row as `pending_first`, prunes, then promotes it. `sn_audit_chain_broken` is -1 from the start of the process until the first run, then 1 for Broken and 0 for intact. What the anchor does and does not detect is THREAT-MODEL T33 and DECISIONS Revision 48.

Accepting a log (the runbook). The log with rows and no anchor is Broken until an operator accepts it: on a first deployment whose log already holds rows, after the anchor file was lost, and after the database was restored from a backup older than the anchor (the anchor then names rows the log no longer has, so it is Broken too). The operator first checks why: a restore or a lost file they know of, and not an intrusion. They then run `snd admin accept-audit-log --config <path> --by <name>`, which writes `audit_anchor.accept` beside the anchor with the name and the time as its first line (or write the file by hand, its first line saying who accepts and why, `ops: restored backup of 2026-12-01`), and, for a restore, move the old `audit_anchor.json` aside. The next `audit.verify` logs that line at error level, anchors the log as found when its chain verifies, and removes the accept file; the gauge reads 0 from then on. A log whose chain does not verify is never accepted: it stays Broken.

The trigger `audit_log_refuse_future` refuses a row whose id time or `at` is more than 60 s ahead of the database clock. Appends continue from the last row's id when the minted id is not larger, so without it one forged row with an id far ahead would drag every later id far into the future, until the clock passed it. With it, a row up to 60 s ahead is accepted and later ids continue from it; last + 1 advances the id's time by at most 1 ms per 4,194,304 appends, so no append moves the chain further ahead than its last row already was. It also refuses an id that is not positive, which would sort before every minted id and become the head of the chain; `IdGen` mints 0 only for the epoch millisecond itself on node 0. The application role cannot disable, drop or replace the trigger or its function, which `sn_owner` owns.

What the chain detects: a changed row at its id, a deleted row that has a successor at that successor, and a reordered pair at the first of the two. What it cannot detect: the hash has no key, so a role that may insert can append a row with a correct previous hash, and deleting the newest rows leaves a shorter chain that still verifies. The anchor above catches both for the rows it has seen; the rows written since its last run are not covered (THREAT-MODEL T33).

Audit actions (the only values of `audit_log.action`): `auth.signup`, `auth.signup_resumed`, `auth.login`, `auth.login_failed_burst`, `auth.password_changed`, `auth.recovery_codes_regenerated`, `auth.passkey_added`, `auth.passkey_removed`, `auth.passkey_clone_suspected`, `auth.recovery_used`, `auth.session_ended`, `auth.step_up`, `role.granted`, `identity.set`, `identity.rotated`, `identity.reset`, `device.registered`, `device.certified`, `device.revoked`, `mod.action`, `mod.report_viewed`, `mod.report_target_set`, `export.requested`, `export.downloaded`, `deletion.scheduled`, `deletion.cancelled`, `deletion.purged`, `blocked_hash.added`, `evidence.held`, `admin.invites_created`. Retention is 3 years (design choice, lawyer question 1), enforced by the `audit.prune` job through `audit_prune`.

Accounts write: password sign up `auth.signup` (detail `{}`) and `identity.set` (detail `{"seq":1}`); password login `auth.login` (detail `{"method":"password"}`); a failed login burst `auth.login_failed_burst` with no actor (section 4.4.3). Logout is not audited. A resumed sign up writes `auth.signup_resumed` (detail `{}`), which is not a security event. With the user as actor and object: recovery `auth.recovery_used` (detail `{}`, or `{"for":"identity_reset"}` when the identity reset rule spends the code), password change `auth.password_changed` and recovery code regeneration `auth.recovery_codes_regenerated` (detail `{}`), ending a session `auth.session_ended` (detail `{"session_id":"<id>"}`), identity replacement `identity.rotated` or `identity.reset` (detail `{"seq":n}`). From the command line only, with no actor: `role.granted` (detail `{"role":"<role>"}`) and `admin.invites_created` (object type `invite_batch`, a new id, detail `{"count":n}`). A password step up writes no `auth.step_up` row. Devices write, with the user as actor and object and detail `{"device_id":"<id>"}`: `device.registered` for `POST /devices`, which is not a security event; `device.certified` for a device's first certificate only (renewals and the certificates of a rotation are not audited, the rotation is); `device.revoked` for each device a revocation, a rotation or a reset revokes.

#### 4.3.2 0001_accounts.sql

```sql
CREATE TABLE users (
    id                 BIGINT PRIMARY KEY,
    dense_id           INTEGER GENERATED ALWAYS AS IDENTITY UNIQUE,
    username           TEXT NOT NULL CHECK (username ~ '^[A-Za-z0-9_.]{3,30}$'),
    username_lower     TEXT GENERATED ALWAYS AS (lower(username)) STORED,
    display_name       TEXT NOT NULL DEFAULT '' CHECK (char_length(display_name) <= 64),
    bio                TEXT NOT NULL DEFAULT '' CHECK (char_length(bio) <= 300),
    avatar_media_id    BIGINT,
    avatar             JSONB,                           -- ImageRef, written when the avatar is set
    is_private         BOOLEAN NOT NULL,
    show_activity      BOOLEAN NOT NULL,
    adult_from         DATE NOT NULL,
    role               SMALLINT NOT NULL DEFAULT 0,
    state              SMALLINT NOT NULL DEFAULT 0,     -- 0 active, 1 suspended, 2 pending_deletion
    restricted         BOOLEAN NOT NULL DEFAULT false,  -- moderation restriction (CONTEXT: restriction)
    deletion_due_at    TIMESTAMPTZ,
    feed_mode_default  SMALLINT NOT NULL,               -- 3 ranked for adults, 1 chronological for minors
    reels_mode_default SMALLINT NOT NULL,               -- 3 ranked for adults, 2 popular for minors
    terms_version      INTEGER NOT NULL,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX users_username_lower ON users (username_lower text_pattern_ops);
CREATE TABLE password_credentials (
    user_id    BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    phc        TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE passkeys (
    credential_id BYTEA PRIMARY KEY,
    user_id       BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    passkey       JSONB NOT NULL,                       -- webauthn-rs Passkey, serde form
    name          TEXT NOT NULL DEFAULT '' CHECK (char_length(name) <= 64),
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at  TIMESTAMPTZ
);
CREATE INDEX passkeys_user ON passkeys (user_id);
CREATE TABLE recovery_codes (
    user_id   BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash BYTEA NOT NULL,                           -- SHA-256('sn-recovery-code-v1' || user_id (8 bytes BE) || the 12 Crockford characters, uppercased, separators removed)
    used_at   TIMESTAMPTZ,
    PRIMARY KEY (user_id, code_hash)
);
CREATE TABLE identities (                               -- written in the sign up transaction (ADR-49)
    user_id            BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    identity_key       BYTEA NOT NULL CHECK (octet_length(identity_key) = 32),   -- Ed25519 public key
    seq                BIGINT NOT NULL DEFAULT 1,       -- +1 per rotation
    prev_identity_key  BYTEA,                           -- set by a rotation
    rotation_signature BYTEA CHECK (octet_length(rotation_signature) = 64), -- old key over rotation_message
    escrow             BYTEA NOT NULL,                  -- AES-256-GCM of the seed under the recovery key (section 4.10.2)
    escrow_salt        BYTEA NOT NULL CHECK (octet_length(escrow_salt) = 16),
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    rotation_due       BOOLEAN NOT NULL DEFAULT false,  -- set when a device is revoked; cleared by a rotation or reset
    reset_at           TIMESTAMPTZ                      -- set by a reset (no old key signature); contacts warn
);
CREATE TABLE sessions (
    id               BIGINT PRIMARY KEY,
    user_id          BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash       BYTEA NOT NULL UNIQUE,             -- SHA-256 of the current 32 byte token
    prev_token_hash  BYTEA,                             -- the token before the last rotation
    prev_valid_until TIMESTAMPTZ,                       -- rotated_at + 60 s
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_seen_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    rotated_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at       TIMESTAMPTZ NOT NULL,
    ended_at         TIMESTAMPTZ,
    stepped_up_at    TIMESTAMPTZ,                       -- last passkey step up on this session
    user_agent       TEXT NOT NULL DEFAULT '' CHECK (char_length(user_agent) <= 200),
    device_id        BIGINT REFERENCES devices(id) ON DELETE SET NULL  -- the device this session registered (migration 0011)
) WITH (fillfactor = 90);                            -- room on each page, so the once a minute touch of last_seen_at stays a HOT update
CREATE INDEX sessions_prev ON sessions (prev_token_hash) WHERE prev_token_hash IS NOT NULL;
CREATE INDEX sessions_user ON sessions (user_id) WHERE ended_at IS NULL;
-- sessions.prune finds both expired and idle sessions through this index; no index covers
-- last_seen_at, which the session layer touches once a minute, so the touch stays a HOT update.
CREATE INDEX sessions_prune ON sessions (coalesce(ended_at, expires_at));
CREATE INDEX sessions_device ON sessions (device_id) WHERE device_id IS NOT NULL;
CREATE TABLE invite_codes (
    code_hash  BYTEA PRIMARY KEY,                       -- SHA-256 of the 16 Crockford characters (80 bits), uppercased, separators removed
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    used_by    BIGINT REFERENCES users(id) ON DELETE SET NULL,
    used_at    TIMESTAMPTZ
);
-- The security events about one user (DESIGN 4.4.2 SecurityEvent), newest first: GET /me counts
-- those newer than the session's previous last_seen_at, GET /me/security-events pages them by
-- (at, id), and the failed login burst check looks for one in the last hour. Other actions
-- (logins, sign up) are not in the index, so no statement walks them. Statements name the
-- actions literally, so the planner can prove this predicate.
CREATE INDEX audit_log_user_events ON audit_log (object_id, at DESC, id DESC)
    WHERE object_type = 'user' AND action IN ('auth.recovery_used', 'auth.password_changed',
        'auth.passkey_added', 'auth.passkey_removed', 'auth.recovery_codes_regenerated',
        'identity.rotated', 'identity.reset', 'device.certified', 'device.revoked',
        'auth.login_failed_burst');
-- Migration 0007 recreates it with 'auth.passkey_clone_suspected' added to the list (DECISIONS
-- Revision 26): under ACCESS EXCLUSIVE on passkeys and audit_log, taken first, the new index is
-- built beside the old one, then swapped in.
```

#### 4.3.3 0002_jobs.sql

```sql
CREATE SEQUENCE job_lease_seq;
CREATE TABLE jobs (
    id           BIGINT PRIMARY KEY,
    kind         TEXT NOT NULL,
    dedup_key    TEXT NOT NULL,
    payload      JSONB NOT NULL,
    owner_id     BIGINT,                            -- the user whose work this is, for per user caps
    state        SMALLINT NOT NULL DEFAULT 0,       -- 0 ready, 1 running, 2 done, 3 dead
    run_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    attempts     INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 8,
    timeouts     INTEGER NOT NULL DEFAULT 0,        -- RetryOnce failures so far (section 4.2.4)
    dead_hook_failures INTEGER NOT NULL DEFAULT 0,  -- failed on_dead runs; the third marks the job dead anyway
    lease_token  BIGINT NOT NULL DEFAULT 0,
    locked_until TIMESTAMPTZ,
    last_error   TEXT,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at  TIMESTAMPTZ,
    UNIQUE (kind, dedup_key)
);
CREATE INDEX jobs_ready ON jobs (kind, run_at) WHERE state = 0;
CREATE INDEX jobs_ready_owner ON jobs (kind, owner_id, run_at) WHERE state = 0;
CREATE INDEX jobs_running ON jobs (locked_until) WHERE state = 1;
CREATE INDEX jobs_running_owner ON jobs (owner_id, kind) WHERE state = 1;
CREATE INDEX jobs_finished ON jobs (finished_at) WHERE state IN (2, 3);
```

#### 4.3.4 0003_media.sql

The first statements correct the ineffective function default of 0000 (section 4.3.1): they take EXECUTE from PUBLIC on both existing functions and, through a global default privilege (without `IN SCHEMA`), on every function `sn_owner` creates later, then grant `sn_app` exactly the functions it may call. A NULL ACL means the built in default, which includes PUBLIC, so the test `functions_not_executable_by_public` reads `coalesce(proacl, acldefault('f', proowner))`. A trigger fires whatever the inserting role's EXECUTE right on its function, so `sn_app`'s inserts into `audit_log` still pass through `audit_log_refuse_future`. Every later migration that creates a function `sn_app` may call grants it explicitly.

```sql
REVOKE EXECUTE ON FUNCTION audit_prune(TIMESTAMPTZ) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION audit_log_refuse_future() FROM PUBLIC;
ALTER DEFAULT PRIVILEGES FOR ROLE sn_owner REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC;
GRANT EXECUTE ON FUNCTION audit_prune(TIMESTAMPTZ) TO sn_app;
CREATE TABLE blobs (
    key        BYTEA NOT NULL CHECK (octet_length(key) = 32),
    ext        SMALLINT NOT NULL,                   -- Ext 1 jpg, 2 m3u8, 3 m4s, 4 mp4, 5 bin, 6 tar
    byte_size  BIGINT NOT NULL,
    refcount   INTEGER NOT NULL CHECK (refcount >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    zero_since TIMESTAMPTZ,                         -- set when refcount reaches 0
    PRIMARY KEY (key, ext)
);
CREATE INDEX blobs_zero ON blobs (zero_since) WHERE refcount = 0;
CREATE TABLE uploads (
    id            BIGINT PRIMARY KEY,
    owner_id      BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    purpose       SMALLINT NOT NULL,                -- UploadPurpose 1..8
    declared_size BIGINT NOT NULL,
    received_size BIGINT NOT NULL DEFAULT 0,
    content_type  TEXT NOT NULL,
    state         SMALLINT NOT NULL DEFAULT 0,      -- 0 receiving, 1 complete, 2 abandoned
    result_media  BIGINT,
    result_blob   BYTEA,
    result_ext    SMALLINT,
    registered_at TIMESTAMPTZ,                      -- ciphertext purposes: set by Media::claim_ciphertext
    released_at   TIMESTAMPTZ,                      -- ciphertext purposes: set by Media::release_blob
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at    TIMESTAMPTZ NOT NULL              -- open uploads: the latest bytes (or creation) + media.upload_idle_expiry_minutes, at most created_at + 24 h
);
CREATE INDEX uploads_receiving ON uploads (expires_at) WHERE state = 0;
CREATE INDEX uploads_unregistered ON uploads (created_at) WHERE state = 1 AND result_blob IS NOT NULL AND registered_at IS NULL;
CREATE INDEX uploads_finished ON uploads (created_at) WHERE state IN (1, 2);
CREATE INDEX uploads_unregistered_blob ON uploads (result_blob, result_ext) WHERE state = 1 AND result_blob IS NOT NULL AND registered_at IS NULL; -- claim_ciphertext
CREATE INDEX uploads_owner_receiving ON uploads (owner_id) WHERE state = 0;   -- open uploads of a user at POST /uploads
CREATE INDEX uploads_registered_blob ON uploads (owner_id, result_blob, result_ext) WHERE registered_at IS NOT NULL AND released_at IS NULL; -- release_blob
CREATE TABLE media_assets (
    id           BIGINT PRIMARY KEY,
    owner_id     BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    purpose      SMALLINT NOT NULL,                 -- UploadPurpose of the upload
    state        SMALLINT NOT NULL,                 -- 0 uploaded, 1 processing, 2 ready, 3 failed, 4 deleted
    failure      TEXT,                              -- FailCode string
    attached_at  TIMESTAMPTZ,
    width        INTEGER,
    height       INTEGER,
    duration_ms  INTEGER,
    thumbhash    BYTEA,
    content_hash BYTEA NOT NULL,                    -- SHA-256 of the uploaded original
    staging_file TEXT,                              -- relative to storage root; NULL after processing
    byte_size    BIGINT NOT NULL DEFAULT 0,         -- sum of its files, counted in user_storage
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX media_owner_open ON media_assets (owner_id) WHERE state IN (0, 1);
CREATE INDEX media_unattached ON media_assets (created_at) WHERE attached_at IS NULL AND state IN (0, 1, 2, 3);
CREATE INDEX media_failed ON media_assets (updated_at) WHERE state = 3;           -- failed assets released after 7 days
CREATE TABLE media_files (
    media_id     BIGINT NOT NULL REFERENCES media_assets(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,                     -- img_1080, img_640, img_320, poster, hls/master.m3u8, hls/720/seg_00003.m4s
    blob_key     BYTEA NOT NULL,
    blob_ext     SMALLINT NOT NULL,
    width        INTEGER,
    height       INTEGER,
    bitrate_kbps INTEGER,
    byte_size    BIGINT NOT NULL,
    PRIMARY KEY (media_id, name)
);
CREATE INDEX media_files_blob ON media_files (blob_key, blob_ext);
CREATE TABLE blocked_hashes (
    content_hash BYTEA PRIMARY KEY,
    action_id    BIGINT NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE evidence_holds (
    blob_key   BYTEA NOT NULL,
    blob_ext   SMALLINT NOT NULL,
    report_id  BIGINT NOT NULL,
    until      TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (blob_key, blob_ext, report_id)
);
CREATE TABLE user_storage (
    user_id     BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    total_bytes BIGINT NOT NULL DEFAULT 0,          -- bytes of blobs this user's uploads hold
    day         DATE NOT NULL DEFAULT current_date,
    day_bytes   BIGINT NOT NULL DEFAULT 0           -- declared upload bytes started on `day`
);
```

Migration `0008_upload_content_hash.sql` adds to these tables:

```sql
ALTER TABLE uploads ADD COLUMN content_hash BYTEA;              -- media purposes: SHA-256 of the bytes, kept by the first complete
CREATE INDEX media_owner ON media_assets (owner_id, id);   -- purge_user's batch of assets and its delete, export_files
CREATE INDEX uploads_owner ON uploads (owner_id);           -- purge_user's batch of uploads and its delete
```

The owner indexes serve `Media::purge_user` and `export_files`. `media_owner` holds the batch query's order (`owner_id = $1 AND state <> 4 ORDER BY id LIMIT 100`), so its plan reads the user's entries in id order and stops at 100, and it serves the purge's final `DELETE ... WHERE owner_id = $1 AND state = 4` too (a partial index on `state <> 4`, tried first, left that delete a sequential scan, which `purge_and_export_plans_read_only_the_users_rows` refused); on `owner_id` alone the planner kept the primary key in id order and filtered, which the review pass 3 gate timed at 25.9 s beside 10,000,000 rows. `plans::hot_statements_keep_index_plans_in_both_plan_modes` asserts that both purge batches use their index in both plan modes; `GET /media`'s `id = $1 AND owner_id = $2 AND state <> 4` may take `media_owner` as well as the primary key, an equality on both keys either way, and the test accepts either. Measured with the ignored test `purge_at_scale` (a user with 10,000 assets and 10,000 uploads beside other users' rows, one run each, 2026-12-12 on a Windows machine shared with other builds): beside 1,000,000 rows the purge took 12.2 s with both indexes, 19.6 s with indexes on `owner_id` alone and 22.0 s with none; beside 10,000,000, 11.1 s, 122.6 s and 128.2 s. The batch plan read `media_owner` with the shipped index and the primary key in the two others. Without `uploads_owner` alone the purge took 20.9 s beside 10,000,000 (a sequential scan of the uploads in its delete) and 10.9 s beside 1,000,000, within the run to run spread there, so its gain is shown at 10,000,000 only. The export took 5 to 13 ms in every case. `purge_and_export_plans_read_only_the_users_rows` asserts that the owner scoped statements scan neither table sequentially and touch at most 200 buffers.

#### 4.3.5 0004_graph.sql

```sql
CREATE TABLE follows (
    follower_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    followee_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (follower_id, followee_id),
    CHECK (follower_id <> followee_id)
);
CREATE INDEX follows_followee ON follows (followee_id, follower_id);
CREATE TABLE follow_requests (
    requester_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    target_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (requester_id, target_id)
);
CREATE INDEX follow_requests_target ON follow_requests (target_id, created_at DESC);
CREATE TABLE blocks (
    blocker_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    blocked_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (blocker_id, blocked_id)
);
CREATE INDEX blocks_blocked ON blocks (blocked_id);
CREATE TABLE mutes (
    muter_id   BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    muted_id   BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (muter_id, muted_id)
);
CREATE TABLE user_counters (
    user_id         BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    post_count      BIGINT NOT NULL DEFAULT 0,
    follower_count  BIGINT NOT NULL DEFAULT 0,
    following_count BIGINT NOT NULL DEFAULT 0
);
CREATE TABLE notifications (
    id           BIGINT PRIMARY KEY,
    user_id      BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind         SMALLINT NOT NULL,                 -- NotificationKind
    actor_id     BIGINT REFERENCES users(id) ON DELETE CASCADE,
    post_id      BIGINT CHECK (post_id IS NULL OR post_id > 0),
    comment_id   BIGINT,
    statement_id BIGINT,
    report_id    BIGINT,
    read         BOOLEAN NOT NULL DEFAULT false,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX notifications_user ON notifications (user_id, id DESC);
CREATE INDEX notifications_age ON notifications (created_at);
CREATE INDEX notifications_dedup ON notifications (user_id, actor_id, kind, coalesce(post_id, 0), id DESC) WHERE actor_id IS NOT NULL;
```

Migration `0014_graph_purge_indexes.sql` adds, for `purge_user`'s deletes of the notifications the user acted in and of the mutes of the user (DECISIONS Revision 41):

```sql
CREATE INDEX notifications_actor ON notifications (actor_id) WHERE actor_id IS NOT NULL;
CREATE INDEX mutes_muted ON mutes (muted_id);
```

`post_id` and `comment_id` carry no foreign key, because the social tables come in a later migration. `sn-social` deletes every notification about a post, whoever it was for, when the post is deleted, through `notifications_post` of 0005.

#### 4.3.6 0005_social.sql

```sql
CREATE TABLE posts (
    id           BIGINT PRIMARY KEY,
    feed_id      BIGINT UNIQUE,                     -- Id assigned when published; feeds order by it
    author_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind         SMALLINT NOT NULL,
    state        SMALLINT NOT NULL,                 -- 0 processing, 1 published, 2 removed, 3 deleted, 4 failed
    restricted   BOOLEAN NOT NULL DEFAULT false,
    failed_by_server BOOLEAN NOT NULL DEFAULT false, -- failed for a server side cause (timeout, killed, internal, never settled); the 30 posts rule skips it
    caption      TEXT NOT NULL DEFAULT '' CHECK (char_length(caption) <= 2200),
    published_at TIMESTAMPTZ,
    expires_at   TIMESTAMPTZ,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (state <> 1 OR feed_id IS NOT NULL),
    CHECK (state <> 1 OR (kind = 4) = (expires_at IS NOT NULL))
);
CREATE INDEX posts_author ON posts (author_id, feed_id DESC) WHERE state = 1;
CREATE INDEX posts_reels ON posts (feed_id DESC) WHERE state = 1 AND kind = 3 AND NOT restricted;
CREATE INDEX posts_story_expiry ON posts (expires_at) WHERE state = 1 AND kind = 4;
CREATE INDEX posts_processing ON posts (author_id) WHERE state = 0;
-- The 30 posts rule of DESIGN 4.12 counts every post an author created in the last 24 hours,
-- whatever its state, so deleting posts does not make room for more; only a post failed for a
-- server side cause is skipped (maintainers' ruling).
CREATE INDEX posts_author_created ON posts (author_id, created_at);
-- The author's own waiting and failed posts, newest first, shown on their own grid.
CREATE INDEX posts_author_unpublished ON posts (author_id, created_at DESC, id DESC) WHERE state IN (0, 4);
CREATE TABLE post_media (
    post_id  BIGINT NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    position SMALLINT NOT NULL CHECK (position BETWEEN 0 AND 9),
    media_id BIGINT NOT NULL,                       -- no foreign key: media migrates in a parallel track; Media::attach checks it
    PRIMARY KEY (post_id, position)
);
CREATE INDEX post_media_media ON post_media (media_id);
CREATE TABLE post_counters (
    post_id          BIGINT PRIMARY KEY REFERENCES posts(id) ON DELETE CASCADE,
    like_count       BIGINT NOT NULL DEFAULT 0,
    comment_count    BIGINT NOT NULL DEFAULT 0,
    view_count       BIGINT NOT NULL DEFAULT 0,
    completion_count BIGINT NOT NULL DEFAULT 0
);
CREATE TABLE likes (
    post_id    BIGINT NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    user_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (post_id, user_id)
);
CREATE INDEX likes_user ON likes (user_id, created_at DESC);
CREATE TABLE comments (
    id         BIGINT PRIMARY KEY,
    post_id    BIGINT NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    author_id  BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    body       TEXT NOT NULL CHECK (char_length(body) BETWEEN 1 AND 2200),
    state      SMALLINT NOT NULL DEFAULT 1,         -- 1 visible, 2 removed, 3 deleted
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX comments_post ON comments (post_id, id) WHERE state = 1;
CREATE INDEX comments_author ON comments (author_id);
CREATE TABLE not_interested (
    user_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    post_id    BIGINT NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, post_id)
);
-- A deleted post's notifications, every recipient's, are deleted with it (DESIGN 4.3.5 note).
CREATE INDEX notifications_post ON notifications (post_id) WHERE post_id IS NOT NULL;
```

Migration `0009_post_kinds.sql` adds to these tables, for `purge_user`'s reads of the rows on a user's posts and the foreign key checks of their delete (DECISIONS Revision 35):

```sql
CREATE INDEX comments_post_all ON comments (post_id);
CREATE INDEX not_interested_post ON not_interested (post_id);
```

#### 4.3.7 0006_events.sql

```sql
-- The per-row tables hold profiled rows only (DESIGN 4.8.2): a page served non-profiled leaves
-- counts in feed_totals and nothing else, so no row here can lack its viewer or its request id.
CREATE TABLE feed_impressions (
    ts            TIMESTAMPTZ NOT NULL,             -- exact time of serving
    request_id    BYTEA NOT NULL,                   -- 16 random bytes per profiled page
    viewer_id     BIGINT NOT NULL,
    surface       SMALLINT NOT NULL,
    feed_mode     SMALLINT NOT NULL,
    model_version TEXT NOT NULL,                    -- "ranked-0", later "ranked-<hash>"
    position      SMALLINT NOT NULL,
    post_id       BIGINT NOT NULL,
    author_id     BIGINT NOT NULL,
    post_kind     SMALLINT NOT NULL,
    score         REAL,
    features      REAL[]                            -- FEATURES_V1 order
) PARTITION BY RANGE (ts);
CREATE TABLE view_events (
    ts                TIMESTAMPTZ NOT NULL,
    request_id        BYTEA NOT NULL,
    viewer_id         BIGINT NOT NULL,
    post_id           BIGINT NOT NULL,
    position          SMALLINT NOT NULL,
    dwell_ms          INTEGER NOT NULL CHECK (dwell_ms >= 0),
    watch_ms          INTEGER,
    video_duration_ms INTEGER,
    completed         BOOLEAN NOT NULL
) PARTITION BY RANGE (ts);
CREATE TABLE engagement_events (
    ts         TIMESTAMPTZ NOT NULL,
    viewer_id  BIGINT NOT NULL,
    post_id    BIGINT,
    author_id  BIGINT NOT NULL,
    kind       SMALLINT NOT NULL,                   -- EngagementKind
    request_id BYTEA NOT NULL                       -- the profiled page the engagement came from
) PARTITION BY RANGE (ts);
-- Non-profiled impressions and views, as counts only: one row per UTC hour, surface and mode as
-- served, written once after the hour has ended. A ranked request served non-profiled is
-- 'ranked_non_profiled', never 'ranked'.
CREATE TABLE feed_totals (
    hour        TIMESTAMPTZ NOT NULL
                CHECK (hour = date_trunc('hour', hour AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'),
    surface     SMALLINT NOT NULL,
    feed_mode   TEXT NOT NULL CHECK (feed_mode IN ('chronological', 'popular', 'ranked_non_profiled')),
    impressions BIGINT NOT NULL CHECK (impressions >= 0),
    views       BIGINT NOT NULL CHECK (views >= 0),
    PRIMARY KEY (hour, surface, feed_mode)
);
-- The application role appends and reads; it deletes only per-row data, for EventLog::purge_user.
-- It never updates or truncates. The partitions get the same grants when the function makes them.
REVOKE ALL ON feed_impressions, view_events, engagement_events, feed_totals FROM sn_app;
GRANT SELECT, INSERT, DELETE ON feed_impressions, view_events, engagement_events TO sn_app;
GRANT SELECT, INSERT ON feed_totals TO sn_app;
-- Creates the daily partitions from today to 31 days ahead and drops those older than 90 days
-- or dated past that horizon,
-- every date a UTC date whatever the session's time zone, and deletes totals older than 90 days.
-- It takes no argument: the application role calls it (the events.partitions job, and the
-- flusher when an insert finds no partition) and it runs as the owner, so no caller chooses what
-- it creates or drops. One call at a time per database: a second caller gets NULL at once, and
-- the flusher's repair calls again until it gets a number or 10 s have passed. Every lock it
-- takes waits at most 1 s, so the flusher's inserts queue behind it for at most about 1 s per
-- lock. A creation that fails, a lock it cannot get included, fails the call. Each drop runs on
-- its own: one that fails for any reason (a long reader holding its lock, an object of the
-- owner's that depends on it) raises a warning and is left for a later run, and the rest of the
-- call commits. The drops go oldest first. A drop that waits out its lock keeps inserts into its
-- parent waiting, so once two drops have had to wait, every later drop of the call is tried with
-- a lock timeout of 1 ms: a held partition never blocks a free one, and drops make inserts wait
-- at most about 2 s per call. The call returns the number of expired partitions it did not drop.
CREATE FUNCTION ensure_event_partitions() RETURNS INTEGER
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = public SET lock_timeout = '1s' AS $$
DECLARE
  today CONSTANT DATE := (now() AT TIME ZONE 'UTC')::date;
  d DATE; t TEXT; p TEXT;
  skipped INTEGER := 0;
  waited INTEGER := 0;
BEGIN
  IF NOT pg_try_advisory_xact_lock(727050) THEN
    RETURN NULL;
  END IF;
  FOREACH t IN ARRAY ARRAY['feed_impressions', 'view_events', 'engagement_events'] LOOP
    FOR i IN 0 .. 31 LOOP
      d := today + i;
      p := t || '_' || to_char(d, 'YYYYMMDD');
      CONTINUE WHEN to_regclass(p) IS NOT NULL;
      EXECUTE format('CREATE TABLE %I PARTITION OF %I FOR VALUES FROM (%L) TO (%L)', p, t,
                     to_char(d, 'YYYY-MM-DD') || ' 00:00:00+00', to_char(d + 1, 'YYYY-MM-DD') || ' 00:00:00+00');
      EXECUTE format('CREATE INDEX %I ON %I USING brin (ts)', p || '_ts', p);
      EXECUTE format('CREATE INDEX %I ON %I (request_id)', p || '_req', p);
      EXECUTE format('CREATE INDEX %I ON %I (viewer_id, ts)', p || '_viewer', p);
      EXECUTE format('REVOKE ALL ON %I FROM sn_app', p);
      EXECUTE format('GRANT SELECT, INSERT, DELETE ON %I TO sn_app', p);
    END LOOP;
  END LOOP;
  FOR p IN SELECT c.relname FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid JOIN pg_class pc ON pc.oid = i.inhparent
           WHERE pc.relname IN ('feed_impressions', 'view_events', 'engagement_events')
             AND to_date(right(c.relname, 8), 'YYYYMMDD') NOT BETWEEN today - 90 AND today + 31
           ORDER BY to_date(right(c.relname, 8), 'YYYYMMDD'), c.relname LOOP
    BEGIN
      EXECUTE format('DROP TABLE %I', p);
    EXCEPTION
      WHEN lock_not_available THEN
        RAISE WARNING 'partition % is in use; a later run drops it', p;
        waited := waited + 1;
        skipped := skipped + 1;
        IF waited = 2 THEN
          PERFORM set_config('lock_timeout', '1ms', true);
        END IF;
      WHEN OTHERS THEN
        RAISE WARNING 'partition % was not dropped (%: %); a later run tries again', p, SQLSTATE, SQLERRM;
        skipped := skipped + 1;
    END;
  END LOOP;
  PERFORM set_config('lock_timeout', '1s', true);
  DELETE FROM feed_totals WHERE hour < (today - 90)::timestamp AT TIME ZONE 'UTC';
  RETURN skipped;
END $$;
GRANT EXECUTE ON FUNCTION ensure_event_partitions() TO sn_app;
SELECT ensure_event_partitions();
```

The migration creates the partitions for every UTC day from today to 31 days ahead, so the first event after `snd migrate` always has a place. The function takes no argument: the application role calls it and it runs as the owner, so no caller chooses a date, a horizon or a retention. Its dates are UTC dates computed explicitly, whatever the session's time zone, and each partition runs from UTC midnight to UTC midnight. It keeps 90 days: a partition dated more than 90 days before today is dropped, and so are totals older than that; a partition dated past the 31 day horizon (one a far-date call of the earlier function left) is dropped too. Every partition it makes carries three indexes: BRIN on `ts`, `request_id`, and `(viewer_id, ts)`, which affinity reads and `EventLog::purge_user` deletes through. A creation that fails, a lock it cannot get included (a reader holding a parent table), fails the whole call. Each drop runs on its own, in its own exception block that catches any error: a drop that fails (a long reader holding the partition's lock, an object of the owner's that depends on it) raises a warning and leaves only that partition for a later run, while the creations and the other drops commit; a creation is never rolled back by a failed drop. Its own `lock_timeout` of 1 s bounds every lock it waits for, so the flusher's inserts queue behind a call for at most about 1 s per lock, not for as long as a reader runs. The drops go oldest first. A drop that waits out its lock keeps inserts into its parent waiting, so once two drops have had to wait, every later drop of the call is still tried, with a lock timeout of 1 ms: a held partition never keeps a free one from being dropped, and only the partitions whose lock could not be had are left, counted as not dropped, for the next call. A free partition's drop also needs the parent's lock, so under steady inserts a drop tried at 1 ms can miss it and waits for the next call too. Measured with 8 expired partitions each held by a reader (test `held_expired_partitions_wait_at_most_twice`): the call returned in about 2.0 s instead of 8.2 s, and an insert into the parent waited about 2.0 s at worst instead of about 1 s per held partition one after another. With 8 expired partitions of which the two in the middle of the walk are held (test `held_partitions_never_starve_free_ones`, the gate's x05 case), one call drops the six free ones and returns 2 in 2.04 to 2.05 s over three runs; the test's bound is 3.5 s. A call that also creates partitions holds a parent's lock longer: with 9 creations and 4 held partitions the review saw the parent's AccessExclusive lock granted in 33 samples of 50 ms, about 1.65 s, in a call of 2.15 s. A partition the owner detached from its parent is no longer a partition: the function neither sees nor drops it, and `EventLog::purge_user` does not reach its rows. Only the owner can detach a partition; the application role cannot. It returns NULL at once when another call holds its advisory lock, and otherwise the number of expired partitions it did not drop. The `events.partitions` job calls it once a day and leaves the work to a call already running; it logs a failed call, and logs the partitions it could not drop and counts them in `sn_events_partition_drops_skipped_total`. The event flusher, when an insert fails for lack of a partition, calls it again every 100 ms for up to 10 s until it runs, then retries the insert, at most once per flush, and adds what it could not drop to the same counter (section 4.2.9). The retention of 90 days and the horizon of 31 days are fixed in the function and are no setting of the configuration file (DECISIONS Revision 27). `sn_db::testing::test_db` step 8 calls it on every new test database (section 6.5).

What is stored follows one rule (section 4.8.2). The three per-row tables hold profiled data only: a row of `feed_impressions` or `view_events` is an impression or view of a page served profiled, with its viewer, its request id, its exact time and, for an impression, its score and features; a row of `engagement_events` is an engagement made from such a page, with its request id. `viewer_id` and `request_id` are NOT NULL in all three, so a non-profiled row cannot be written there. A page served non-profiled leaves exactly one thing: it adds its impressions and views to the counts of `feed_totals` for its UTC hour, surface and mode as served. Those counts are summed over every non-profiled page of the hour, so no post, author, position, dwell, watch time, score, feature, viewer, request id or time finer than the hour of such a page is stored anywhere. Its request id and post ids live only in the in-memory request map, for at most one hour, to validate view reports. An engagement made from a non-profiled page, by a minor or from no page is not logged at all.

The application role may SELECT and INSERT on every event table and partition, DELETE on the three per-row tables and their partitions (for `EventLog::purge_user`), and EXECUTE the partition function; it has no UPDATE and no TRUNCATE anywhere, and no DELETE on `feed_totals`. A compromised application role can therefore still read every stored event, insert false rows and counts, delete per-row events (any viewer's, not only through `purge_user`), and call the partition function, which only makes the fixed days ahead and drops what is past 90 days. It can also insert a false `feed_totals` cell for an hour that has passed or is running before the flusher writes the real one; the real cell then conflicts, is skipped and its counts are counted as dropped (THREAT-MODEL T70). It cannot rewrite a stored row, truncate a table, delete totals, choose what the function drops, or recover what a non-profiled page never stored (THREAT-MODEL T62).

#### 4.3.8 0010_safety.sql

```sql
CREATE TABLE reports (
    id                    BIGINT PRIMARY KEY,
    source                SMALLINT NOT NULL,        -- 1 user_report, 2 notice
    reporter_id           BIGINT REFERENCES users(id) ON DELETE SET NULL,
    reporter_name         TEXT CHECK (char_length(reporter_name) <= 200),
    reporter_email        TEXT CHECK (char_length(reporter_email) <= 254),
    status_token_hash     BYTEA,                    -- notices: SHA-256 of the 32 byte status token
    target_type           SMALLINT NOT NULL,        -- TargetType, 0 unknown until a moderator maps a notice URL
    target_id             BIGINT,
    target_url            TEXT CHECK (char_length(target_url) <= 2048),
    target_owner_id       BIGINT,
    category              SMALLINT NOT NULL,        -- Category, section 4.4.3
    explanation           TEXT NOT NULL CHECK (char_length(explanation) <= 5000),
    conversation_id       BIGINT,
    message_seq           BIGINT,
    message_sender_device BIGINT,
    message_epoch         BIGINT,
    message_ciphertext    BYTEA,                    -- copy of the stored envelope body, if still retained
    message_plaintext     TEXT CHECK (char_length(message_plaintext) <= 20000), -- supplied by the reporter, unverified
    state                 SMALLINT NOT NULL DEFAULT 0, -- 0 open, 1 actioned, 2 dismissed
    decided_at            TIMESTAMPTZ,
    decision_summary      TEXT CHECK (char_length(decision_summary) <= 5000), -- shown to the submitter on the status page
    created_at            TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX reports_open ON reports (created_at) WHERE state = 0;
CREATE INDEX reports_target ON reports (target_type, target_id);
CREATE INDEX reports_age ON reports (created_at);
CREATE INDEX reports_reporter ON reports (reporter_id) WHERE reporter_id IS NOT NULL; -- purge, export, the SET NULL of a deleted user
CREATE TABLE moderation_actions (
    id              BIGINT PRIMARY KEY,
    moderator_id    BIGINT NOT NULL,                -- numeric id kept after the moderator's user is purged
    target_type     SMALLINT NOT NULL,
    target_id       BIGINT NOT NULL,
    target_owner_id BIGINT NOT NULL,
    action          SMALLINT NOT NULL,              -- 1 remove, 2 restrict, 3 suspend_user, 4 dismiss
    ground          SMALLINT NOT NULL,              -- 1 illegal_content, 2 terms
    reference       TEXT NOT NULL CHECK (char_length(reference) BETWEEN 1 AND 500),
    facts           TEXT NOT NULL CHECK (char_length(facts) BETWEEN 1 AND 5000),
    automated       BOOLEAN NOT NULL DEFAULT false,
    block_reupload  BOOLEAN NOT NULL DEFAULT false,
    preserve        BOOLEAN NOT NULL DEFAULT false,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX moderation_actions_age ON moderation_actions (created_at); -- reports.prune
CREATE TABLE action_reports (
    action_id BIGINT NOT NULL REFERENCES moderation_actions(id),
    report_id BIGINT NOT NULL REFERENCES reports(id) ON DELETE CASCADE,
    PRIMARY KEY (action_id, report_id)
);
CREATE INDEX action_reports_report ON action_reports (report_id); -- the cascade of a report's deletion
CREATE TABLE statements_of_reasons (
    id         BIGINT PRIMARY KEY,
    action_id  BIGINT NOT NULL UNIQUE REFERENCES moderation_actions(id),
    user_id    BIGINT NOT NULL,                     -- numeric id kept for the retention period
    body       JSONB NOT NULL,                      -- StatementView shape
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX statements_user ON statements_of_reasons (user_id, id DESC);
-- Never changed (THREAT-MODEL section 6): the application appends, reads and, for reports.prune, deletes.
REVOKE ALL ON moderation_actions, action_reports, statements_of_reasons FROM sn_app;
GRANT SELECT, INSERT, DELETE ON moderation_actions, action_reports, statements_of_reasons TO sn_app;
```

#### 4.3.9 0011_devices.sql

```sql
CREATE TABLE devices (
    id            BIGINT PRIMARY KEY,
    user_id       BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name          TEXT NOT NULL CHECK (char_length(name) <= 64),           -- shown to the owner only
    signature_key BYTEA NOT NULL CHECK (octet_length(signature_key) = 32),
    certificate   BYTEA CHECK (octet_length(certificate) = 64),  -- under identities.identity_key at identity_seq
    identity_seq  BIGINT,                           -- the identity key generation that signed it
    issued_at_ms  BIGINT,
    expires_at_ms BIGINT,                           -- at most 14 days after issued_at_ms; renewed by an active device
    certified_at  TIMESTAMPTZ,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at    TIMESTAMPTZ
);
CREATE INDEX devices_user ON devices (user_id) WHERE revoked_at IS NULL;
CREATE INDEX devices_pending ON devices (created_at) WHERE certified_at IS NULL AND revoked_at IS NULL;
CREATE INDEX devices_revoked ON devices (revoked_at) WHERE revoked_at IS NOT NULL;
CREATE UNIQUE INDEX devices_signature_key ON devices (signature_key);   -- one device row per key, revoked rows included
CREATE TABLE key_packages (
    id          BIGINT PRIMARY KEY,
    device_id   BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    key_package BYTEA NOT NULL CHECK (octet_length(key_package) <= 4096),
    last_resort BOOLEAN NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX key_packages_device ON key_packages (device_id, id) WHERE NOT last_resort;
CREATE UNIQUE INDEX key_packages_last_resort ON key_packages (device_id) WHERE last_resort;
CREATE TABLE history_transfers (
    target_device_id BIGINT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    source_device_id BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    blob_key         BYTEA NOT NULL,
    byte_size        BIGINT NOT NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at       TIMESTAMPTZ NOT NULL           -- created_at + 7 days
);
CREATE TABLE backups (
    user_id        BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    device_id      BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE, -- the one device allowed to write it
    blob_key       BYTEA NOT NULL,
    byte_size      BIGINT NOT NULL,
    kdf_salt       BYTEA NOT NULL CHECK (octet_length(kdf_salt) = 16),
    format_version INTEGER NOT NULL,
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- 0017 (Revision 77): the short code comparison of a link, one row for each pending target
CREATE TABLE link_sas (
    target_device_id BIGINT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    source_device_id BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    nonce_a          BYTEA NOT NULL CHECK (octet_length(nonce_a) = 16),
    nonce_b          BYTEA CHECK (octet_length(nonce_b) = 16),
    expires_at       TIMESTAMPTZ NOT NULL           -- created + 15 minutes
);
```

#### 4.3.10 0012_chat.sql

```sql
CREATE TABLE conversations (
    id            BIGINT PRIMARY KEY,
    group_id      BYTEA NOT NULL UNIQUE CHECK (octet_length(group_id) BETWEEN 16 AND 64),
    is_direct     BOOLEAN NOT NULL,
    direct_key    BYTEA UNIQUE,                     -- direct only: smaller user id be8 || larger user id be8
    admin_user_id BIGINT,                           -- group only: the member who may remove others
    created_by    BIGINT REFERENCES users(id) ON DELETE SET NULL,
    epoch         BIGINT NOT NULL DEFAULT 0,
    next_seq      BIGINT NOT NULL DEFAULT 1,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (is_direct = (direct_key IS NOT NULL))
);
CREATE TABLE conversation_members (
    conversation_id BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    user_id         BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    state           SMALLINT NOT NULL,              -- 0 requested, 1 accepted, 2 left, 3 declined, 4 removed
    added_by        BIGINT REFERENCES users(id) ON DELETE SET NULL, -- the member who added this one; NULL once that user is purged
    joined_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (conversation_id, user_id)
);
CREATE INDEX conversation_members_user ON conversation_members (user_id) WHERE state IN (0, 1);
CREATE TABLE conversation_devices (
    conversation_id BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    device_id       BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    added_at_seq    BIGINT NOT NULL,                -- first seq this device may fetch
    acked_seq       BIGINT NOT NULL DEFAULT 0,
    stale           BOOLEAN NOT NULL DEFAULT false, -- rejoin in progress: still in the tree, delivery skips it, the readd commit clears it
    PRIMARY KEY (conversation_id, device_id)
);
CREATE INDEX conversation_devices_device ON conversation_devices (device_id);
CREATE TABLE pending_device_adds (
    conversation_id BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    device_id       BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    readd           BOOLEAN NOT NULL DEFAULT false, -- rejoin: the commit removes the old leaf and adds the new one
    claimed_by      BIGINT,                         -- member device holding the add
    claimed_until   TIMESTAMPTZ,
    claims          SMALLINT NOT NULL DEFAULT 0,    -- 0015: key packages the claim route took for this add; at most 2
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (conversation_id, device_id)
);
CREATE INDEX pending_device_adds_device ON pending_device_adds (device_id);
CREATE INDEX pending_device_adds_claimed_by ON pending_device_adds (claimed_by) WHERE claimed_by IS NOT NULL;
CREATE TABLE pending_removals (
    conversation_id BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    device_id       BIGINT NOT NULL,
    reason          SMALLINT NOT NULL,              -- 1 revoked, 2 member left, 3 member removed, 4 member declined, 5 identity reset
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (conversation_id, device_id)
);
CREATE TABLE chat_messages (
    conversation_id  BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    seq              BIGINT NOT NULL,
    sender_device_id BIGINT NOT NULL,
    client_msg_id    BYTEA NOT NULL CHECK (octet_length(client_msg_id) = 16),
    content_type     SMALLINT NOT NULL,             -- 1 application, 2 proposal, 3 commit
    epoch            BIGINT NOT NULL,
    body             BYTEA NOT NULL,
    declared         JSONB,                         -- commits: {"adds":[Id],"removes":[Id]}
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (conversation_id, seq),
    UNIQUE (conversation_id, sender_device_id, client_msg_id)
);
CREATE INDEX chat_messages_age ON chat_messages (created_at);
CREATE TABLE chat_welcomes (
    id              BIGINT PRIMARY KEY,
    device_id       BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    conversation_id BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    commit_seq      BIGINT NOT NULL,
    body            BYTEA NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    group_id        BYTEA NOT NULL,                 -- 0015: the group the Welcome is for
    epoch           BIGINT NOT NULL,                -- 0015: the epoch after the commit
    roster          JSONB NOT NULL,                 -- 0015: ["<device id>",...] ascending: every leaf the tree holds after the commit (leaf rows and devices with a pending removal)
    added           JSONB NOT NULL                  -- 0015: the same shape, the devices this commit added
);
CREATE INDEX chat_welcomes_device ON chat_welcomes (device_id);
CREATE INDEX chat_welcomes_age ON chat_welcomes (created_at);
CREATE TABLE attachment_blobs (
    blob_key    BYTEA PRIMARY KEY,
    uploader_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    byte_size   BIGINT NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX attachment_blobs_age ON attachment_blobs (created_at);
```

#### 4.3.11 0013_privacy.sql

```sql
CREATE TABLE exports (
    id         BIGINT PRIMARY KEY,
    user_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    state      SMALLINT NOT NULL DEFAULT 0,         -- 0 queued, 1 ready, 2 failed, 3 expired
    blob_key   BYTEA,
    byte_size  BIGINT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ
);
CREATE INDEX exports_user ON exports (user_id, created_at DESC);
CREATE INDEX exports_expiry ON exports (expires_at) WHERE state = 1;
```

#### 4.3.12 0020_notes.sql (notes)

```sql
CREATE TABLE notes (
    author_id  BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,   -- one note per account
    id         BIGINT NOT NULL UNIQUE,                                      -- what the routes name; new on every replacement
    body       TEXT NOT NULL CHECK (char_length(body) BETWEEN 1 AND 720),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL DEFAULT now() + interval '24 hours',
    CHECK (expires_at > created_at AND expires_at <= created_at + interval '24 hours')
);
CREATE INDEX notes_expires_at ON notes (expires_at);
CREATE TABLE note_likes (
    note_id    BIGINT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
    liker_id   BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (note_id, liker_id)
);
CREATE INDEX note_likes_liker ON note_likes (liker_id);
ALTER TABLE users ADD COLUMN hide_notes BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE reports ADD COLUMN target_text TEXT CHECK (char_length(target_text) <= 720);
```

Rules of the module (`crates/sn-social/src/notes.rs`):

- The text is checked in the handler before anything is spent, and a refusal is 422 with the rule it broke in `extra.reason`: `characters` (control characters, line feed and tab included, the bidirectional embedding, override and isolate characters, the line and paragraph separators and U+FEFF, the rule `PATCH /me` applies to a bio), `empty` (after the ends are trimmed, only white space or characters that show nothing: the zero width and formatting characters, the filler characters, the variation selectors, the tag characters), `start` (the first character is one that joins the character before it, a combining mark, a joiner, a variation selector, a skin tone or a vowel sign), `tags` (a tag character outside an emoji tag sequence: the black flag, tags from space to tilde, the cancel tag), `too_many` (more than 720 code points), `too_long` (more than 60 characters) and `marks` (more than four nonspacing or enclosing marks on one character, the variation selectors and the keycap not counted). The checks run in that order, and the screen applies the same rules in the same order with its own sentence for each. A character is an extended grapheme cluster as UAX 29 defines it, counted with the `unicode-segmentation` crate (DESIGN 6.6); the browser counts with its own segmenter. For every text the shared table `web/src/lib/notes/note_text_cases.json` holds (Latin with marks, emoji sequences, flags, keycaps, Hangul jamo, Devanagari, Tamil, Sinhala, Thai, Lao, Khmer, Myanmar and Tibetan) the server counts no more than the browser did when the table was made, and accepts every text the browser counts at 60 characters or fewer and 720 code points or fewer; where the two differ the browser, which counts more, is the stricter, so a note the screen shares is never refused for its length. The count is for the limit only and never for what is stored.
- **Who reads a note** is one SQL condition, applied in the statement that loads the note, used by the tray, by a like and by a report: the note is unexpired; its author and the reader are active and not restricted; the reader follows the author and the author follows the reader, both rows of `follows` (a pending `follow_requests` row is no follow); neither blocks the other; the reader has not muted the author. The author reads their own note while active and not restricted. A note a reader may not read answers 404 `not_found`, like a missing note and an id that is not an id.
- A put first checks that the caller is active and not restricted, before the rate rule is touched, so a restricted account gets 403 `account_restricted` ("account is restricted", a code of its own so the screen can say what is true), and nothing is stored and no allowance is spent. It then takes the author's `users` row `FOR NO KEY UPDATE`, which makes the puts of one account run one after the other (no put answers 409), deletes the old note (its likes cascade) and inserts the new one in one transaction. A like reads the note's author inside its own transaction, takes the `users` rows of the reader and of that author (the reader's alone when no such note exists) `FOR KEY SHARE` in ascending id order, then runs one statement that likes the note when the reader may read it: a block, which takes both rows `FOR UPDATE`, or a purge either commits first and is seen, or waits for the like. A note that is missing, hidden from the reader, the reader's own, or replaced while the like ran (SQLSTATE 23503 from the insert) answers 404 and rolls back, so every refused like runs the same statements and takes the same round trips. An erasure of the reader is the one other writer: the purge takes the `users` row `FOR UPDATE`.
- An unlike deletes the caller's own like row and answers 204 whatever the note, so it tells nothing about a note and a reader who lost access can still take their like back.
- Only the author reads likes: `like_count` is in the author's own copy of `GET /notes` and nowhere else, and `GET /me/note/likes` lists the likers of the caller's own note who are in its audience now (the rule of reading it asked of the liker: active and unrestricted, mutual accepted follows, no block either way, no mute of the author), newest first, at most 100, with the total of those; the same likers make the `like_count` of the author's copy. A like is kept when its liker leaves the audience and counts again when they return. No answer of the likes list is paged, so an author with more than 100 likers reads the newest 100.
- A like creates no notification: the notification kinds each name a post, a comment, a statement or a report, and a note is none of them. The author reads who liked in their own note's sheet.
- A moderator removes a note with `POST /mod/actions` (`target_type` `note`, `remove`, or `suspend_user` or `dismiss`): the hook deletes the row and its likes in the action's transaction, and the statement of reasons is written as for a post. A report of a note stores the text reported in `reports.target_text`, so the queue still shows what was reported after the note expired or was replaced. The text is kept like the plaintext of a reported message: the erasure of the note's author or of the reporter leaves the report row and the text for `safety.report_retention_days`, and `reports.prune` deletes the row and the text together (`a_reported_notes_text_follows_the_retention_of_its_report`).
- Erasure: `Social::purge_user` deletes the user's likes of notes and their note, inside the transaction that holds the user's `users` row; the foreign keys would delete both when the row goes, and the explicit statements keep the purge's own order. The export holds `note` (the note, whether or not it has expired, until the job deletes it) and `note_likes` (the likes given, with the note's id) beside the posts, comments and likes.
- Every answer of a note route carries `Cache-Control: no-store`. A note's `created_at` and `expires_at` are stored and shown to its audience at full precision. The quote of a reply is a line of an ordinary message and is not verified: a sender can write any quote, and the recipient sees it as the sender's text, not as the note.
- The tray reads from the viewer's follows: its statement joins `follows` of the viewer to the notes of the people they follow and adds the viewer's own note, with the rule of reading in the same words, so its cost follows the viewer's graph and not the number of live notes (a test compares the tray with the rule for every edge case). The primary keys of `follows` and `notes` serve it and no index is added.
- "Hide notes" hides other people's notes from the viewer's tray; the viewer's own tile stays, so they can read who liked their note and delete it.
- The compose sheet says: notes are not encrypted, mutual followers can see the note for 24 hours, and a moderator can read it if it is reported.
- The rate rule `note` has a burst of 10 and a rate of 10 an hour, which is a burst of ten and then one more every 6 minutes, so 20 notes fit in the first hour. A refusal says only how long to wait: "You have changed your note often. Try again in N minutes."
- The hub carries no live event for notes: the tray reads `GET /notes` when it opens and when the window gains focus, and at most every 30 seconds after the last read.

#### 4.3.13 0021_instants.sql

Instants: a photo taken in the app at the moment of sending, which each mutual follower of the author opens once within 24 hours and which the author keeps in a private archive for `instants.archive_days`. The tables are new, so no earlier release waits on the migration. `instants.media_id` has no foreign key, as `post_media` has none: `Media::attach` checks the asset and its owner. The row also keeps the place of its photo (`photo_key`, `photo_ext`, the size of the largest rendition), the pointer moderators read held evidence through whatever becomes of the asset.

```sql
CREATE TABLE instants (
    id BIGINT PRIMARY KEY,
    author_id BIGINT NOT NULL, -- no foreign key: a held instant outlives an erased author
    media_id BIGINT NOT NULL,
    photo_key BYTEA NOT NULL, photo_ext SMALLINT NOT NULL, photo_width INTEGER NOT NULL, photo_height INTEGER NOT NULL,
    caption TEXT NOT NULL DEFAULT '' CHECK (char_length(caption) <= 400),
    state SMALLINT NOT NULL DEFAULT 1 CHECK (state BETWEEN 1 AND 5), -- 1 sent, 2 unsent, 3 removed, 4 expired, 5 deleted by author
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE instant_opens (
    instant_id BIGINT NOT NULL REFERENCES instants(id) ON DELETE CASCADE,
    viewer_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    opened_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (instant_id, viewer_id)
);
CREATE TABLE instant_reactions (
    instant_id BIGINT NOT NULL,
    viewer_id BIGINT NOT NULL,
    emoji SMALLINT NOT NULL CHECK (emoji BETWEEN 1 AND 6),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (instant_id, viewer_id),
    FOREIGN KEY (instant_id, viewer_id) REFERENCES instant_opens (instant_id, viewer_id) ON DELETE CASCADE
);
CREATE TABLE instant_sends (author_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE, sent_at TIMESTAMPTZ NOT NULL DEFAULT now());
CREATE TABLE instant_settings (user_id BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE, hidden BOOLEAN NOT NULL DEFAULT false);
```

The primary key of `instant_opens` is what makes a second open impossible, whatever the application does. A reaction references an open, so a viewer who has not opened an instant cannot have reacted. `instant_sends` holds one content free row for each instant sent in the last 24 hours, so the 30 a day rule still counts an instant its author deleted from the archive. `instant_settings` holds the viewers who chose Hide Instants. `instants_gone` indexes states 3 and 5, the tombstones the hourly job ends. The indexes are in the migration. States 3 and 5 are tombstones: they exist only while an evidence hold names the instant (4.4.5). The migration adds `evidence_holds.instant_id`, null for the holds of other content, which a hold placed for an instant sets.

### 4.4 HTTP API

#### 4.4.1 Conventions

- Base path is `/api/v1`. Requests and responses are JSON, `Content-Type: application/json`, UTF-8. Every JSON body is read through `sn_core::Json`, with request types marked `deny_unknown_fields`; every request body is a JSON object, and any other top level value is 400 `bad_request`.
- Body caps: 64 KiB by default (`http.max_json_body_bytes`), applied by sn-api's body limit layer; the route crates set none. `POST /conversations/{id}/messages` allows up to `chat.message_body_limit_bytes` (2 MiB). The upload `PUT` is capped by the upload's declared size.
- Ids are JSON strings of decimal digits. Timestamps are RFC 3339 strings in UTC. Binary data is standard base64 with padding.
- Cursors are opaque strings that the client sends back unchanged. `limit` defaults to 20 and is clamped to 50.
- Authentication uses the `sid` cookie (section 4.4.4).
- Origin check: every request whose method is not GET, HEAD or OPTIONS must carry an `Origin` header equal to `http.public_origin`, else 403 `forbidden`. `GET /stream/counters` must match when it carries an Origin. The WebSocket upgrade must carry a matching Origin. This, plus `SameSite=Lax`, is the CSRF defence (ADR-16).
- The client address is the last entry of the last `X-Forwarded-For` header line when the TCP peer is a loopback address (127.0.0.0/8 or ::1, plain or IPv4 mapped), else the peer. Caddy is configured with no `trusted_proxies`, so it replaces any header a client sends (`sn_core::client_ip`). The entry may carry a port and, for IPv6, brackets. An empty or unparseable entry gives the peer, never an entry to its left. An IPv4 mapped IPv6 address is returned as plain IPv4.
- Error body for every 4xx and 5xx: `{"error":{"code":"<code>","message":"<human text>"}}`, and where a route or the table below says so, an object `"extra"` inside `"error"`, for example `{"error":{"code":"offset_mismatch","message":"upload offset is 1048576","extra":{"offset":1048576}}}`.

| code | status |
|---|---|
| bad_request | 400 |
| validation_failed | 422 |
| unauthenticated | 401 |
| invalid_credentials | 401 |
| forbidden | 403 |
| step_up_required | 403 |
| quota_exceeded | 403 |
| under_minimum_age | 403 |
| account_restricted | 403 |
| not_found | 404 |
| conflict | 409 |
| username_taken | 409 |
| epoch_conflict | 409, extra `{"current_epoch":int}` |
| removal_pending | 409, extra `{"pending_removals":[Id]}` |
| offset_mismatch | 409, extra `{"offset":int}`, plus the `Upload-Offset` header with the same value |
| payload_too_large | 413 |
| unsupported_media_type | 415 |
| rate_limited | 429, with `Retry-After` seconds, except the per device limit on link hellos (`extra.reason` `link_hellos`), which names no wait because none lifts it |
| gone | 410 |
| unavailable | 503, with `Retry-After` seconds (1 unless the error sets more) |
| internal | 500 |

- A resource the caller may not see answers 404, never 403, so existence does not leak (blocked users, private posts, other users' uploads and devices, message permission denied). 403 is used only where the caller already knows the object exists: a member acting outside their rights in their own conversation, or a non-moderator on `/mod`.
- Open item: a suspended account has no error code of its own; password login answers 403 `forbidden` once the password verified, so the web client shows the neutral "You cannot sign in with this account right now." until a distinct code exists (DECISIONS Revision 15).

#### 4.4.2 Shapes

```
Page<T>       = {"items":[T],"next_cursor":string|null}
UploadPurpose = "post_image"|"post_video"|"reel_video"|"story_video"|"avatar"|"chat_attachment"|"history_archive"|"backup"
ImageRef      = {"thumbhash":"<b64>","width":int,"height":int,"renditions":[{"url":string,"width":int,"height":int}]}
UserBrief     = {"id":Id,"username":string,"display_name":string,"avatar":ImageRef|null,"is_private":bool}
Settings      = {"feed_mode_default":"ranked"|"chronological","reels_mode_default":"ranked"|"popular",
                 "is_private":bool,"show_activity":bool,"hide_notes":bool}
Me            = {"user":UserBrief,"role":"user"|"moderator"|"admin","is_minor":bool,"settings":Settings,"bio":string,
                 "pending_deletion_at":ts|null,"has_password":bool,"security_events_since_last_seen":int}
IdentityUpload= {"identity_key":"<b64 32>","escrow":"<b64 48: AES-256-GCM ciphertext of the 32 byte seed, then the 16 byte tag; the nonce is not stored>","escrow_salt":"<b64 16>"}
SecurityEvent = {"action":"auth.recovery_used"|"auth.password_changed"|"auth.passkey_added"|"auth.passkey_removed"|"auth.recovery_codes_regenerated"|"identity.rotated"|"identity.reset"|"device.certified"|"device.revoked"|"auth.login_failed_burst"|"auth.passkey_clone_suspected","at":ts}
NoteView      = {"id":Id,"author":UserBrief,"text":string,"created_at":ts,"expires_at":ts,"liked":bool,"mine":bool,
                 "like_count":int}   (like_count is present only when mine is true, the author's own copy)
Relationship  = {"following":"none"|"requested"|"following","followed_by":bool,"muting":bool}
Profile       = {"user":UserBrief,"bio":string,"post_count":int,"follower_count":int,"following_count":int,
                 "relationship":Relationship|null,"can_view_posts":bool}
MediaView     = {"id":Id,"kind":"image"|"video","state":"uploaded"|"processing"|"ready"|"failed","failure":FailCode|null,
                 "width":int|null,"height":int|null,"duration_ms":int|null,"thumbhash":"<b64>"|null,
                 "renditions":[{"url":string,"width":int,"height":int}],"poster":{"url":string,"width":int,"height":int}|null,
                 "hls":string|null}
PostView      = {"id":Id,"author":UserBrief,"kind":"photo"|"video"|"reel"|"story","state":"processing"|"published"|"failed"|"removed",
                 "caption":string,"media":[MediaView],"created_at":ts,"published_at":ts|null,"expires_at":ts|null,
                 "counts":{"likes":int,"comments":int},"liked":bool}
CommentView   = {"id":Id,"post_id":Id,"author":UserBrief,"body":string,"created_at":ts}
FeedPage      = {"items":[PostView],"next_cursor":string|null,"request_id":"<32 hex>","mode":"ranked"|"chronological"|"popular"}
StoryTrayEntry= {"user":UserBrief,"latest_story_at":ts,"story_count":int}
Notification  = {"id":Id,"kind":"like"|"comment"|"follow"|"follow_request"|"follow_approved"|"statement"|"report_decision",
                 "actor":UserBrief|null,"post_id":Id|null,"comment_id":Id|null,"statement_id":Id|null,"report_id":Id|null,
                 "created_at":ts,"read":bool}
SessionView   = {"id":Id,"created_at":ts,"last_seen_at":ts,"user_agent":string,"current":bool}
PasskeyView   = {"credential_id":"<b64url>","name":string,"created_at":ts,"last_used_at":ts|null}
StorageView   = {"total_bytes":int,"total_limit":int,"day_bytes":int,"day_limit":int}
OwnDevice     = {"id":Id,"name":string,"signature_key":"<b64>","certificate":"<b64>"|null,"issued_at_ms":int|null,
                 "expires_at_ms":int|null,"created_at":ts,"state":"pending"|"active"|"revoked",
                 "identity_seq":int|null}   -- the sequence the certificate was issued under; null while pending (Revision 77)
Directory     = {"user_id":Id,"identity_key":"<b64>","identity_seq":int,"prev_identity_key":"<b64>"|null,"rotation_signature":"<b64>"|null,
                 "rotation_due":bool,"identity_reset_at":ts|null,
                 "devices":[{"id":Id,"signature_key":"<b64>","certificate":"<b64>","issued_at_ms":int,"expires_at_ms":int}]}
Conversation  = {"id":Id,"group_id":"<b64>","is_direct":bool,"admin_user_id":Id|null,
                 "members":[{"user":UserBrief,"state":"requested"|"accepted"|"left"|"declined"|"removed"}],
                 "my_state":"requested"|"accepted","epoch":int,"last_seq":int,"my_acked_seq":int|null,"pending_removals":[Id]}
Envelope      = {"conversation_id":Id,"seq":int,"sender_device_id":Id,"content_type":"application"|"proposal"|"commit",
                 "epoch":int,"mls_message":"<b64>","declared":{"adds":[Id],"removes":[Id]}|null,"created_at":ts}
WelcomeView   = {"id":Id,"conversation_id":Id,"commit_seq":int,"welcome":"<b64>"}
WelcomeRow    = WelcomeView + {"group_id":"<b64>","epoch":int,"roster":["<device id>",...],"added":["<device id>",...]}   (device ids as decimal strings, ascending, no user id)   (the REST listing; roster, added, epoch and group_id are written from server state when the commit is accepted, never from the request)
PendingAdd    = {"conversation_id":Id,"device_id":Id,"user_id":Id,"readd":bool,"claimed_by":Id|null}
StatementView = {"id":Id,"action":"remove"|"restrict"|"suspend_user","target_type":"post"|"comment"|"note"|"user"|"message",
                 "target_id":Id|null,"ground":"illegal_content"|"terms","reference":string,"facts":string,"automated":bool,
                 "redress":string,"duration":"until further notice"|null,"created_at":ts}
NoticeStatus  = {"id":Id,"state":"open"|"actioned"|"dismissed","received_at":ts,"decided_at":ts|null,"decision":string|null}
QueueItem     = {"report":{"id":Id,"source":"user_report"|"notice","category":Category,"explanation":string,
                 "target_type":"unknown"|"post"|"comment"|"user"|"message","target_id":Id|null,"target_url":string|null,
                 "message":{"conversation_id":Id,"seq":int,"sender_device_id":Id|null,"plaintext":string,"ciphertext_retained":bool,
                 "plaintext_verified":false}|null,"created_at":ts},
                 "target":PostView|CommentView|UserBrief|null,"open_reports_on_target":int,
                 "decided_by":"moderator"|"admin","no_eligible_decider":bool}
```

`Relationship` has no `blocking`: a block answers 404 to both users, the blocker included (PRD R13, THREAT-MODEL section 6), so the blocker sees the blocked user only in `GET /me/blocks`.

#### 4.4.3 Routes

Auth column: `none` means no session is needed, `user` means signed in and active, and `mod` means role moderator or admin. Every `user` route answers 401 `unauthenticated` without a valid session. Every route may answer 429 `rate_limited` where section 4.12 names a rate action for it. The Statuses column lists only the statuses besides 401 and 429.

`PublicKeyCredentialCreationOptionsJSON`, `PublicKeyCredentialRequestOptionsJSON`, `RegistrationResponseJSON` and `AuthenticationResponseJSON` are the JSON forms of WebAuthn Level 3, produced and parsed by webauthn-rs.

Accounts (owner crate `sn-accounts`)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| POST /auth/signup/password | none | `{"username":s,"password":s,"birth_month":"YYYY-MM","terms_version":int,"invite_code":s\|null,"identity":IdentityUpload}` | 201 `{"me":Me,"recovery_codes":[s x10]}` + Set-Cookie + `Cache-Control: no-store`, also for a repeat inside the sign up resume window | 409 username_taken, 422, 403 under_minimum_age, 403 forbidden (invite missing, malformed, unknown or used in invite mode; any sign up in closed mode) |
| POST /auth/signup/passkey/start | none | the same fields without `password` (the identity upload is sealed in the challenge token and written by finish) | 200 `{"challenge_id":s,"options":PublicKeyCredentialCreationOptionsJSON}` (`challenge_id` an opaque token, DECISIONS Revision 26) | 403, 409, 422, 429 (`signup`) |
| POST /auth/signup/passkey/finish | none | `{"challenge_id":s,"credential":RegistrationResponseJSON}` | 201 `{"me":Me,"recovery_codes":[s x10]}` + Set-Cookie | 403 (sign up closed or invite only since the start, or the invite used since), 404 (token expired, altered, of another kind, or from before a restart), 409 (username taken since the start; the sign up of this token finished already; the passkey is registered already), 422 (terms changed since the start, a registration that fails, or a passkey the browser reports as not discoverable: `extra` `{"reason":"not_discoverable"}`), 429 (`passkey_finish_ceiling`, for any finish past the address's ceiling, before any work; `passkey_finish`, for a registration that failed verification once the address's budget is spent; a finish that succeeds spends nothing of it) |
| POST /auth/login/password | none | `{"username":s,"password":s}` | 200 `{"me":Me}` + Set-Cookie + `Cache-Control: no-store` | 401 invalid_credentials (also when the password verified against a hash that a password change or a recovery replaced before the session could start), 403 forbidden (suspended, answered only after the password verified; a wrong password for a suspended user is 401) |
| POST /auth/login/passkey/start | none | `{}` | 200 `{"challenge_id":s,"options":PublicKeyCredentialRequestOptionsJSON}` (`challenge_id` an opaque token) | 429 |
| POST /auth/login/passkey/finish | none | `{"challenge_id":s,"credential":AuthenticationResponseJSON}` | 200 `{"me":Me}` + Set-Cookie | 401 (refused, or a suspected clone), 403 (suspended), 404 (token expired, altered, of another kind, or from before a restart), 409 (the passkey accepted this token or a newer one already, another use of the passkey finished since this token was issued, or the clock went back; start again), 429 (`passkey_finish_ceiling`, for any finish past the address's ceiling, before any work; `passkey_finish`, for a failed verification once the address's budget is spent; or `passkey_login` by user once the assertion verified) |
| POST /auth/recover | none | `{"username":s,"recovery_code":s,"new_password":s}` | 200 `{"me":Me}` + Set-Cookie + `Cache-Control: no-store`; every other session of the user is ended and an `auth.recovery_used` security event is recorded, in the transaction that consumes the code | 401 invalid_credentials (one answer for an unknown name, a wrong or used code and an impossible name), 403 forbidden (suspended, answered only to a valid code, which is kept), 422 (malformed code or new password, before the rate check) |
| POST /auth/logout | user | `{}` | 204 + cleared cookie + `Cache-Control: no-store` | |
| GET /me | user | | 200 Me | |
| PATCH /me | user | `{"display_name":s?,"bio":s?,"settings":{partial Settings}?}` | 200 Me | 422 (ranked mode for a minor) |
| POST /me/password | user | `{"current_password":s\|null,"new_password":s}` | 204, all other sessions ended | 401 invalid_credentials (wrong password, or the password changed since it was checked), 401 unauthenticated (the session ended meanwhile), 403 step_up_required, 422 |
| POST /me/recovery-codes | user | `{"password":s\|null}` | 200 `{"recovery_codes":[s x10]}` + `Cache-Control: no-store`, old codes void | 401 (as for the password change), 403 step_up_required |
| GET /me/passkeys | user | | 200 `[PasskeyView]` | |
| POST /me/step-up/passkey/start | user | `{}` | 200 `{"challenge_id":Id,"options":PublicKeyCredentialRequestOptionsJSON}` | 404 (no passkey), 409 conflict (8 live ceremonies of the user, `extra` `{"limit":"passkey_ceremonies"}`), 429 (`step_up`) |
| POST /me/step-up/passkey/finish | user | `{"challenge_id":Id,"credential":AuthenticationResponseJSON}` | 204; sets `sessions.stepped_up_at` | 401 (refused, or a suspected clone), 403, 404, 409 (another use of the passkey stored a higher counter first; start again) |
| GET /me/security-events?cursor&limit | user | | 200 Page\<SecurityEvent\> (from the audit log rows about this user), newest first | 400 (a cursor not handed out, a limit that is not a number) |
| POST /me/passkeys/start | user | `{"name":s,"password":s\|null}` | 200 `{"challenge_id":Id,"options":PublicKeyCredentialCreationOptionsJSON}` | 401, 403 step_up_required, 409 conflict (10 passkeys, `extra` `{"limit":"passkeys"}`; or 8 live ceremonies of the user, `extra` `{"limit":"passkey_ceremonies"}`), 429 (`step_up`), 422 (a name over 64 characters or holding a character `display_name` refuses) |
| POST /me/passkeys/finish | user | `{"challenge_id":Id,"credential":RegistrationResponseJSON}` | 204 | 404, 409 conflict (10 passkeys, `extra` `{"limit":"passkeys"}`), 422 (a registration that fails, a passkey the browser reports as not discoverable: `extra` `{"reason":"not_discoverable"}`, or a passkey registered already) |
| DELETE /me/passkeys/{credential_id} | user | `{"password":s\|null}`, or no body and no Content-Type (password null) | 204; ends the user's other sessions and every session's step up | 400 (a body that is not the object), 401 (wrong password, or the session ended), 403 step_up_required, 404 (not the caller's passkey, or not base64url), 409 conflict (last sign in factor), 415 (a body without the JSON Content-Type) |
| GET /me/sessions | user | | 200 `[SessionView]` | |
| DELETE /me/sessions/{session_id} | user | | 204; for the current session also a cleared cookie + `Cache-Control: no-store` | 404 (unknown, another user's, ended, expired, or idle past `auth.session_idle_days`: one answer) |

Rules for the account routes (design choices unless cited):

- **Age at month granularity.** The visitor is treated as born on the last day of `birth_month`. Sign up is allowed when that day plus the minimum age is on or before today (UTC). `adult_from` is the day after that day plus 18 years. The month itself is never stored. `adult_from` is stored only while it is ahead: an adult at sign up gets the sentinel date 1970-01-01, and a minor keeps the real date, which shows the birth month and year, until that day has passed, when the daily job `users.adult_date` replaces it by the sentinel. Every reader compares `adult_from` with today and nothing else, so the sentinel answers them the same way (`age::is_minor`, the three SQL comparisons in sn-chat, sn-devices and sn-graph, and the export). `birth_month` is `YYYY-MM` from 1900-01 to the current month (UTC); any other value answers 422 `validation_failed`.
- **Defaults.** Adults start with `is_private` false, `show_activity` true and the ranked modes; minors with `is_private` true, `show_activity` false, home chronological and reels popular.
- **Terms.** `terms_version` must equal `auth.terms_version`, else 422.
- **Sign up order.** The body is validated first (username shape, password of 12 to 128 bytes, birth month, terms, identity lengths, the invite's format, the age rule), then the `signup` rate check, then the invite is checked without a place in the Argon2 gate, then the password is hashed holding one place, then the transaction runs. A malformed body spends no rate budget.
- **Sign up resume window.** For `auth.signup_resume_minutes` (10) after an account is created, a repeat of `POST /auth/signup/password` resumes it when all of these hold: the same username (case insensitively); an identity byte for byte equal to the stored one (`identity_key`, `escrow`, `escrow_salt`, compared in constant time); a password that verifies against the stored hash; no recovery code used; the password and the identity as created (password hash `updated_at` and identity `created_at` equal to the user's `created_at`, identity seq 1, no reset); no passkey; the account active (not suspended, not pending deletion). In invite mode a repeat must carry a well formed invite code, and which code does not matter: the code the first attempt used up, or another unused one, which the resume does not consume. A repeat with no invite code or a malformed one answers 403 forbidden like any sign up without an invite, whatever the username, before the lookup and before any hash. The answer is exactly a first sign up's: 201 `{"me":Me,"recovery_codes":[s x10]}` with a new session cookie and `Cache-Control: no-store`. In one transaction under the user lock (credential write rule), every session of the user ends (the first attempt's included), a new session starts, ten fresh recovery codes replace the ones never shown, and `auth.signup_resumed` is audited. Of concurrent repeats each commits in turn under the lock, and the last to commit holds the valid session and codes; every earlier answer's session is ended and its codes are void. Order of work: the cheap checks (the username exists, was created within the window, holds exactly this identity: one statement) before the `signup` rate check, which a repeat spends like any sign up (a refused repeat answers 429); then one password verification holding one gate place, and no hash; then the transaction, which checks every condition again. Every other sign up for an existing username answers as before. In open mode, and in invite mode with an unused invite, every refused repeat answers the same 409 username_taken as a taken name after one Argon2 operation (a verification where the taken name costs a hash), with the same status, body and headers. With a well formed invite that is used up or unknown, a refused repeat answers 403 forbidden after its one verification, where a sign up for a taken name with that invite answers 403 before any hash. A repeat never creates a second user or identities row. A passkey sign up has no resume (DECISIONS Revision 26): a resent finish makes a user that exists already and answers 409 `conflict`, changing nothing, since a finish body replayed by whoever recorded it must not get a session or codes. After a lost reply the client keeps the identity under the minted user id until a passkey sign in as that id (the passkey it just made is discoverable), then the user draws recovery codes in the security settings through `POST /me/recovery-codes` under a step up (DECISIONS Revision 33).
- **Text fields.** `display_name` and `bio` refuse with 422 control characters (C0, DEL and C1, newline and tab included), the bidirectional embedding, override and isolate controls (U+202A to U+202E, U+2066 to U+2069), the line and paragraph separators (U+2028, U+2029) and U+FEFF. They accept the zero width joiner and non joiner and the left to right and right to left marks, which emoji sequences and several scripts need. Passwords may hold any bytes: they are hashed, never stored as text.
- **Failed login burst.** When the username key of the `login` rule refuses a login (`RateLimiter::check_all_detailed`) and the user exists, `auth.login_failed_burst` is audited about that user at most once per hour. The request's only work, the same for a known and an unknown username, is an insert attempt of the lowercased name into a set of pending names, after the 429 is decided and holding no place in the Argon2 gate. The set holds at most 4,096 names and inserting a name already pending or being checked is a no op. Before a name enters, an in memory cache of names checked within the last hour (at most 4,096, the oldest leaving first, expiring after the hour) short circuits it, so a flood for one name costs one check per hour and an unknown name is remembered as checked too. When the set is full the name is dropped and counted in `sn_auth_burst_dropped_total`. Four workers drain the set, one name at a time, each in one transaction: find the user, take `pg_advisory_xact_lock(7003, user id folded to 31 bits)`, check for such a row in the last hour through `audit_log_user_events`, and append; an unknown username writes nothing. A failed check is never remembered: it is counted in `sn_auth_burst_check_failed_total` and retried by the same worker up to 5 times with pauses from 50 ms doubling, while the name stays pending; after the last try the name leaves the set unremembered, so the next refusal queues it again. A check can fail on any database error; the retry covers it. The workers hold only a weak reference to the accounts service and stop within a second of the last handle being dropped.
- **Identity at sign up.** Both sign up routes carry `identity` (`IdentityUpload`), created in the browser by `sn-mls` with the recovery key of the recovery kit. The server writes the `identities` row in the sign up transaction, so no signed-in user ever lacks an identity (ADR-49). The web page keeps a sent identity in memory until the outcome is known and, after a network failure or a 5xx, resends the same body, relying on the sign up resume window of this section; a 409 then means the name is taken. It never signs in on its own.
- **Invite codes** are 16 Crockford base32 characters (80 bits), shown as four groups of four, stored as SHA-256 of the uppercased characters without separators.
- **Recovery codes** are 12 Crockford base32 characters (60 bits), shown as three groups of four, stored as SHA-256 over the tag `sn-recovery-code-v1`, the user id (8 bytes big endian) and the uppercased characters without separators, so an offline guess tests one user's codes only. A recovery finds the user first, then the hash; for an unknown name it looks the code up under the id 0, which no user has, so a known and an unknown name do the same two statements. Invite codes, which belong to no user, keep the plain SHA-256; `create_invites` makes 1 to 10,000 per call.
- **Step up** is the password in the request, or a passkey assertion on this session through `POST /me/step-up/passkey/finish` within `auth.step_up_window_minutes` (10). It is required by `POST /me/password` (the current password, or for a user without a password a passkey assertion on this session, so a stolen session cannot set a first password and gain a step up with it), `POST /me/recovery-codes`, `POST /me/passkeys/start`, `DELETE /me/passkeys/{credential_id}`, `DELETE /me` and the identity reset. A fresh session alone never counts.
- **Credential writes.** Password change, recovery code regeneration, recovery, passkey add and removal, the code use of the identity reset rule and identity replacement each lock the user row (`SELECT ... FROM users WHERE id = $1 FOR UPDATE`) as the first statement of their transaction, after any hash, which never runs inside a transaction. Except recovery, which has no session, they then require the caller's session to be live (not ended, not expired, seen within the idle limit), else 401 unauthenticated and nothing written, and the step up to still hold: the password hash it verified is still the stored one, else 401 invalid_credentials, or the passkey assertion is still within its window by `clock_timestamp()`, so waiting for the lock does not extend it, else 403. Lock order: users, then sessions or recovery codes, then identities, then the audit lock; work item 4-E follows it. Of concurrent password changes from several sessions exactly one commits, and a change that a recovery overtakes writes nothing. A passkey removal, like a password change, ends every other session of the user and clears their step up, and clears the caller's own step up too (DECISIONS Revision 26). The password change, the recovery and the passkey removal replace the credential and end the sessions in that one transaction under the user row lock.
- **Session creation.** A session is inserted only in a transaction that holds the user row lock (`SELECT ... FROM users WHERE id = $1 FOR UPDATE`, its first statement) and, under that lock, has confirmed that the credential the sign in verified is still the current one: the password sign in reads the stored password hash again and requires it equal to the one the password was verified against; the passkey sign in reads the passkey row again (`FOR UPDATE`) and requires it to still exist for the user; the recovery consumes its code under the lock; the sign up resume requires the stored hash it verified and an unchanged account. Otherwise it answers as for wrong credentials (401 invalid_credentials, or the taken username answer of a refused resume) and inserts nothing. A credential change that ends sessions takes the same lock, so a sign in either commits its session first, and the change then ends it, or reaches the row after the change and is refused; no session started with a replaced credential stays live (DECISIONS Revision 44).
- **No caching.** Every response that carries a session cookie (set, rotated or cleared) or a secret (recovery codes) has `Cache-Control: no-store`.
- **Security events.** Recovery, password change, passkey added or removed, a suspected passkey clone, recovery codes regenerated, identity rotated or reset, device certified or revoked, and a failed login burst are audited about the user. `Me.security_events_since_last_seen` counts those newer than the session's previous `last_seen_at`, at most 100 (a subquery with LIMIT 100: the count saturates at 100, so a flood of unseen events reads at most 100 index entries and the client shows "99+" past 99), and every device shows a banner with that count on its next page, kept until dismissed, linking the security settings, which list the events (`GET /me/security-events`, DECISIONS Revision 33). Both read `audit_log_user_events`, which holds only these actions, named literally in every statement. The events route runs one statement for every page, `(at, id) < ($2, $3)` newest first with LIMIT a clamped integer literal, the first page bound to the largest cursor (9999-12-31T00:00:00Z and the largest id); a cursor is `<microseconds>_<audit id>` of the last event shown.

Profiles, relationships, notifications (owner `sn-graph`)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| GET /users/by-username/{username} | user | | 200 Profile | 404 |
| GET /users/{user_id}/followers?cursor&limit | user | | 200 Page\<UserBrief\> | 404 |
| GET /users/{user_id}/following?cursor&limit | user | | 200 Page\<UserBrief\> | 404 |
| PUT /users/{user_id}/follow | user | `{}` | 200 `{"following":"following"\|"requested"}` | 404, 409 (a cap of section 4.12, `extra` `{"limit":"followees"\|"follow_requests"}`), 422 (self) |
| DELETE /users/{user_id}/follow | user | | 204 | |
| GET /search/users?q={prefix} | user | | 200 `[UserBrief]` at most 20 | 422 (q shorter than 1 or longer than 30) |
| GET /suggestions/popular-users | user | | 200 `[UserBrief]`, the 5 most followed public users, leaving out the viewer and users the viewer follows | |
| GET /notifications?cursor&limit | user | | 200 Page\<Notification\> | |
| GET /notifications/unread-count | user | | 200 `{"count":int}`, the unread notifications the inbox shows, capped at 100 | |
| POST /notifications/read | user | `{"up_to_id":Id}` | 204 | |
| GET /me/follow-requests?cursor&limit | user | | 200 Page\<UserBrief\> | |
| POST /me/follow-requests/{user_id}/approve | user | `{}` | 204 | 404 |
| DELETE /me/follow-requests/{user_id} | user | | 204 | |
| PUT /me/blocks/{user_id} | user | `{}` | 204 | 404, 422 (self) |
| DELETE /me/blocks/{user_id} | user | | 204 | |
| GET /me/blocks?cursor&limit | user | | 200 Page\<UserBrief\> | |
| PUT /me/mutes/{user_id} | user | `{}` | 204 | 404, 422 |
| DELETE /me/mutes/{user_id} | user | | 204 | |
| GET /me/mutes?cursor&limit | user | | 200 Page\<UserBrief\> | |
| DELETE /me/followers/{user_id} | user | | 204 | |

Graph rules:

- `PUT /users/{user_id}/follow` is idempotent: a target the viewer already follows answers 200 `following`, whether it is public or private, including one that turned private after the follow. Following, unfollowing and following again within 24 hours notifies once.
- A private target the viewer does not follow gets a follow request and answers `requested`, again `requested` while it waits; the target is notified (`follow_request`). A request to a target that has since turned public becomes a follow. `DELETE /users/{user_id}/follow` also withdraws a waiting request; it takes the follower's lock 7008 as an approval does, so once it answers no follow and no request of the pair exists unless a follow call that had not finished when it started made one. Approving consumes the request, so one withdrawn or denied meanwhile is never approved, writes the follow, both counters and a `follow_approved` notification to the requester, and publishes `Followed` and an `Engaged` follow; it answers 404 unless a request of a user shown to the approver waits. Denying deletes the request only. `GET /me/follow-requests` lists the requesters shown to the caller in ascending id order.
- A block deletes the follows and the follow requests between the two users both ways and the blocked user's notifications to the blocker, and adjusts the counters. It answers 404 for a missing, suspended or pending deletion target and for a target that blocks the caller, so a blocked user cannot tell a blocker from a missing user, and both answers come from the same unlocked statement, before any lock; blocking again answers 204 and writes nothing. Unblocking restores no follow. A mute changes nothing but the muter's feeds (the hidden set); it answers 404 for a target not shown to the caller. `GET /me/blocks` lists the active users the caller blocks, `GET /me/mutes` the muted users still shown, both in ascending id order with the cursor of the follower lists.
- `DELETE /me/followers/{user_id}` removes that user's follow of the caller, as an unfollow by them would, and leaves a request from that user waiting (design choice, whose brief names removing a follower among the changes of visibility while the table had no route; DECISIONS Revision 41).
- Followers and following are listed in ascending user id order; the cursor is the decimal id of the last user shown.
- `GET /suggestions/popular-users` ranks the most followed active public users from `user_counters` at most once a minute (one request ranks, concurrent ones wait for it), then leaves out the viewer, users the viewer follows or has asked to follow, and users in a block with the viewer.
- `GET /search/users` leaves out users in a block with the viewer in either direction; a mute changes nothing in search.
- `GET /users/by-username/{username}` and the two lists count against the `graph_read` rule (section 4.12).
- Profile counts are the stored counters, which include users the viewer cannot see in the lists (hidden, suspended or pending deletion); a counter is never written below zero.

Posts and engagement (owner `sn-social`)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| POST /posts | user | `{"kind":"photo"\|"video"\|"reel"\|"story","caption":s,"media_ids":[Id]}` | 201 PostView (state processing or published) | 404 (media missing, deleted or another user's), 422 (media count, the same medium twice, media purpose not matching kind, a failed medium, a medium already attached, a caption over 2,200 code points or holding U+0000, an unknown kind), 429 rate_limited (30 posts or stories in the last 24 hours, counted in SQL by sn-social, `extra` `{"limit":"posts_per_day"}` with Retry-After; the burst limit carries `{"limit":"rate"}`), 409 conflict (the author already holds 50 posts that are processing or failed, `extra` `{"limit":"unpublished"}`, even when every medium of the new post is ready; when the 30 posts rule also applies its 429 wins), 503 unavailable with Retry-After 1 (no publish place within 3 s, or the publish lock stayed taken for 500 ms; nothing is kept), 503 unavailable (the media changed state between their read and their lock on 3 tries) |
| GET /posts/{post_id} | user | | 200 PostView | 404 |
| DELETE /posts/{post_id} | user | | 204; the post's media are released in the same transaction; the author may delete a post in any state but deleted, a removed one included | 404, 403 (not the author, who can see the post; a post the caller cannot see answers 404) |
| GET /users/{user_id}/posts?kind=grid\|reels&cursor&limit | user | | 200 ProfilePage (section 4.2.8): Page\<PostView\>, and on the author's own first page (no cursor) `unpublished`, their waiting and failed posts newest first, at most 50, left out when empty | 404 |
| GET /users/{user_id}/stories | user | | 200 `[PostView]`, oldest first | 404 |
| PUT /me/avatar | user | `{"media_id":Id\|null}` (an `avatar` upload in state ready, or null to remove) | 200 UserBrief; the avatar it replaces is released in the same transaction | 404 (media), 409 conflict (media not ready yet), 422 (not an `avatar` upload, or failed) |
| PUT /posts/{post_id}/like | user | `{"request_id":"<32 hex>"\|null}` | 204 | 404 |
| DELETE /posts/{post_id}/like | user | | 204 | 404 |
| POST /posts/{post_id}/not-interested | user | `{"request_id":"<32 hex>"\|null}` | 204 | 404 |
| POST /posts/{post_id}/share | user | `{"request_id":"<32 hex>"\|null}` | 204; records an engagement of kind share when the client used the share button (Web Share API or copy link) | 404 |
| GET /posts/{post_id}/comments?cursor&limit | user | | 200 Page\<CommentView\>, oldest first | 404 |
| POST /posts/{post_id}/comments | user | `{"body":s,"request_id":"<32 hex>"\|null}` | 201 CommentView | 404, 422 |
| DELETE /comments/{comment_id} | user | | 204 | 404, 403 |
| GET /stream/counters?post_ids={id,id,...} | user | at most 50 ids | 200 `text/event-stream`, section 4.5.2 | 422, 403 (foreign Origin) |

Media purpose per post kind: `photo` takes 1 to 10 `post_image` media. `video` takes exactly 1 `post_video`. `reel` takes exactly 1 `reel_video`. `story` takes exactly 1 `post_image` or `story_video`. Duration and orientation are checked only by the media probe (section 4.9.4). A post whose media fails becomes `failed`, and the author sees the media's `failure` code, through `unpublished` on their own profile and `GET /posts/{post_id}`. No other viewer ever receives `unpublished`, and an author with no such post gets the same two fields as anyone else.

Notes (owner `sn-social`, section 4.3.12)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| GET /notes | user | | 200 `{"own":NoteView\|null,"items":[NoteView]}`: the caller's own note, and the notes of their mutual followers, newest first, at most 50, read in one statement | 429 |
| PUT /me/note | user | `{"text":s}` | 200 NoteView, the caller's own; the note it replaces and its likes are gone | 422 (the text rules of section 4.3.12, the rule in `extra.reason`), 403 `account_restricted` (the caller is restricted: nothing is stored and no allowance is spent), 429 rate_limited (a burst of 10, then one more every 6 minutes; message "You have changed your note often. Try again in N minutes.", `extra` `{"limit":"rate"}`, Retry-After) |
| DELETE /me/note | user | | 204, also when there is none | 429 |
| GET /me/note/likes | user | | 200 `{"count":int,"items":[UserBrief]}`, the likers of the caller's own note who are in its audience now, at most 100 | 429 |
| PUT /notes/{note_id}/like | user | `{}` | 204, also when already liked | 404 (missing, expired, replaced, deleted, the caller's own, or not readable by the caller), 429 |
| DELETE /notes/{note_id}/like | user | | 204 whatever the note | 429 |

Feeds and events (owners `sn-feed`, `sn-events`)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| GET /feed/home?mode=ranked\|chronological&cursor&limit | user | mode defaults to the user's setting | 200 FeedPage | 422 (unknown mode, or ranked for a minor or while `feed.ranked_enabled` is false) |
| GET /feed/reels?mode=ranked\|popular&cursor&limit | user | limit defaults to 10 | 200 FeedPage | 422 |
| GET /stories/tray | user | | 200 `[StoryTrayEntry]` | |
| GET /instants | user | | 200 `{"items":[{"id":Id,"author":UserBrief,"created_at":ts,"expires_at":ts}]}`, newest first, at most 100, nothing of the photo | |
| GET /instants/{instant_id} | user | | 200 `{"id":Id,"author":UserBrief}` only when the caller's own open exists and the recipient rule holds, no photo | 404 (the one answer for every other case) |
| POST /instants/{instant_id}/open | user | `{}` | 200 `{"id":Id,"caption":s,"content_type":s,"width":int,"height":int,"data":base64}`, once | 404 (the one answer for every refusal), 503 (the photo could not be read after the open was recorded) |
| PUT /instants/{instant_id}/reaction | user | `{"emoji":"heart"\|"laugh"\|"wow"\|"sad"\|"fire"\|"thumbs_up"}` | 204 | 400, 404 |
| GET /me/instants?cursor&limit | user | | 200 Page\<OwnInstant\>, newest first | 400 |
| POST /me/instants | user | `{"media_id":Id,"caption":s}` | 201 `{"id":Id,"caption":s,"state":"sent","created_at":ts,"expires_at":ts,"media":{"state":"ready","renditions":[]}}`, no address of the photo | 400, 404 (also for a photo of any other purpose), 409 (`media_processing`), 422 (failed, or a photo over 8 MiB), 429 |
| GET /me/instants/settings | user | | 200 `{"hidden":bool,"sends_left":int,"next_send_s":int\|null}` | |
| PUT /me/instants/settings | user | `{"hidden":bool}` | 200 `{"hidden":bool}` | 400 |
| GET /me/instants/{instant_id} | user | | 200 OwnInstant with `opens` and `opens_truncated` | 404 |
| GET /me/instants/{instant_id}/photo | user | | 200 `{"id":Id,"caption":s,"content_type":s,"width":int,"height":int,"data":base64}`, `Cache-Control: no-store`; the author only, inside `instants.archive_days` | 404 |
| DELETE /me/instants/{instant_id} | user | | 204 | 404 |
| POST /me/instants/{instant_id}/unsend | user | `{}` | 204 | 404 |
| POST /events/views | user | `{"items":[{"request_id":"<32 hex>","post_id":Id,"position":int,"dwell_ms":int,"watch_ms":int\|null,"video_duration_ms":int\|null,"completed":bool}]}`, at most 100 items | 204 | 422 (unknown request id) |

The web client offers ranked only to an adult while `GET /meta` says `ranked_enabled` (section 4.2.17), and otherwise shows the plain mode alone. It asks for the first page of `GET /feed/home` and of `GET /feed/reels` without `mode`, so the server serves the stored default, and names the mode the server answered (`FeedPage.mode`) on every later page and refresh, so no page of another mode joins a list and no cursor goes to a mode it does not belong to. A ranked page served where ranked is not allowed is never shown, and a ranked request answered 422 on any page starts the list again in the plain mode and says so; a later ranked page under a new request id (an expired snapshot) starts the list again from it. The switch on each feed (DECISIONS Revision 37) empties the list, asks again with the chosen mode and saves it with `PATCH /me` (`settings.feed_mode_default` or `settings.reels_mode_default`). It keeps the suggestions guard for the viewer on its side too, and hides the follow button on the viewer's own row.

Uploads and media (owner `sn-media`)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| POST /uploads | user | `{"purpose":UploadPurpose,"byte_size":int,"content_type":s}` | 201 `{"upload_id":Id,"max_bytes":int}` | 413, 415, 422, 403 quota_exceeded, 429 rate_limited (`extra` `{"limit":"rate"}` for the rate limit, `{"limit":"open_uploads"}` at `media.max_open_uploads_per_user` uploads still receiving, `{"limit":"open_media"}` at `media.max_open_media_per_user` assets uploaded or processing), 503 unavailable with `Retry-After: 60` (free space on the storage filesystem below `media.min_free_disk_percent`) |
| PUT /uploads/{upload_id} | user | raw bytes; header `Upload-Offset: <int>` | 204, header `Upload-Offset: <new int>` | 404, 409 offset_mismatch (body `{"error":{"code":"offset_mismatch","message":s,"extra":{"offset":int}}}` and header `Upload-Offset: <int>`), 413, 503 unavailable with `Retry-After: 60` (the disk filled during the write; the bytes before the failed chunk are kept). A body that sends nothing for `media.upload_idle_timeout_ms` (30 s) is ended as a broken body: the bytes received are kept and the upload is free for the next `PUT` |
| HEAD /uploads/{upload_id} | user | | 204, header `Upload-Offset` | 404 |
| DELETE /uploads/{upload_id} | user | | 204 | 404 (unknown, another user's, expired, a media upload, a ciphertext a message registered), 409 (a `PUT` or a complete of this upload is running) |
| POST /uploads/{upload_id}/complete | user | `{}` | 202 `{"media":MediaView}` for media purposes; 201 `{"blob":"<64 hex>.bin","byte_size":int}` for ciphertext purposes | 404, 409 (size mismatch, or another `PUT` or complete of this upload in flight), 422 (blocked content hash: code validation_failed, message "content not allowed"), 429 rate_limited with `extra` `{"limit":"open_media"}` (media purposes at `media.max_open_media_per_user`). A completion builds its answer inside its own transaction, from what that transaction wrote, never from a read after the commit, so a completion that committed answers 202 or 201 even if the asset is released at once. A repeated complete of a finished upload asks about the result as it is now: for a ciphertext purpose the first answer byte for byte; for a media purpose 202 with the asset's current view, whose state moves on as processing does, or 404 once the asset was released |
| GET /media/{media_id} | user | | 200 MediaView | 404 |
| GET /me/storage | user | | 200 StorageView | |

Accepted `content_type` per purpose: `post_image` and `avatar` take `image/jpeg`, `image/png` or `image/webp`. `post_video`, `reel_video` and `story_video` take `video/mp4`, `video/quicktime` or `video/webm`. `chat_attachment`, `history_archive` and `backup` take `application/octet-stream`. Size caps (design choices): images 30 MiB, video 512 MiB, attachment 100 MiB, history archive and backup 1 GiB.

Quotas (design choices): `media.quota_daily_bytes` (2 GiB) of declared upload bytes per user per UTC day, and `media.quota_total_bytes` (20 GiB) per user. Both are checked at `POST /uploads` under the user's `user_storage` row lock and answer 403 `quota_exceeded`, with `extra` `{"quota":"daily"|"total"}`. The total counts the stored bytes (`total_bytes`) plus the declared bytes of the user's open uploads (state receiving and not yet expired) plus the new declared size, so parallel creates cannot pass it together. An open upload expires when it has received no bytes for `media.upload_idle_expiry_minutes` (60, a design choice) or 24 hours after its creation, whichever comes first; each accepted `PUT` moves the idle deadline in the statement that records its size, and a completed upload keeps the lifetimes of section 4.11. An expired upload answers 404 to `PUT`, `HEAD` and complete, exactly as an unknown upload does, stops counting against the total at once, and `upload.gc` gives its declared bytes back to the daily counter of the UTC day it was created on, if the owner's counter still holds that day (never below 0). `media.max_open_uploads_per_user` (20, a design choice) caps the uploads still receiving per user.

Devices and identity (owner `sn-devices`)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| GET /me/identity/escrow | user | | 200 `{"user_id":Id,"identity_key":"<b64>","seq":int,"escrow":"<b64>","escrow_salt":"<b64>"}`; `user_id` is the session's user, so a client decides on this answer only for the user it names (DECISIONS Revision 46) | 404 |
| POST /me/identity/rotate | user | `{"new_identity":IdentityUpload,"new_seq":int,"rotation_signature":"<b64 64>","certificates":[{"device_id":Id,"issued_at_ms":int,"expires_at_ms":int,"certificate":"<b64 64>"}],"password":s\|null}` (`password` may be left out: null) | 204; needs step up (the password, or a passkey step up on this session), checked again in the transaction; the caller's device is the session's bound device (`sessions.device_id`), which must be active; `rotation_signature` must verify under the current key over `rotation_message(user, new_seq, new key)` with `new_seq` = current seq + 1; one certificate under the new key for every device that stays active, the caller's device included, each for an active device of the user, valid now for at most `chat.certificate_days`; devices without one are revoked; pending devices stay pending; `rotation_due` cleared; every session bound to a revoked device ends in the same transaction | 400 (a body naming `device_id`), 401, 403 step_up_required, 404 (the session has no device, or its device is not active), 409 conflict (seq is not current + 1, `extra` `{"identity_seq":int}`), 422 (a signature or certificate does not verify, a field of the wrong length, a new key equal to the current key, to `prev_identity_key` or to any device's key, or not a canonical Ed25519 key of full order, 0 or more than 8 certificates, a device named twice, a certificate for a device that is not active, no certificate for the caller's device), 429 (the `step_up` rule, with a password) |
| POST /me/identity/reset | user | `{"new_identity":IdentityUpload,"password":s\|null,"recovery_code":s\|null,"expected_seq":i64,"user_id":Id}` | 204; needs `Accounts::step_up_for_reset` (ADR-49), checked again in the transaction; lands only when the identity is at `expected_seq` and `user_id` is the session's user, both checked before the reset rule spends a code and again under the identity's row lock; revokes every device and ends every session bound to one, the caller's kept and unbound, sets `reset_at`, seq + 1 with no rotation signature | 401, 403 step_up_required, 409 `{identity_seq}` (the identity is not at `expected_seq`, so a late copy of a reset that landed answers 409 as a rotation does), 422 (the upload's lengths, a key that is not a canonical Ed25519 key of full order, or equals the current key, `prev_identity_key` or any device's key; checked before the reset rule spends a code), 404 (no identity, or a `user_id` that is not the session's user, with the same body, so it names no other account), 429 (the `step_up` rule) |
| POST /devices | user | `{"name":s,"signature_key":"<b64 32>"}` | 201 OwnDevice (state pending); the session is bound to the device (`sessions.device_id`), one device per session | 409 conflict (8 devices pending or active, `extra` `{"limit":"devices"}`; or this session has registered a device already, `extra` `{"device_id":Id}`), 422 (a name of 0 or over 64 characters or holding a character `display_name` refuses, a key that is not 32 bytes, not a canonical Ed25519 key of full order, the current or previous identity key, or held by any device row, one answer whoever holds it), 429 rate_limited |
| PUT /devices/{device_id}/certificate | user | `{"identity_seq":int,"issued_at_ms":int,"expires_at_ms":int,"certificate":"<b64 64>","password":s\|null}` (`password` may be left out) | 200 OwnDevice (state active); used for the first certificate and for every renewal; from the session bound to the device, or with a step up (the password, or a passkey step up on this session) for any other; the certificate must be valid now: issued no later than 5 minutes after the server's clock, not expired, for at most `chat.certificate_days`; it is served from its issue instant | 403 step_up_required, 404 (not a pending or active device of the caller: a revoked device is never certified again), 409 conflict (identity_seq is not current, `rotation_due` is set, or a renewal not issued later than the stored certificate, so a certificate cannot be replayed), 422 (signature does not verify, validity over 14 days or reversed, expired, issued in the future, a certificate that is not 64 bytes) |
| GET /me/devices | user | | 200 `[OwnDevice]` | |
| DELETE /me/devices/{device_id} | user | none, or `{"password":s\|null}` | 204; the session's own bound device with the cookie alone, any other device with a step up (the password, or a passkey step up on this session); the device, pending or active, is revoked at once, every session bound to it ends, `identities.rotation_due` is set in the same transaction, so the user's next active device rotates the identity (section 4.10.2), and the device's sockets close with 4003 after the commit; a device revoked already answers 204 and changes nothing | 400 (a body of another shape), 401, 403 step_up_required, 404, 429 rate_limited |
| GET /users/{user_id}/devices | user | | 200 Directory (active devices whose certificate is at the current seq, verifies under the current key and is valid now by sn-mls's rule: issued at or before now, expiring at or after now, a span of at most 14 days; no names); a user may read their own | 404 (unknown, not active, or a block either way: one answer) |
| POST /devices/{device_id}/key-packages | user | `{"key_packages":["<b64>"] at most 100,"last_resort":"<b64>"\|null}`, from the session bound to the device | 204; a last-resort package replaces the stored one | 404 (not the session's own active device), 409 conflict `{"limit":"key_packages","stored":n}` (above 200 one-time packages), 422 (no package, more than 100, or one body for every package refused: bytes, size, cipher suite, signature key, credential identity or lifetime), 429 (`device` rule) |
| GET /devices/{device_id}/key-packages/count | user | | 200 `{"one_time":int,"has_last_resort":bool}` | 404 (not an active device of the caller), 429 (`device` rule) |
| POST /users/{user_id}/key-packages/claim | user | `{}` | 200 `{"directory":Directory,"packages":[{"device_id":Id,"key_package":"<b64>"}]}`, one per device the directory lists that holds a package; a claim of one's own user leaves out the session's own device | 404 (unknown, inactive, blocked either way, permission Denied, no identity or no device to list: one status, one body, one statement), 429 (`key_package_claim` rule, by caller or by pair) |
| PUT /devices/{device_id}/history | user | `{"source_device_id":Id,"blob":"<64 hex>.bin"}`, from the session bound to the source device | 204 | 404, 403 (devices of different users, or a session not bound to the source) |
| GET /devices/{device_id}/history | user | | 200 `{"blob_url":s,"byte_size":int,"source_device_id":Id}` | 404 |
| PUT /devices/{device_id}/link-hello | user | `{"source_device_id":Id,"nonce_a":"<b64 16>","c":"<b64 16>"}`, from the session bound to the source device; the target must be a pending device of the caller | 204; replaces an earlier hello, and once a reveal is stored only the source of the stored hello may replace it (the reveal goes with the old row) | 403 (source not the caller's active device or not the session's), 404 (target not a pending device of the caller), 409 (a reveal is stored and the source is another device), 422, 429 `extra.reason` `link_hellos` (5 in the life of the device, with no Retry-After, since waiting never lifts it) or `link_hellos_account` (10 an hour for the account, with a Retry-After of the seconds until the oldest counted hello leaves the hour, checked first) |
| GET /devices/{device_id}/link-hello | user | | 200 `{"source_device_id":Id,"source_signature_key":"<b64 32>","nonce_a":"<b64 16>","c":"<b64 16>"}`, to the session bound to the target | 404 (none, expired, or any other session) |
| DELETE /devices/{device_id}/link-hello | user | | 204, removes the hello and its reveal. From the session bound to the target (a new code): nothing to remove is 204 and nothing is given back. From the session bound to the source of the stored hello ("Choose another code"): the row goes, and the hello is given back, in the device's count and in the account's hour, only while the row is live and holds no reveal and at most 3 times for the device (migration 0018, `devices.link_refunds`); otherwise nothing is given back | 404 (not the caller's device, any other session, or the source with no row of its own) |
| PUT /devices/{device_id}/link-reveal | user | `{"nonce_b":"<b64 16>","nonce_a":"<b64 16>"}`, from the session bound to the target, once after a hello; `nonce_a` names the hello the reveal answers | 204; the same value again is 204 | 404 (no hello, or another session), 409 (another value already stored, or the stored hello is not the one named), 422 |
| GET /devices/{device_id}/link-reveal | user | | 200 `{"nonce_a":"<b64 16>","nonce_b":"<b64 16>"|null}`, to the session bound to the source of the hello: the hello the row holds, and null until B revealed | 404 (no hello of this session: B made a new code, the row expired, another device replaced it, or any other session) |
| PUT /me/backup | user | `{"device_id":Id,"blob":"<64 hex>.bin","kdf_salt":"<b64 16>","format_version":1,"expected_version":int}`, from the session bound to `device_id`, which must be certified, active and unexpired (Revisions 77 and 77 amended) | 200 `{"version":int}`, the stored version plus one (1 for the first), previous backup blob released; the same blob and salt again is 200 with the stored version | 403 (the session is not bound to `device_id`), 404, 409 conflict (another device is the backup device; or `extra` `{"reason":"old_identity","identity_seq":n}` for a salt made under an earlier identity; or `extra` `{"reason":"version","version":n}` when `expected_version` is not the stored version, 0 when there is none), 422 (a refusal after the blob name parsed, this one included, hands back the upload it names when the calling session made it) |
| GET /me/backup | user | | 200 `{"device_id":Id,"blob_url":s,"byte_size":int,"kdf_salt":"<b64>","format_version":int,"version":int,"updated_at":ts}` | 404 |
| DELETE /me/backup | user | none, or `{"password":s\|null}`; from the session bound to a certified, active device, with a step up (the password, or a passkey step up on this session) | 204, blob released; nothing to delete is 204 | 403 step_up_required, 403 forbidden (no bound certified active device), 429 rate_limited |

Conversations and messages (owner `sn-chat`)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| POST /conversations | user | `{"device_id":Id,"member_user_ids":[Id] 1 to 63,"group_id":"<b64>","is_direct":bool}` | 201 Conversation; pending adds are created for every active device of every member and for the creator's other devices, claimed by `device_id` for 10 minutes | 404, 409 conflict (direct conversation exists; a caller who is requested or accepted gets extra `{"conversation":Conversation}`, one who left, declined or was removed gets only `{"conversation_id":Id,"my_state":string}` and reopens it), 403 (minor rule), 422 |
| POST /conversations/{conversation_id}/reopen | user | `{"device_id":Id,"group_id":"<b64>"}` | 200 Conversation; a direct conversation, by a member whose conversation is no longer accepted on both sides, or a group, by its admin only (the recovery of a wedged group); same id, new MLS group at epoch 0 (section 4.10.6) | 404 (also when the other side declined, and for a group when the caller is not its admin), 409 conflict (a direct conversation still accepted by both), 422 (the group id is the conversation's current one), 429 |
| GET /conversations?cursor&limit | user | | 200 Page\<Conversation\> | |
| GET /conversations/{conversation_id} | user | | 200 Conversation | 404 |
| POST /conversations/{conversation_id}/members | user | `{"device_id":Id,"user_ids":[Id]}` | 204; members added as requested or accepted by section 4.10.8, and pending adds created for their active devices, claimed by `device_id` for 10 minutes; the caller then commits the Adds | 404 (also when a user to add declined this conversation), 403 (minor rule; a removed member added back by a user who is not the admin), 409 conflict (above 64 members), 422, 429 |
| POST /conversations/{conversation_id}/members/{user_id}/remove | user | `{}` | 204; the member's devices become pending removals | 404, 403 (caller is not the admin) |
| POST /conversations/{conversation_id}/accept | user | `{}` | 204 | 404 |
| POST /conversations/{conversation_id}/decline | user | `{}` | 204; the decliner's devices become pending removals; the sender is not told; a member who accepted leaves instead | 404, 409 conflict (already accepted) |
| POST /conversations/{conversation_id}/leave | user | `{}` | 204 | 404 |
| POST /conversations/{conversation_id}/messages | user | `{"device_id":Id,"client_msg_id":"<32 hex>","mls_message":"<b64>","declared":{"adds":[Id],"removes":[Id]}\|null,"welcome":"<b64>"\|null}` | 201 `{"seq":int,"epoch":int}`; 200 with the same body when the client_msg_id was already accepted | 404, 403, 409 epoch_conflict, 409 removal_pending, 413, 422 |
| GET /conversations/{conversation_id}/messages?device_id&after_seq&limit | user | limit at most 200 | 200 `{"items":[Envelope],"last_seq":int,"gap":{"from":int,"to":int}\|null}` | 404 |
| POST /conversations/{conversation_id}/ack | user | `{"device_id":Id,"seq":int}` | 204 | 404, 422 (seq beyond last) |
| GET /devices/{device_id}/welcomes | user | | 200 `[WelcomeRow]`, oldest first, at most 50, only of conversations the user is still in and of the conversation's current group | 404 |
| DELETE /devices/{device_id}/welcomes/{welcome_id} | user | | 204 | 404 |
| GET /devices/{device_id}/pending-adds | user | | 200 `[PendingAdd]` (adds this device may perform) | 404 |
| POST /conversations/{conversation_id}/pending-adds/{device_id}/claim | user | `{"claimer_device_id":Id}` | 200 `{"directory":Directory,"key_package":"<b64>","readd":bool}`; the claim holds for 60 s | 404 (also a blocked direct conversation), 409 conflict (claimed by another device, or the add already took 2 key packages) |
| POST /conversations/{conversation_id}/rejoin | user | `{"device_id":Id}` | 202 | 404 |
| POST /attachments | user | `{"blob":"<64 hex>.bin"}` | 204 (registers an uploaded ciphertext for chat retention) | 404 |
| GET /ws (owner `sn-hub`) | user | WebSocket upgrade, subprotocol `sn.v1`, matching Origin | 101, section 4.5.1 | 403 (Origin) |

Safety (owner `sn-safety`)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| POST /notices | none | `{"target_url":s,"category":Category,"explanation":s,"reporter_name":s\|null,"reporter_email":s\|null,"good_faith":true}` | 201 `{"id":Id,"status_url":s}` + `Cache-Control: no-store`; status_url is `<public_origin>/notices/<id>#<status token b64url>` | 422, 429 (`notice` or `notice_ceiling`) |
| GET /notices/{notice_id}?token={b64url} | none | | 200 NoticeStatus + `Cache-Control: no-store` | 404 (unknown id, a wrong, missing or malformed token, or a report that is not a notice) |
| POST /reports | user | `{"target_type":"post"\|"comment"\|"note"\|"user"\|"instant"\|"message","target_id":Id\|null,"category":Category,"explanation":s,"conversation_id":Id\|null,"message_seq":int\|null,"message_plaintext":s\|null}` | 201 `{"id":Id}`; a `report_decision` notification follows the decision | 404, 422 |
| GET /me/statements?cursor&limit | user | | 200 Page\<StatementView\> | |
| GET /me/statements/{statement_id} | user | | 200 StatementView | 404 |
| GET /mod/queue?cursor&limit | mod | | 200 Page\<QueueItem\>, urgent first, then oldest first; each report shown is audited as `mod.report_viewed` | 400, 403 |
| POST /mod/reports/{report_id}/target | mod | `{"target_type":"post"\|"comment"\|"user","target_id":Id}` | 204 | 403, 404, 422 |
| GET /mod/posts/{post_id} | mod | | 200 PostView in any state but deleted; audited as `mod.report_viewed` | 403, 404 |
| GET /mod/instants/{instant_id} | mod | | 200 the instant in any state a hold keeps it in, with its author, caption, time, `held`, the times the reporters opened it and `photo` (`{"content_type":s,"data":base64}`, null if the file is gone), `Cache-Control: no-store`; audited as `mod.report_viewed` | 403, 404 |
| POST /mod/actions | mod | `{"target_type":"post"\|"comment"\|"note"\|"user"\|"instant"\|"message"\|"unknown","target_id":Id,"action":"remove"\|"restrict"\|"suspend_user"\|"dismiss"\|"close_gone","ground":"illegal_content"\|"terms","reference":s,"facts":s,"report_ids":[Id],"block_reupload":bool,"preserve":bool}` | 201 `{"action_id":Id,"statement_id":Id\|null}`; nobody decides about themselves, and a report about a moderator or an admin is decided by an admin (DECISIONS Revision 48) | 403, 404, 409 (`extra.reason` `target_gone`: follow with `close_gone`), 422 (`extra.reason` `already_decided` when a named report about this target was decided first) |
| GET /mod/audit?cursor&limit | mod | | 200 Page\<{"id":Id,"at":ts,"actor_id":Id\|null,"action":s,"object_type":s,"object_id":Id,"detail":object}\>, newest first | 400, 403 |

`Category` values (design choice): `illegal_csam`, `illegal_terrorism`, `illegal_hate`, `illegal_threat`, `illegal_privacy`, `illegal_ip`, `illegal_other`, `terms_nudity`, `terms_harassment`, `terms_spam`, `terms_self_harm`, `terms_impersonation`, `terms_other`, stored in `reports.category` as 1 to 13 in this order. A report or notice with category `illegal_csam` or `illegal_threat` goes to the top of the queue and fires `sn_urgent_reports_total` (section 4.14), so the DSA Article 18 decision can be made promptly.

Notice targets: the server maps `target_url` paths `/p/{post_id}`, `/p/{post_id}/c/{comment_id}` and `/u/{username}` on `http.public_origin` (the same scheme, host and port; one trailing slash allowed, query and fragment ignored) to a target type and id, when that post, that comment of that post, or that user exists and is not deleted. Any other URL is stored with target type `unknown` until a moderator maps it with `POST /mod/reports/{id}/target`. The answer is the same whether or not the URL was mapped, so a notice tells its sender nothing about what exists (DECISIONS Revision 40).

Message reports: the reporter sends `conversation_id`, `message_seq` and the plaintext their device decrypted. The server checks that the reporter is a member, that the seq exists, and that a device of the reporter could read it (`added_at_seq <= seq`, THREAT-MODEL section 6); otherwise it answers 404 and writes nothing. It then copies the sender device, epoch and ciphertext into the report if the envelope is still retained, and the sending device's user as `target_owner_id`, so the statement of reasons can reach them; a readable seq whose envelope is gone is stored without a copy and without an owner (DECISIONS Revision 40). Neither the server nor a moderator can verify that the plaintext matches the ciphertext, because there is no message franking (THREAT-MODEL R-6). The queue shows `plaintext_verified: false` on every message report.

Restriction (CONTEXT: restriction). `restrict` on a post keeps it visible on the author's profile and to existing followers who open it, and removes it from ranked, popular and reels surfaces and from story trays. `restrict` on a user does the same for all their posts and stops them from starting message requests. `remove` hides the target from everyone except moderators. `suspend_user` ends sessions and blocks sign in. `dismiss` closes the reports with no restriction. `close_gone` closes the reports of a post, comment, user or message that no longer exists, with nothing to preserve or block; the server answers 409 `target_gone` to any other action on such a target. For a message or an unknown target, `target_id` is the report id. `preserve` is a flag on a decision, not an action of its own (DECISIONS Revision 51).

Moderation actions (DECISIONS Revision 48). Every `/mod` route answers 401 without a session and 403 with one body to a user whose role is not moderator or admin, before it parses its path, query or body. For `message` and `unknown` targets `target_id` is the report's id. Allowed: `dismiss` on any target; any action on a post (`suspend_user` suspends the author); `remove` or `suspend_user` on a comment, a note or an instant; `restrict` or `suspend_user` on a user or a message (both act on the owner); `block_reupload` only with `remove` on a post; anything else 422. A moderator acting on their own account or content, or on another moderator or admin, gets 403. `report_ids` holds at most 100 open reports about the target, else 422. Every action but `dismiss` writes its statement of reasons in the same SQL statement as the action, and notifies the owner; decided reports get their state, `decided_at` and `decision_summary` (the decision and ground only), and each reporter a `report_decision` notification after the commit. `preserve` holds the target's blobs for `safety.evidence_hold_days`.

Privacy (owner `sn-privacy`)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| POST /me/export | user | `{}` | 202 `{"export_id":Id,"state":"queued"}` | 409 (one export per 24 h, and at most two builds in any 24 h across deletions and restores; `error.extra.available_at` is when the next is possible), 429 (one an hour, with `Retry-After`) |
| GET /me/export/{export_id} | user | | 200 `{"state":"queued"\|"ready"\|"failed"\|"expired","download_url":s\|null,"expires_at":ts\|null}` | 404 |
| DELETE /me | user | `{"confirm_username":s,"password":s\|null}` | 202 `{"purge_at":ts}` + cleared cookie | 401, 403 step_up_required, 422, 429 (3 an hour per account) |
| POST /me/restore | user | `{}` | 200 Me (`pending_deletion_at` null; gives one export back: exports released by the deletion no longer count for the day rule and the hourly export rule restarts, but the cap of two builds in 24 hours counts the `export.requested` audit rows, which a restore never removes) | 404 (not pending deletion), 429 (3 an hour per account) |

Platform (owner `sn-api`)

| Method and path | Auth | Request | Response | Statuses |
|---|---|---|---|---|
| GET /healthz | none | | 200 `ok` (process alive) | |
| GET /readyz | none | | 200 `ok` when PostgreSQL answers `SELECT 1` within 500 ms | 503 |
| GET /meta | none | | 200 `{"product_name":s,"source_url":s,"licence":"AGPL-3.0","terms_version":int,"min_age":int,"signup_mode":"open"\|"invite"\|"closed","chat_enabled":bool,"video_enabled":bool,"ranked_enabled":bool,"rank_stage2":bool,"rank_configured":bool,"rank_records_days":int,"instants_archive_days":int,"public_media_prefix":s,"note_hours":24,"deletion_grace_days":int,"limits":{"max_video_duration_ms":int,"signup_resume_minutes":int,"identity_reset_session_hours":int},"retention":{"export_link_days":int,"audit_log_days":int,"report_days":int,"notification_days":int,"evidence_days":int,"chat_message_days":int,"session_days":int,"session_idle_days":int},"operator":{"published":bool,"name":s\|null,"postal_address":s\|null,"privacy_contact":s\|null,"supervisory_authority_name":s\|null,"supervisory_authority_url":s\|null,"country":s\|null,"eu_representative":s\|null,"dpo_contact":s\|null,"transfers":s\|null,"contact_languages":s\|null,"processors":s\|null}}` | `deletion_grace_days` is `safety.deletion_grace_days`, so the delete screen can name the date; `limits` holds the three figures the screens say (`media.max_video_duration_ms`, `auth.signup_resume_minutes`, `auth.identity_reset_session_hours`); `rank_configured` is true when `rank.enabled` is true and the ranked feed is served, and `rank_records_days` (`rank.records_days`) is present only then; `rank_stage2` is true only while a model really orders the feeds (configured, loaded and its files younger than `rank.records_days`), read at request time, so it turns false when the files pass that age; `operator` is the `[operator]` section of the configuration (section 4.13), every detail null when not given, `published` true when name, privacy contact, supervisory authority name and country are all given |
| GET /metrics (port 9091, localhost only) | none | | 200 Prometheus text | |
| GET /m/{rel_path} (development only, `http.dev_serve_media`) | none | | the blob file, with the media host headers of section 4.6, streamed in pieces of 64 KiB with its `Content-Length`; a `HEAD` reads none of it | 404 |

#### 4.4.4 Session middleware and rotation

`sn_accounts::session_layer` runs around every `/api/v1` route, inside `origin_layer`:

1. Read the `sid` cookie. With no cookie, insert `SessionContext { user: None }` and run the handler.
2. Look up `token_hash = sha256(token)`, or `prev_token_hash = sha256(token) AND prev_valid_until > now()`, with `ended_at IS NULL AND expires_at > now()`, and with `last_seen_at > now() - session_idle_days` for the idle rule.
3. If the token matched `token_hash` and `rotated_at < now() - session_rotate_hours`, rotate. Draw a new token and run `UPDATE sessions SET prev_token_hash = token_hash, prev_valid_until = now() + interval '60 seconds', token_hash = $new, rotated_at = now() WHERE id = $id AND token_hash = $old`. One row means this request rotated, and its new token goes into a rotation slot for the response. Zero rows means a concurrent request rotated first. This request then re-reads, finds its token in `prev_token_hash` within the grace period, and proceeds without a new cookie. So of two requests at rotation time exactly one rotates, the other keeps working for 60 s, and the browser ends with the newest cookie.
4. Update `last_seen_at` at most once a minute.
5. For a user in state pending deletion, any method and path not in `PENDING_DELETION_ALLOWED` answers 403 `forbidden` without running the handler.
6. Insert `SessionContext { user: Some(CurrentUser) }`, run the handler, then append `Set-Cookie` with the rotated token if one is in the slot and the response does not already set `sid` (login and logout set it themselves), and set `Cache-Control: no-store` on that response.

#### 4.4.5 Instants

Owner `sn-social` (module `instants`). Every Instants answer carries `Cache-Control: no-store`. The routes are in the table of 4.4.3: `GET /instants`, `GET /instants/{instant_id}`, `POST /instants/{instant_id}/open`, `PUT /instants/{instant_id}/reaction`, `GET` and `POST /me/instants`, `GET` and `PUT /me/instants/settings`, `GET` and `DELETE /me/instants/{instant_id}`, `GET /me/instants/{instant_id}/photo`, `POST /me/instants/{instant_id}/unsend`, and for moderators `GET /mod/instants/{instant_id}`. The rate rules are those of existing actions: the graph read rule for the lists and the detail, the like rule for open and react, the post delete rule for unsend and delete, and the block rule for the Hide setting. Create has no rate rule of its own: the exact count of 30 sends in 24 hours is its limit.

Visibility, applied in the SQL that loads the row, with viewer `V` and author `A`: both active and not restricted; `V` follows `A` and `A` follows `V`; no block either way; `V` has not muted `A`; `V` has not set Hide Instants; the instant is in state 1 and younger than 24 hours. Every refusal for a recipient is `404 no such instant`, the answer for an id that does not exist, so probing an id learns nothing. The author is not a recipient of their own instant. The tray query is driven from the viewer's follows and joins each author's live instants; the block tests are two plain `NOT EXISTS` and none sits under an `OR`.

The photo has no address. Its media purpose is `instant_image` (JPEG only, the cap of an image upload). The pipeline stores its files with the extension `priv` (`Ext::Private`, stored as 7); `GET /media/{id}` answers state `ready` with no rendition, no poster and no placeholder; the pipeline keeps no thumbhash for it and clears the thumbhash and the content hashes when the asset is released. The media host answers a `priv` blob with the 404 of a missing blob, in the development route of `snd` and, since production Caddy serves the blob folder itself, by a `*.priv` rule in the Caddyfile. Only the reads of these routes reach the bytes: `Media::read_image` (instant assets only) for open and the author's photo, and `Media::read_private` for moderators.

Create: `POST /me/instants {"media_id":Id,"caption":s}` with an `instant_image` upload that is ready. A photo of any other purpose, someone else's, or one that does not exist is the same `404` as a missing upload; one that failed is `422`, one still processing `409 media_processing`. A caption is at most 100 user perceived characters (a server bound of 400 code points, since no segmentation library is added) with no control, line separator or direction override character. At most 30 sends in 24 hours (429, message "You can send at most 30 Instants in 24 hours.", `Retry-After` the seconds until the oldest send leaves the window); the count is exact, so create takes no rate rule. A photo whose largest rendition is over 8 MiB is refused with `422`, so a read can never be truncated. Any refusal after the photo was attached (the day limit, the size) releases the photo in the same transaction. The answer is `201` with the same fields as the archive, and no address of a photo. `GET /me/instants/settings` also tells how many sends are left and, when none is, the seconds until one is, so the send page asks before uploading. The server cannot know that the photo came from the camera; the app sends only a photo its camera takes now, and that is a rule of the client.

Open protocol. `POST /instants/{id}/open` runs one statement: a CTE that locks the instant `FOR SHARE` and applies the visibility rule, and a CTE that inserts `(instant_id, viewer_id)` into `instant_opens` with `ON CONFLICT DO NOTHING RETURNING`, joined so the statement returns a row only when the insert happened. No row, for any reason, is the `404` above. Only after the statement has committed does the server read the largest rendition from the blob store (`Media::read_image`) and answer `200 {id, caption, content_type, width, height, data}` with the JPEG in base 64. No address is ever issued, so there is nothing to replay and the media host is never involved. If the photo cannot be read after the record, the answer is `503` "The photo could not be loaded. This Instant counts as opened." An answer that is lost after the server recorded the open leaves the instant opened for the viewer: the web app treats only a `404` or a `503` as settled, any other failure (a `429`, a dropped connection) returns it to ready with a sentence saying it may already count as opened. The unsend statement takes the row lock `FOR SHARE` conflicts with, so an open and an unsend are ordered: an open that committed first stays recorded, one that comes after gets the `404`. An open and a block are not serialised, since the database runs READ COMMITTED: a block committed while an open is in flight may come after the open, and the open then stands. Two sessions of one viewer racing for one instant insert one row between them; the other statement returns nothing. The web app never opens as a side effect of arriving, keeps the photo only in one object URL that it revokes when the view closes or the page is hidden (a page restored from the back and forward cache says Opened, never the photo), and hides it while the page is not in view, which is a courtesy and not a security control: the service worker never handles `/api/` and Cache Storage never holds an Instant.

`GET /instants/{id}` answers `{"id","author"}` only to a viewer whose own open exists and who still passes the recipient rule, for the page that reloads after an open, with React and Reply. Every other case, including an instant not opened yet, is the standard `404`.

Reactions: `PUT /instants/{id}/reaction {"emoji":"heart"|"laugh"|"wow"|"sad"|"fire"|"thumbs_up"}` stored as 1 to 6, replacing the viewer's earlier one, refused with the missing answer unless the viewer's open exists and the instant is still sent or expired. Reactions are stored in the database in plain form and are not end to end encrypted; the author reads them, in the detail, with who opened and when; the sentence the app shows before an open says so. No notification is created: the notification kinds are specific to posts and comments, and no generic kind exists. A reply to an instant is an ordinary encrypted chat message, opened by Reply directly in the conversation with the quote line in the composer.

Archive: `GET /me/instants` pages the author's instants, newest first, with state (`sent`, `expired`, `unsent`), `opened_count`, `reaction_count` and the photo's state with no address. The counts and the opens list use exactly one rule: openers who are active and who neither block nor are blocked by the author, so the author cannot tell a hidden opener by counting. The detail adds up to 200 opens with who, when and the reaction. An instant that is unsent or expired stays in the archive. `GET /me/instants/{id}/photo` is the one way to see the photo again: the author's, inside `instants.archive_days`, in base 64 with `no-store`; every other case is `404`. `DELETE /me/instants/{id}` removes the instant from the archive at once; its row, opens, reactions and the author's ownership of the photo go with it at once, the release being made by the same transaction, held or not. The bytes go with the hourly blob collection, which takes a file an hour after nothing refers to it, so within two hours, unless an evidence hold names the instant, which keeps the bytes for moderators for up to `safety.evidence_hold_days` after the report that placed it (below). "Within two hours" holds while the server runs: each hourly run (`blob.gc`, `instants.expire`, `instants.archive`) keeps taking batches until no candidate is left or ten minutes are spent, and logs when it stops for time, so a larger backlog finishes in the next run. The confirmation and the retention sentence say exactly that, the same for every instant, with the hold's days read from `GET /meta` (`retention.evidence_days`), so they tell nothing about this one. `instant_sends` is kept for the daily rule. Unsending an instant a moderator removed, or one deleted, is the standard `404`.

Jobs, both periodic (hourly) and idempotent: `instants.expire` sets state 4 on sent instants older than 24 hours, deletes `instant_sends` rows older than 24 hours, and ends tombstones (states 3 and 5) no hold names any more (their photos were released when they became tombstones); no instant row is deleted while the archive holds it, and every read also checks the age, so a late job changes nothing. `instants.archive` ends instants older than `instants.archive_days` (up to 100 batches of 100 a run) with their opens, reactions and photos, which are released through the usual media release, and the orphan blob collection of the media jobs does the rest. A hold names an instant when `evidence_holds` has an unexpired row whose `instant_id` is that instant: the hold is placed for an instant, so another instant with the same bytes (the same photo sent twice) is not held by it and leaves at once when it is deleted. A blob is kept while any hold or any live reference covers it.

Safety: a report of target type `instant` is accepted only from a viewer who opened it and may still see its author, and in the report's transaction takes the evidence hold on the photo (`safety.evidence_hold_days`), naming the instant. The statement that reads the instant for the report locks it `FOR SHARE`, so an author's delete under way is waited for and its result seen, and one that comes after waits for the report and finds the hold; when the row is gone at the hold the report is refused with the answer of a missing instant, inside the same transaction, with nothing stored. Each hold ends at its own report's time plus `safety.evidence_hold_days` and never later: a moderator's decision or preserve about an instant writes no hold and adds no time, so repeated or late decisions cannot extend a tombstone. A later report places its own hold only on an instant that is sent, unsent or expired (not removed, and not deleted by its author) and that its reporter opened and may still see the author of, with no check that the two are still mutual followers, so no hold begins after the author deleted it. Every decision about an instant (any action, preserve or not) names open reports of that very instant in `report_ids`; with none, with a report of another instant or with a closed one, `POST /mod/actions` answers as for a missing instant and nothing is written, so a moderator cannot place a hold or open a photo nobody reported. While a hold names the photo, author delete, the archive job, account erasure and a moderator's remove keep the row as a tombstone (state 5, "deleted by author", or 3 for a removal) with its `media_id`, author, caption, time and photo pointer. The author's asset is released in every case, held or not, so the media route, the export, the storage count, the archive and the detail answer the same for a held tombstone as for an unheld deleted instant; only the bytes stay, kept by the hold alone. To the author and to every recipient a tombstone is exactly absent, with the answers of an instant that was deleted: the archive, the detail, the photo, the tray, open, react, unsend, delete, the known route and the exports. `GET /mod/instants/{id}` reads an instant, in any state and whatever the state of the asset, through the pointer, only while a report of it is open or a hold of it has not ended; otherwise the answer is the missing answer of the moderator routes. The read is audited as `mod.report_viewed`, with no address: the answer carries the photo in base 64 and `no-store`. A moderator's remove sets state 3, releases the photo at once like a delete, and writes a statement of reasons with target type `instant` as for a post; it needs no account of the author, so the tombstone of an erased author can be removed too. A removal of what its author had deleted already (state 5, a delete or an archive) restricts nobody: it records the decision for the reporters and the audit log, marks the tombstone removed and stores and notifies no statement of reasons for the author, the same as for an erased author. When the hold ends the next `instants.expire` run drops the row, and the blob is collected within the two hours after. A report that is made after the hold ended finds no row.

Privacy: the export carries `instants.sent` (id, caption, state, time, `opened_by` with user, time and reaction, and the photo in `media/`) and `instants.opened` (instant, author and time, no photo), and lists no tombstone. Erasure deletes the account's instants and photos, its opens and reactions, and its send rows, except that an instant an evidence hold names stays as a tombstone, with the author's id and no account, for moderators until the hold ends. This is the held evidence exception to erasure and to "deleted", stated in THREAT-MODEL T83; pending deletion fails the visibility rule at once.

### 4.5 WebSocket and SSE protocol

#### 4.5.1 WebSocket `/api/v1/ws`

Text frames carry one JSON object each, and field `t` names the frame. Client to server frames are at most 16 KiB, read from the frame header before the payload is buffered and counted over a whole fragmented message; a larger or malformed client frame closes the socket with 1009 or 1003. A server to client frame is at most 1 MiB of JSON; a larger one is refused by `send_to_*` and counted, and an envelope whose JSON exceeds `chat.ws_push_max_bytes` (256 KiB) is sent as a `fetch` frame and read over REST. A user holds at most 10 sockets past `on_connect`, a session at most 4 of them; eviction is decided when a socket becomes active, after its `on_connect`: a session at its 4 closes its own oldest; with the user at 10, a session takes a place from another session only while that one holds at least two more than its own; otherwise it closes its own oldest; a session holding none takes from the largest, the largest being the session holding the most, a tie going to the one whose newest socket is the most recent; the socket closed gets 4004 (design choices). A stolen session can cause churn but not lockout: the 3-M gate measured an owner holding all ten losing 2 to a thief reconnecting a stolen session and keeping at least 8, an owner on 6 or fewer losing none, and clients that reconnect on 4004 against the table churning at about 118 evictions a minute, the owner never below 8; ending the stolen session (sign out everywhere) is the remedy. Sockets waiting for `hello` evict nothing and are bounded apart: 4 per session, 10 per user across all sessions and 100 per client address, an IPv6 address counting as its /64; one address holds at most a tenth of the hub's 20,000 sockets; past any of these the upgrade answers 429, past the hub's maximum 503 (design choices). The server sends `ping` every 30 s, and a client silent for 90 s is closed with code 4000, also while a write to it is stalled; a write that waits 30 s with no byte taken ends the connection sooner, by the server's write stall timeout (section 4.2.17). Each socket's queue holds 256 frames and 2 MiB of frames not yet written; when either is full the socket is closed with code 4001 and the client resyncs over REST (design choices). A `hello` with a device that is not the caller's own certified, active device is closed with 4003. The first frame must be `hello`, within the 90 s idle limit, else 1003 or 4000; a later `hello` is ignored. Session ends reach sockets two ways. Where the server ends a session itself (logout, a revoked session, a password change or reset, a resume, a suspension), it closes the session's sockets at once with 4002; a deletion request closes the user's sockets with 4005; a revoked device's sockets close at once with 4003. Every other end, an expiry or the idle limit of the session among them, is caught by one check of every open session per 30 s tick, so it closes at the next answered check, within 30 s plus the check's time, with 4002, or 4005 when the check gives the account as pending deletion. A failed check closes nobody, but not for ever: while the clock's last check, which covers every active session, failed, a socket whose session no answered check has confirmed for `hub.unconfirmed_close_minutes` (default 10, from 1 minute to 24 hours) is closed with 1013 at a moment of its own, its last confirmation plus the limit plus a jitter of its own within 60 s, so about a sixtieth of them close a second; the reconnect goes through the session layer, and the clock's next answer stops the closes. A hello's check confirms the sessions it asked about and changes nothing else, so a database that answers only small queries still spreads the closes: 2,000 sockets with the clock's check failing and a lone hello answered every 500 ms close over 78 seconds, at most 35 in one, whether the check fails at once or runs to its 5 s limit (tests `a_partial_outage_keeps_the_spread` and `a_partial_outage_that_times_out_keeps_the_spread`); 5,000 sockets in a full outage at the 1 minute limit close over 60 seconds, at most 85 in one, either way (`a_full_outage_that_times_out_keeps_the_spread`). The clock's check runs beside the round that closes, one in flight at most, so a check waiting out its limit never holds the closes back. The 3-M gate measured it with 5,000 sockets and the check failing 12 minutes: the closes ran from 600 to 663 s, 91 in the busiest second; while the check stays broken, each socket reconnects and closes again once a cycle of the limit plus its jitter. So in the worst case an ended session's socket lives the configured limit (default 10 minutes) plus 60 s of spread plus one 30 s tick. The hellos of each 100 ms share one check before `ready`, a hello still alone after 10 ms, with no hello check in flight, being checked then, and one hello check runs at a time, the hellos that come meanwhile making the next: the review measured 1 check for a dense storm of 3,000 reconnects against a healthy database and 2 to 3 during an outage, and a steady load of 27 to 56 hello checks a second keeps at most one in flight, two with the tick's. Under a check stalled 6 s a hello waits up to about 10 s behind the check in flight and is then let in, fail open. A session that ended before `hello` gets no `ready` and no push, only 4002, or 4005 when its account is pending deletion; when that check fails the socket is let in and the next answered check covers it. After the server's close frame the connection ends as soon as the client's close answer is read, within at most 1 s and 1 MiB of what the client still sends, so it ends without a reset that would destroy the close frame; a client's close is echoed and the connection ends with the echo. After a frame the hub cannot read (1003 from a protocol error, 1009) the input is read off raw within the same bounds; a client with more than 1 MiB outstanding sees a reset. At shutdown every socket is told to close with 1001; one whose client reads nothing is dropped after 5 s without its close frame, and no socket task outlives `close_all` by more than its bounded handler calls.

The close codes the hub sends, and what a client does on each (web tracks follow this table). Every backoff in it is the same: a base of 1 s, a factor of 2, a cap of 60 s, full jitter (a uniform wait between 0 and the step), reset once a socket has stayed open 30 s.

| Code | Meaning | Client |
|---|---|---|
| 1001 | the server is shutting down | reconnect with exponential backoff and jitter |
| 1002 | tungstenite's answer to a client close frame with an invalid code (1005, 1006, 1015, under 1000, or a reserved code) | no reconnect loop: a client bug |
| 1003 | a frame the hub cannot read: binary, not UTF-8, not a known frame, a first frame other than `hello`, or a protocol error: an unmasked frame, RSV1 set, opcode 3, a ping of 126 bytes, a fragmented ping, a lone continuation frame | no reconnect loop: a client bug |
| 1006 | seen only by the client, never sent: browsers report every refused upgrade (400, 401, 403, 405, 426, 429, 503), a reset past the drain and a dropped connection as 1006 with `wasClean` false | reconnect with exponential backoff and jitter; after 2 consecutive 1006 before any open, read `GET /me` once per backoff step: 401 goes to sign in; 200 with `pending_deletion_at` set goes to the restore page; anything else keeps backing off |
| 1008 | more than 16 frames waited for the server's handler | no reconnect loop: a client bug |
| 1009 | a client frame or message over 16 KiB | no reconnect loop: a client bug |
| 1011 | the server's handler failed | reconnect with exponential backoff and jitter |
| 1013 | `on_connect` did not answer within 10 s, a limit that starts after the hello's session check, itself up to about 10 s behind a stalled one, so a client may wait about 20 s; or no answered session check has confirmed the session for `hub.unconfirmed_close_minutes` while the clock's check fails | reconnect with exponential backoff and jitter |
| 4000 | nothing from the client for 90 s | reconnect, then resync over REST |
| 4001 | the socket's queue filled while the client did not read | reconnect, then resync over REST |
| 4002 | the session ended | no reconnect: go to sign in |
| 4003 | the device is not the caller's own certified, active device, or it was revoked | no reconnect; never any destructive step on the device's keys on this code alone |
| 4004 | a newer socket of the same user took this one's place | no automatic reconnect: reconnect when the tab becomes visible or the reader acts |
| 4005 | the account is pending deletion | no reconnect: go to the restore page |
| the client's own code | the echo of a client's close with a valid code | none: the client closed |

Client to server:

```
{"t":"hello","device_id":Id|null}                 first frame; null for a session with no chat device
{"t":"pong"}
{"t":"ack","conversation_id":Id,"device_id":Id,"seq":int}   device_id must equal the connection's device
{"t":"typing","conversation_id":Id,"device_id":Id}          relayed to online member devices; never stored
```

Server to client:

```
{"t":"ready","server_time":ts}
{"t":"ping"}
{"t":"msg","envelope":Envelope}
{"t":"fetch","conversation_id":Id,"seq":int}
{"t":"welcome","welcome":WelcomeView}
{"t":"pending_add","conversation_id":Id,"device_id":Id,"user_id":Id,"readd":bool}
{"t":"pending_removal","conversation_id":Id,"device_ids":[Id]}
{"t":"member_left","conversation_id":Id,"user_id":Id}
{"t":"conversation","conversation":Conversation}  created, accepted, declined or membership changed
{"t":"presence","user_id":Id,"online":bool}       only between users sharing an accepted conversation, only if show_activity
{"t":"typing","conversation_id":Id,"user_id":Id}
{"t":"resync"}                                     the server dropped frames; fetch over REST
```

Notifications are not pushed over the socket. The client fetches `GET /notifications` when the app gains focus and every 60 s while it is visible (design choice). The WebSocket is a latency path only, and correctness never depends on it: every `msg` and `welcome` can also be fetched over REST from the device's ack point.

#### 4.5.2 SSE `/api/v1/stream/counters`

The response is `text/event-stream`. `post_ids` holds at most 200 raw entries; repeats are removed and at most 50 distinct ids may remain, otherwise 422. The server checks the visibility of every requested post at connect and drops invisible ids, then checks the kept posts again every 30 s (design choice) in one statement and drops those no longer visible. Every 2 s (design choice) it sends one event per post whose counts changed since the last event:

```
event: counts
data: {"post_id":"<Id>","likes":int,"comments":int}
```

A comment line `: keepalive` goes out every 20 s. The stream ends after 10 minutes, by a timer that does not wait for the body to be read, and a session may hold at most 3 streams (design choices). `Social::end_streams_of`, called by the layer of sn-api when `DELETE /me` succeeds, ends the streams of that viewer with their sockets, and each check of the kept posts also reads the viewer's state and ends the stream of one who is no longer active. `Social::end_streams`, called when the server starts its drain, marks every stream ended and frees its place before it returns; a stream sends nothing after it, whatever it was waiting on, and one opened after it ends without sending anything. The server's write timeout closes a socket whose client stopped reading. The client then reconnects with its current ids.

### 4.6 Storage layout on disk and the media host

```
{storage.root}                                   /var/lib/snd in production
  blob_key.secret                                32 random bytes, mode 0600, created on first start
  blobs/{hex[0..2]}/{hex[2..4]}/{hex}.{ext}      immutable blob files, hard linked from staging/ or a job's out/
  staging/{upload_id}.part                       upload in progress, kept until the transaction that completes it commits; removed by upload.gc once no upload or asset needs it
  staging/{random}.tmp                           files being written by snd before they are linked into blobs/
  staging/.put-{16 hex}                          the intermediate link of one put_file; removed when the put ends; after a crash, by the retry of its put, or by FsStore::open once it is more than an hour old
  work/{job_id}-{lease_token}/in/  .../out/      media job scratch, one folder per lease; removed when the run ends, or by upload.gc once that lease is no longer held
```

A ciphertext completion never hands its part to `put_file`, which consumes its source: it copies the part into a `staging/{random}.tmp` while hashing, flushes the copy, puts the copy inside the transaction and removes the part only after the commit. A commit that fails, or a crash between the put and the commit, leaves the part in place, so the retry hashes it again and converges (the blob already present answers `AlreadyPresent`). Every job run works in a folder named for its job id and lease token, so a run that lost its lease after its start cannot write into the folder of the run that holds the lease now; its store transaction then fails the lease check and writes nothing.

Rules:

- A blob file is created only by `put_file`, which takes a finished regular file (never a symlink) under `staging/` or `work/`, flushes it, hard links it to a temporary name in `staging/` and checks that name (on unix: the same file as the checked source, carrying exactly the source's name and its own), hard links the temporary name to its blob name (a link fails when the name exists, where a rename would replace it), flushes the shard directory and unlinks the temporary name and the source, so a file swapped in for the source is refused at the temporary name and never appears under a blob name, so a partial file never carries a blob name, even after a power loss. The directory flush exists on unix; Windows cannot flush a directory from std, so there a power loss can lose a name that `put_file` returned for, never leave a partial file under one. The store never checks content against the name: the caller derives the key with `KeyDeriver` and passes it.
- The `blobs` row is written in the same transaction that references it (refcount + 1).
- The lock order between files and rows. Let R be a `blobs` row. A caller of `put_file` (the upload) runs in one transaction: it raises R with `INSERT ... ON CONFLICT DO UPDATE SET refcount = refcount + 1`, which takes R's lock, then calls `put_file`, then commits. `blob.gc` considers a row with `refcount = 0` for one hour (design choice) and, in one transaction, locks it with `SELECT ... FOR UPDATE`, rechecks that the count is still 0 and that no live `evidence_holds` row exists, unlinks the file, deletes R and commits. `Media::hold` locks the `blobs` rows of the held assets with `FOR SHARE` before it inserts hold rows, so `blob.gc` waits for it and then sees the hold. The weekly sweep takes each file that `list_prefix` shows without a row and that is more than 24 hours old, and in one transaction inserts R with `refcount = 0`, `zero_since = now()` and the file's size as `byte_size`, `ON CONFLICT DO NOTHING`, and locks it `FOR UPDATE` (which waits for a concurrent upload's insert). It rechecks that the count is 0 and no hold exists; then it either unlinks the file, deletes R and commits, or, when the count is above 0 or a hold exists, rolls back. A row the sweep inserted therefore never outlives its transaction, and a committed row at count 0 always carries `zero_since`, so `blob.gc` collects it after an hour. A transaction that takes more than one blob row locks them in ascending `(key, ext)` order (an upload raising several rows, `Media::hold`, `Media::release`), so two of them cannot wait for each other. A crash before a commit leaves a row without a file at count 0, or a file without a row, and the next run completes either; neither is a reference.
  The interleavings, each decided by the lock on R:
  1. Upload and `blob.gc` on a row at count 0. If the upload locks first, `blob.gc` waits, sees count 1 and skips. If `blob.gc` locks first, it unlinks and deletes R; the upload's insert then creates a new row and `put_file` stores the file again (`Stored`).
  2. Upload and sweep on an orphan file. If the sweep inserts its row first, the upload's insert waits for the sweep to commit, which has unlinked the file and deleted the row, so the upload inserts a new row and stores the file again. If the upload inserts first, the sweep's insert does nothing, its lock waits for the upload's commit, and it sees count 1, rolls back and leaves the file.
  3. `blob.gc` and sweep, or two sweeps: they serialise on R; the second finds the file absent (an absent file is fine) and the row deleted.
  4. `Media::hold` and `blob.gc`: the shared lock and the exclusive lock exclude each other. If the hold locks first, `blob.gc` sees the committed hold and skips. If `blob.gc` locks first, the blob is removed before the hold exists, and the hold finds no row for it, which `hold` reports instead of pretending the file is kept.
  The file is unlinked while the lock is held, never after the commit: an upload that arrives between a committed delete and a later unlink would see `AlreadyPresent` for a file about to be removed. The invariant is: a committed row with a count above 0 always has its file, because the file is put inside the transaction that raises the count, and every unlink happens in a transaction that holds the row's lock and deletes the row. `put_file` and `delete` are not atomic with the table; this order is what makes them safe together.
- `put_file` takes only a regular file: it refuses a symlink, a Windows reparse point, a directory, a source outside `staging/` and `work/` (judged by canonical path against directories fixed at open), and on unix a source with foreign hard links. The checks run in this order: a regular file, a canonical directory under `staging/` or `work/`, never inside `blobs/`, then the link count. A source with other names is accepted only when every other name is the blob itself (same device and inode) or a `.put-` name in `staging/` that is the same file, which an interrupted put leaves. Then the retry removes those temporary names and, when the blob is among the names, the source too, and answers `AlreadyPresent` after the shard directories are flushed (every `AlreadyPresent` answer flushes them on unix, so a retry cannot report a file that a power loss then removes). The server must be able to open the source for writing (the put sets its modification time and flushes it); a source it cannot write fails with `InvalidInput` and a message that says so. A source path belongs to one put at a time: of two concurrent puts of the same path the second may fail, and no wrong answer results. The check of the temporary name compares device, inode and link count on unix, and nothing is ever unlinked from a blob name, so a failed put cannot race a legitimate put of the same name. A crash leaves at most the temporary name. A put sets the modification time of its source to now before the first link, so the temporary name is young while the put runs, and `FsStore::open` removes only `.put-` names whose modification time is more than one hour old (the bound of the secret's temporary files, one named constant), so a second handle or process opening the store never breaks a put in flight. `FsStore::open` also removes a `.put-` name whose modification time is more than one hour in the future, which a clock set back produces. A younger leftover does not strand the retry: the counted names rule above lets the retry remove those temporary names and link the source (a crash after the first link), or remove them and the source and answer `AlreadyPresent` (a crash after the final link, when the file has three names). The rule is safe because the names of the file are counted: a foreign hard link, or a planted `.put-` link to a foreign file such as the key secret, adds a name that is neither the blob nor a temporary name of the source's own file, so the count does not add up and the put is refused; a planted `.put-` link to a file that is not the source is not counted at all. A file whose every name is inside the store has no foreign origin, and the caller hashed its content. std reads the link count on Windows only through an unstable interface and the workspace forbids unsafe code, so on Windows a hard link planted in `staging/` or `work/` is not detected. Windows is a development target only: `sandbox::level()` is `Weak` on every target but Linux, so Windows has no control against a hard linked source, and production configuration refuses a weak sandbox (`config_rejects_weak_sandbox_in_production`). `FsStore::open` refuses a symlink or reparse point at `blobs`, `staging` or `work` and among the first level shard directories; every operation checks `blobs` and the shard levels it touches again, so a link planted later is refused too. `open` does not walk the second shard level, which can hold 65 536 directories; the per operation check covers it. The checks look at paths and the link follows by path, so the guarantee holds against a process that cannot write the store root: the root must be writable only by the server's own account, and the sandboxed media worker gets only its `out` directory.
- Cost. One put flushes the source file before the links, links the source to a temporary name and then to the blob name, removes both the temporary name and the source, and on unix also flushes the shard directory (and the directories it created), because durability is not traded for speed. Measured on the development machine, Windows, release build, `put_file` alone with the files staged before the timing, with `cargo test --release -p sn-store --test put_throughput -- --ignored --nocapture`: 16 KiB blobs 2.2 to 2.5 ms per put single threaded (about 400 to 450 puts/s) and 1.2 ms with 8 tasks (about 820 to 860 puts/s); 1 MiB blobs 3.2 to 3.4 ms single threaded (about 300 puts/s) and 1.3 to 1.5 ms with 8 tasks (about 690 to 750 puts/s). The one link and unlink the second step added cost about 0.6 ms single threaded. An earlier run on a loaded machine measured 5.9 and 6.8 ms single threaded, so budget 7 ms for one put on one thread. The unix directory flushes are not measured. An image post writes several renditions, each one put, and the upload path runs them on the blocking pool, so a post costs the sum of its renditions, spread over the pool.
- `staging/`, `work/` and `blobs/` are on one filesystem that supports hard links, so the link is atomic.

The media host (`deploy/Caddyfile`, literal apart from the domain names):

```
media.example.org {
    header {
        Strict-Transport-Security "max-age=63072000; includeSubDomains"
        Referrer-Policy "no-referrer"
    }
    @preflight method OPTIONS
    handle @preflight {
        header Access-Control-Allow-Origin "https://app.example.org"
        header Access-Control-Allow-Methods "GET, HEAD"
        header Access-Control-Allow-Headers "Range"
        header Access-Control-Max-Age "86400"
        respond 204
    }
    @export path_regexp ^/m/[0-9a-f]{2}/[0-9a-f]{2}/[0-9a-f]{64}\.tar$
    handle @export {
        reverse_proxy 127.0.0.1:8080
    }
    handle_path /m/* {
        root * /var/lib/snd/blobs
        header {
            Access-Control-Allow-Origin "https://app.example.org"
            Access-Control-Expose-Headers "Content-Range, Content-Length, Accept-Ranges"
            Cross-Origin-Resource-Policy "cross-origin"
            X-Content-Type-Options "nosniff"
            -Set-Cookie
        }
        header Cache-Control "public, max-age=31536000, immutable"
        @tar path_regexp (?i)\.tar$
        respond @tar 404
        @attachment path *.bin
        header @attachment Content-Disposition "attachment"
        file_server
    }
    respond 404
}
app.example.org {
    header {
        Strict-Transport-Security "max-age=63072000; includeSubDomains"
        Referrer-Policy "no-referrer"
        X-Content-Type-Options "nosniff"
    }
    encode zstd gzip
    header Content-Security-Policy "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data: https://media.example.org; media-src 'self' blob: https://media.example.org; connect-src 'self' https://media.example.org; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'self'"
    handle /api/* {
        reverse_proxy 127.0.0.1:8080
    }
    handle /_app/* {
        root * /srv/snd/web
        @immutable {
            path /_app/immutable/*
            file
        }
        header @immutable Cache-Control "public, max-age=31536000, immutable"
        header /_app/version.json Cache-Control "no-cache"
        file_server
    }
    handle {
        root * /srv/snd/web
        header Cache-Control "no-cache"
        # The file server takes the type from the system's table, which may lack this extension.
        @manifest path /manifest.webmanifest
        header @manifest Content-Type "application/manifest+json"
        try_files {path} /index.html
        file_server
    }
}
```

The media host matches `@export` against the path after Caddy has resolved dot segments, empty segments and escapes, and hands `snd` the path as it came. `snd` therefore reads the same: before routing, a request whose path cleans to exactly `/m/ab/cd/<64 hex>.tar` (decoded once, an escape being two hexadecimal digits and nothing else, dot segments and empty segments resolved, and no trailing slash after that: `.tar%2F`, `.tar/.` and `.tar/x/..` are not archives, as the media host refuses them) is rewritten to that clean path, with its query, so every spelling of an archive is answered as the clean one is: the archive while its export is ready and unexpired, and for an archive no export names the 404 and the bytes of a missing one. A path that does not clean to the layout is not rewritten and is no archive (`crates/sn-api/src/platform.rs`, `archive_spelling`; `deploy/tests/test-archive-spellings.sh` runs the real Caddy and the real `snd`).

The `file` matcher on `@immutable` keeps the year of caching off a 404: without it Caddy sent `Cache-Control: immutable` on the 404 of a chunk missing during a deploy, which a browser or a CDN may keep for a year (found by running `scripts/check-headers.sh` against the real Caddy, DECISIONS Revision 70). An export archive is the one blob the media host does not serve itself: its link works until the export's `expires_at`, and only the database knows that, so the server answers it (section 4.4.3) with its own media headers, `private, no-store` among them. The `@export` matcher is exactly the layout of the blob store, two levels of two hex digits and then 64, and is case sensitive and read against the decoded path; the file server never serves a path that names a `.tar`, in any case or encoding, so an archive file is never public by a name the matcher did not accept, and no other path of the media host reaches the server. `deploy/tests/test-headers.sh` runs this against a real Caddy with a stand in for the server. The checked file `deploy/Caddyfile` also carries comments and a header of its own; its directives are the ones above. Both hosts send `Strict-Transport-Security: max-age=31536000` (one year, no `includeSubDomains`, no `preload`, since the owner may host other names under the same domain) and `Referrer-Policy: no-referrer`; the app host adds `X-Content-Type-Options: nosniff` (the media host already had it) and compresses with `encode zstd gzip`, Caddy's default list of compressible types, over 512 bytes, so text, scripts, JSON and wasm are compressed and an image or a video is not. The media host never compresses: its files are ciphertext or already compressed and are served by byte ranges. An export archive (`*.tar`) is reached by a capability URL that expires after 7 days (THREAT-MODEL T36), so it is sent `Cache-Control: private, no-store` and not the year of caching; the written file is created under the service's `UMask=0027`, mode 0640 (`crates/sn-privacy/src/export.rs`, read, not run on Linux), so only `snd` and group `snd` (Caddy) read it, and `blobs/` holds users' exports, never world readable. `scripts/check-headers.sh` checks every header named here, with an optional third argument for the archive URL.

The app host's caching follows the build: files under `/_app/immutable/` are named by their content hash and cached for a year with `immutable`; `/`, `/index.html`, `/service-worker.js`, `/manifest.webmanifest`, `/_app/version.json`, `/wasm/*` and every other path of the app are sent with `Cache-Control: no-cache`, so a browser revalidates them after a deploy. `/_app/*` is served without the `index.html` fallback, so a chunk that no longer exists answers 404 instead of a page. The web build carries no inline script: `web/scripts/csp-adapter.mjs` moves SvelteKit's boot code into a content hashed file under `/_app/immutable/` and fails the build if any page still holds inline script or an event handler attribute, so the policy above needs no `'unsafe-inline'` for scripts.

Caddy's `file_server` answers `Range` requests with 206, `Content-Range` and `Accept-Ranges: bytes`, and sends an `ETag` and a `Last-Modified`. The response is the same for every viewer, there is no `Vary` and no cookie, and the cache lifetime is a year with `immutable` (an export archive excepted, above). A CDN can therefore cache it without configuration beyond the origin, which keeps the CDN step of section 3.8 to a DNS change and a pull zone. In development (`http.dev_serve_media = true`), `snd` serves `GET /m/*` and `OPTIONS /m/*` from `storage.root/blobs` with exactly these headers, `Access-Control-Allow-Origin` set to `http.public_origin`, and Range support.

### 4.7 Feed assembly path

#### 4.7.1 Choice: fan-out on write into in-memory timelines, with a read-time merge for big authors

Order key: every published post gets a `feed_id`, an `Id` assigned at the moment it is published (ADR-35). Feeds order by `feed_id`, and cursors are `feed_id`s. So a video that becomes ready ten minutes after upload appears at the top of followers' feeds, not ten minutes deep.

When a post is published, the bus carries `PostPublished`. The `sn-feed` listener reads the author's follower count (`Graph::follower_counts`). If the author has at most `feed.fanout_follower_threshold` followers (10,000, design choice; no primary source gives a cutoff; a configured value above 250,000, `sn_feed::MAX_FANOUT_THRESHOLD`, is lowered to it with a warning), it reads the author's follower bitmap (`RoaringBitmap` of dense ids) and inserts `(feed_id, post_id, author_id)` into every follower timeline that is in memory. Restricted posts are not fanned out. Followers with no timeline in memory get nothing; theirs is built on their next read.

The feed keeps the follower bitmaps it fans out to in a cache of its own: at most 8 MiB, each bitmap weighed at its serialized size plus 1,024 bytes, each living 10 minutes from its load, and only for authors at or under the threshold (design choices). The listener patches a cached bitmap in place on `Followed` and `Unfollowed`, and only the listener loads, patches and clears it, so events apply in bus order. An author gaining followers is therefore read from `Graph::followers_dense` once per 10 minutes, not after every follow, whatever sn-graph's own cache holds. An author over the threshold is never loaded by the feed, since its count is read first; a bitmap of at most 250,000 followers weighs at most 82 x 250,000 + 1,024 bytes, under sn-graph's cap, so no author the feed loads is one of THREAT-MODEL R-17's. Which authors are big is one set the engine keeps: an author joins it when a build or a publish reads a follower count over the threshold (`Graph::follower_counts` on both paths; a publish reads the count every time, and the bitmap only says whom to deliver to), and leaves it only when a lag clears the whole feed state. An author in the set is never fanned out, and every timeline of a follower merges its list: a timeline records the version of the set it has taken in, and a read that finds the set moved reads the viewer's followees once and adds those that joined. So an author who crosses the threshold upward while followers' timelines are in memory, or hovers around it, loses no post from them. An author who drops back under the threshold stays merged from its list until a lag.

Every published post also enters a recent publish ring: the last 10 minutes or 100,000 publishes (design choice), in publish order. A big author's posts go into a per-author in-memory list of their newest 300 feed ids instead of being fanned out. That list is built lazily from `Social::author_posts` on first need, under a per-author lock, and kept in a `moka` cache of 10,000 authors (design choice). After a restart, every list is rebuilt this way on demand.

A timeline is a sorted `VecDeque<(i64 feed_id, i64 post_id, i64 author_id)>` per viewer dense id (the author by user id, since `followee_posts`, the hidden set and `Unfollowed` name users by id), capped at `feed.timeline_capacity` = 300 entries (design choice; "a few hundred"; Twitter used 800), plus the list of big authors the viewer follows. Timelines live in a `moka` cache weighted by bytes, bounded by `feed.timeline_cache_bytes` (512 MiB) and idle-expired after `feed.timeline_idle_days` (7).

Building a timeline:

1. Note the build start time `t0`.
2. Run `Social::followee_posts(viewer, None, 300)`, one query over `posts_author`.
3. Read `Graph::follower_counts(followees)` in one batch to split ordinary from big authors.
4. Merge in every recent ring entry with publish time at or after `t0 - 5 s` whose author is an ordinary followee.

Fan-out events that arrive while the build runs are buffered on the per-viewer build slot and applied after step 4. A post published during a cold build is therefore never lost.

Home read, `chronological` mode (non-profiled):

1. Get or build the viewer's timeline. Concurrent requests for one viewer wait for a single build.
2. K-way merge the timeline with each followed big author's list, newest feed id first, skipping ids at or above the cursor.
3. Filter out authors in `Graph::hidden_set(viewer)` and posts in `Social::not_interested(viewer)`. Then keep only authors that `Graph::visible_authors` still allows, which catches races after an unfollow of a private user, and only posts that `FeedStore::servable` finds still published, neither they nor their authors restricted, by an author the viewer still follows.
4. Take `limit`. A timeline and each big author list know the feed id from which they hold every post (their floor: a build that read fewer posts than it asked for holds them all, and an entry the cap pushes out raises it). The merge stops at the highest floor, and the rest of the page comes from `Social::followee_posts(viewer, Some(below), remaining)`, `below` being the lower of the cursor and that floor.
5. `Social::hydrate` the ids, log non-profiled impressions, and return `next_cursor` = last feed id.

Events:

- `Unfollowed` removes the followee's entries from the follower's timeline if it is present, and the follower from the followee's cached bitmap.
- `Followed` drops the follower's timeline, so the next read rebuilds it (a build in flight for it is not cached), and adds the follower to the followee's cached bitmap.
- `PostGone` removes the id lazily: hydrate drops it, and a sweep removes it from timelines in memory.
- `HiddenLifted` drops the user's timeline, by the dense id it carries, so the next read rebuilds it (a build in flight for it is not cached): a timeline built while an author was left out by `followee_posts` because it was muted gets that author's earlier posts back. sn-graph publishes it on an unmute, after the commit. `HiddenChanged` changes nothing in the feed: what a block, a mute or a not interested mark hides is filtered when a page is served (the hidden set and the not interested set are read for every page), and an unblock restores no follow, so no post comes back with it (DECISIONS Revision 41). An author left out for being inactive comes back only with a rebuild for another cause, since a change of user state publishes nothing.

In sn-graph, the block, unblock, mute, unmute and purge writers hold a guard on each hidden set they change (both users' for a block, the muter's for a mute, the user's and every user's whose set holds the user for a purge) from before their commit until after it; it works as the follower guard below: a load that began while it was held, or read before its drop, is not cached, its drop removes the cached set, and a commit call that returned an error puts the user in the same quarantine. Nothing touches a cached follower bitmap before the commit returns Ok. Each write of an author's followers holds a guard for that author from before its transaction starts until after its cache action; the guard counts the write in flight and, when dropped by any path (success, error, panic), bumps the stripe version and leaves the count. A write is not cancellable once it begins: it runs, from taking the guard through its transaction, commit, cache action and events, in a task of its own (`tokio::spawn`) that owns the guard and the connection, and the request awaits the task's handle, so a dropped request leaves the write running to its end and the guard drops only once the commit call has returned. A panic in the task drops the guard and the request answers 500. Each task holds one pool connection, so the pool bounds how many run. At shutdown, graceful shutdown awaits the requests in flight and so their tasks; a task still running when the process exits leaves an uncommitted transaction that the server rolls back, or a commit already sent that lands or not while the cache is gone with the process. Unless the guard was told the commit returned Ok, or that the transaction wrote nothing to `follows`, its drop removes the entry. A commit call that returned an error (a lost connection, a timeout) leaves the outcome unknown, since the server may still apply the commit: the drop removes the entry and puts the author in quarantine for 10 minutes (`COMMIT_QUARANTINE`, derived from the bitmaps' lifetime so the two cannot drift), during which every load of that author is served uncached. At most 10,000 authors are in quarantine at once; when the set is full, the quarantines held are kept and a further unknown outcome clears the whole follower cache instead, logged and counted in `sn_graph_cache_quarantine_overflow_total` (each quarantine is counted in `sn_graph_cache_quarantine_total`). A commit the server applies more than 10 minutes after its connection was lost can be cached stale for at most one lifetime; the pool sets `statement_timeout` (5 s) and `idle_in_transaction_session_timeout` (30 s) on every connection, which end such a transaction on the server long before, so a correctly configured deployment cannot reach it (THREAT-MODEL R-16). After a successful commit the change is applied in place only when this write is the only one of the author in flight; otherwise the entry is removed. The cache action runs in the guard's drop, with no await after the commit returned. A load records the version and whether a write of the author is in flight or the author is in quarantine before it reads, and caches its result only when neither held then, no write is in flight at its end and the version did not move; otherwise it serves the result uncached. A bitmap is rebuilt from PostgreSQL only when none is cached. Concurrent loads of one author share one query unless a write of the author ended between them, and at most 4 follower loads read the database at once in the process (`MAX_FOLLOWER_LOADS`). A load reads 8,192 followers per statement (`FOLLOWER_PAGE_ROWS`) in follower id order, inside one read only repeatable read transaction. A page comes from `follows_followee` by its own key after the last follower id read, and each of its rows reaches `users` by primary key in a subquery run per row, so a page reads one page of `users` rows at any offset, under a custom or a generic plan: measured with EXPLAIN (ANALYZE, BUFFERS) on 2026-12-07, the first page and a page past follower id 3,000,000 each read 8,192 rows of `users` and 65,644 buffers in 6 to 12 ms, in all of 33 runs, where a join of the two tables read 3,008,192 past 3,000,000. Each page's dense ids are sorted and inserted straight into the bitmap; nothing a load holds is sized by an id's value, and it never holds the whole list. Each page is its own statement under the 5 s statement timeout, so a load may take longer than 5 s as a whole; a page over 5 s, or a pause of over 30 s between pages (the idle in transaction timeout), ends the load with an error, the read answers 500 and nothing is cached. A load's working memory is one page (160 KiB, 20 bytes a row for the decoded row and its sorted dense id), the bitmap it builds, the compact copy it caches and a fixed cost of its connection of about 1 MiB: at most 163,840 + 2 W + 1,048,576 bytes for a bitmap of weight W, tested at 1,000,000 and 4,000,000 followers, for one follower at dense id 2,147,483,647 and for 1,000 followers one per container (measured 0.56 to 0.96, 1.53 to 1.87, 0.06 to 0.35 and 0.22 to 0.49 MB in 33 runs). A follower alone in its container weighs 82 bytes (80 for the container, 2 for its value), so N followers weigh at most 82 N + 1,024 bytes, 2,688,000 with one in each of the 32,768 containers of positive `i32` dense ids. A bitmap heavier than the cap is served by the load that built it and not cached, tested with a cache one byte lighter than the bitmap. The fewest followers that reach that weight are about 11.3 million spread evenly over all 32,768 containers (the gate's 11,796,480 at sparse dense ids weighed 1.04 times the cap); with dense ids handed out in order it takes about 200 million users. Such an author is a known limit (THREAT-MODEL R-17): every read reloads the whole list, so in the review's probe four concurrent loads of it held 162.8 MiB, 6.78 times the cap, and under steady demand one connection rescanned it back to back, about 12.7 s a scan. The feed, the reader that loads follower lists on demand, never loads such an author: it reads an author's follower count first and loads none over its fan-out threshold, at most 250,000 followers (above in this section). A caller of `Graph::followers_dense` outside the feed would still meet the limit. A load's time grows linearly with its followers: in the test's debug build, over 33 runs on 2026-12-07, 1.01 to 1.33 s for 1,000,000 and 3.92 to 4.81 s for 4,000,000 (3.5 to 4.1 times as long), about 1,000,000 followers a second, so a load of 100,000,000 followers would take about 100 s and, with dense ids packed, hold a bitmap of about 13 MB. The memory bounds are what the code guarantees and the tests assert: the cache holds at most its cap by weight; one load's working memory is at most a page plus twice its bitmap's weight plus 1 MiB; at most 4 loads are in flight (`MAX_FOLLOWER_LOADS`); and a bitmap over the cap is not cached. So while every bitmap fits the cap, loads in flight add at most 4 x (163,840 + 2 W + 1,048,576) bytes to what the cache holds; an author over the cap is the limit above. What the process holds is measured, not guaranteed. In release builds with the cache full, its reachable memory (the busy blocks of a heap walk) was 1.21 to 1.32 times the cap over 201 batches of three soaks, flat from batch to batch. The process total is higher by free heap the allocator keeps after concurrent loads (allocator retention). In the soak, one release process repeating 16 parallel loads of the 263 large authors, it grew 1.355 times the cap after the first batch, 1.546 at batch 5, 1.665 at batch 20 and 1.653 at batch 46; the cache's entries then expired in one wave at batch 47 and reloaded, and it read 1.707 at batch 50 and 1.801 at batch 60. A second run of 150 batches read 1.632 at batch 10, 1.667 at batch 59, 1.715 at batch 119, 1.791 at batch 125 and 1.848 at batch 150. It stays flat for long stretches, steps up mostly after each expiry wave, and reached no plateau. Dropping the graph brought the busy heap back to its base (0.002 of the cap or less) while the process total stayed 0.21 to 0.34 above it, as free heap. All of this is the Windows process heap of the development machine; production is Linux with a different allocator, where none of it has run. Whether the process total reaches a plateau in production is an open question: The Linux soak that answers it is `crates/sn-server/tests/soak.rs`, run by hand as the CI job `soak-linux` (`cargo test --release --locked -p sn-server --test soak -- --ignored --nocapture`); it has not run yet. The resident memory metric is `sn_process_resident_bytes`, with its alert in section 4.14. No process figure here is a bound; the memory test keeps the process total of 16 loads at once under a tripwire of 2.00 times the cap. Hidden sets and bitmaps live at most 10 minutes from their load, updates included. One `snd` process serves at a time (section 1), so no other process writes follows behind the cache; if two ever overlapped, the 10 minutes would bound how long one served a stale set or bitmap, as the timelines of this section have no such bound and rely on the same single process.

A `RecvError::Lagged` on the bus clears all timelines, big author lists and the feed's follower bitmaps, and no build that started before the clear is cached, because the in-memory state can no longer be trusted, and reads then rebuild. This is the at-most-once side of the design: the bus may lose events, and losing one costs a rebuild, never a wrong answer for longer than the next lag detection. A fan-out whose reads fail is tried three times in all, 50 and 100 ms apart; if it still fails, every timeline is dropped and no build in flight is cached, so the next reads rebuild with the post. The end of an exclusion is handled by `HiddenLifted` above.

#### 4.7.2 Rejected alternative: pull on read in SQL

The obvious design has no timeline at all: each home read runs `SELECT post_id FROM posts WHERE author_id = ANY($followees) AND state = 1 ORDER BY feed_id DESC LIMIT 20`. It is simpler, costs no memory and has no event path, and PostgreSQL 18's B-tree skip scan helps it. It lost because its cost grows with the number of followees on every read. A viewer following 1,000 users costs up to 1,000 index probes per page, so the p99 of the feed tracks the heaviest followers, not the median. Fan-out moves that cost to publish time, where it is paid once per post and bounded by the threshold.

The SQL pull stays in the code twice: as the rebuild path, and as baseline B-P1a in `PERFORMANCE.md` P1. The choice has to earn its complexity in numbers. Also rejected: Bluesky's probabilistic loss for viewers who follow many users. Our guessed fan-out rate is far from a limit (section 3.3).

#### 4.7.3 Ranked, popular and the story tray

Stage 1 score (design choice, a decayed popularity ranker):

```
score = (likes + 2 * comments + 5 * completions + 1) / (age_hours + 2) ^ 1.5
```

`completions` counts reels watched to the end, across all viewers.

- **Ranked**, home (default for adults). Candidates are the merged timeline entries published in the last 72 hours (design choice), ordered by score and followed by older entries in feed id order. The candidates end where the merged timeline and lists end (their floor); a ranked page does not continue in SQL as a chronological one does. The model version is `ranked-0`. Each impression is logged with the viewer id and the `FEATURES_V1` vector computed at serving time. In stage 1 the score does not use the viewer's affinity, so the order is the same as the popular formula over the viewer's followees. What differs is what is logged, and that stage 2 replaces the scorer.
- **Ranked**, reels (default for adults). Candidates and score are the same as reels popular below, the model version is `ranked-0`, and impressions are logged profiled.
- **Popular**, reels (non-profiled). An in-memory list of the top 2,000 public, non-restricted reels of the last 7 days by score, recomputed every 60 s from `Social::recent_public_reels` and `Social::counts` (design choices). Impressions are logged non-profiled with model version `popular-1`.
- **Chronological**, home (non-profiled). Model version `chrono-1`.

All modes filter the hidden set and the not interested set. Ranked and popular pages snapshot their ordered id list in a `moka` cache for 10 minutes, keyed by request id. Their cursor is `<request_id hex>.<offset>`, and an expired snapshot answers a fresh first page. Every page, fresh or from a cursor, is checked again when it is served, as step 3 of the home read checks it: a post restricted, removed or hidden since the snapshot, or on home by an author no longer followed, is not served, and a page reads on through the snapshot until it is full or the snapshot ends, so a cursor is handed out only while candidates remain. Minors get only `chronological` and `popular`, and `ranked` answers 422 for them (ADR-46).

Features at impression time (ranked pages only), in `FEATURES_V1` order:

- `age_hours`
- `likes`, `comments`, `views`, `completions` from `Social::counts`
- `author_followers` from `Graph::follower_counts`
- `is_video`, `is_reel`, `caption_chars` from `PostMeta`
- `viewer_follows_author` (0 or 1)
- the two 30 day affinity counts, likes and comments, from `EventLog::affinity`
- `position`

Computing them adds one cached affinity query per viewer per 10 minutes and no per-candidate query. The event log holds only what a profiled feed page produced (section 4.8.2), so no feature or signal is derived from logged follows, profile opens or reports: whether the viewer follows the author is read from the graph tables (`viewer_follows_author`), and the hidden set, the not interested set and reported posts come from their own tables, as every mode already filters them.

Stage 2 ranking. With `rank.enabled` false, which is the default and stays so until the gate of section 4.8.4 passes on our own logs, everything above is the whole of ranked mode. With it true, a request for `ranked` is ordered by the learned model of section 4.8.5 instead of the stage 1 score, and the model version logged with its impressions is `ranked-<hash>` of the weights and the model files. Nothing else about ranked changes: the same candidates, the same filtering of every page, the same snapshot and cursor, the same logging, minors and `feed.ranked_enabled`. A request for `chronological`, or for `popular` reels, never reaches the model. The model must also be young. The stage 2 state keeps the oldest modification time of every file it loaded (the model files with a weight and the vector files), and refuses to load when that is `rank.records_days` days old or more, or when a file is dated more than five minutes ahead (a smaller difference is clock drift and counts as dated now), or when the model files have no vector files beside them, so a server with models and no vectors is the missing state, not a model that orders the feeds. Every ranked request then compares that time with the clock (no file is read): at the limit or past it, the state becomes stale for good until restart, the models and user vectors are dropped from memory, one warn line is logged at that change and not per request, and every ranked request falls back as when no model loads: the home feed is newest first and Reels are popular, not the stage 1 formula. A page whose order came from the model is not served from its snapshot once the model is no longer in use: the request for its next page is answered from the plain feed, with a cursor of its own. A fallback request is served non profiled, so while no model is in use Ranked keeps no record about the viewer, only the hourly totals of the plain modes. The fallback has its own label, `result="stale_model"` on `sn_rank_requests_total`. `GET /meta` publishes `rank_configured` (true when the ranked feed is served and `rank.enabled` is true) with `rank_records_days`, and `rank_stage2`, true only while a model really orders the feeds, so the legal pages describe a model as ordering the feeds only while one does and the retention of the files whenever the operator configured them.

- **Candidates.** Home: the merged timeline entries of the last `feed.ranked_window_hours`, the newest 300 (the timeline capacity of section 4.7.1) ranked, the rest in feed order after them, older entries after those, as in stage 1. Reels: the popular list the viewer may see, its first 300 ranked, and the rest in the list's order. A viewer with a vector also adds the 100 nearest reels of the item index, by the exact scan, which the popular list left out (older than `feed.reels_window_days`, or past its 2,000); a viewer with no vector, a new account, adds none and is served the popular list ranked. Home adds none from the index: an item of an author the viewer does not follow is never served on home, and one of an author they follow is on the timeline already.
- **Features and score.** The 13 values of `FEATURES_V1` of section 4.7.3, and only those: counters, author followers, kind, caption length, whether the viewer follows the author, the viewer's own 30 day affinity from profiled pages, and `position`. `position` is not known before the ranking, so every candidate is scored as if shown first (0), which also keeps the score from learning where it was shown; the impression logs the position it was served at. Nothing from chat, from a follow made from a post, a profile open or a report enters. The score is `sum(w_e * p_e)` of section 4.8.5.
- **Shaping.** After the score order and the author rerank of sn-rank, one pass (`shape`) places each slot with the best ranked post left that keeps all of: no two neighbours of one author, no author in more than 3 of the last 10 places, and, in each run of 10 places, at least 3 fresh posts (younger than 24 hours) while that many remain, which the pass reaches by taking fresh posts for the last places of a run that is short of them. When no post left can meet a rule the rule gives way, the floor last; one author alone is served in score order. The numbers are design choices (DECISIONS Revision 82): 3 in 10 keeps one prolific author from holding a page, and 3 in 10 gives a new post, which has no counters and so scores low, a place whatever the model thinks of it. A new post is also reached only through the timeline or the popular list, since it has no vector, and a new account has no vector and no affinity, so both are scored on the other features alone.
- **Visibility, after ranking.** The model orders; it never admits. Every page of the snapshot, the first and each reached by cursor, passes the code of the chronological home: the hidden set (blocked, muted, hidden authors) and the not interested set, then `admit` (authors the viewer may see, posts published and not restricted, on home an author the viewer still follows, the author's account not restricted or pending deletion). Candidates from the index pass it once more before they are scored, only so that a slot is not spent on one that will be dropped. One path, not a copy.
- **Budget and fallback.** Ranking one request, from the nearest items to the shaped list, may take `rank.budget_ms` (150 by default; the measurement is in `bench/results/2026-12-20-stage2` and DECISIONS Revision 82). On a read that fails, a model that refuses its input, a budget spent, or no model loaded, the request is answered by the plain feed: home by the chronological feed, with `mode` `chronological` and its cursor, reels by `popular`, which profiles nothing. The person gets a page and never an error. `sn_rank_requests_total{result}` counts `ranked`, `no_model`, `error` and `timeout`, and `sn_rank_duration_us` times the ranking in microseconds, like the other histograms. A page of a snapshot is served from the snapshot, so a cursor never meets the model again.
- **Pagination.** The cursor is the snapshot's, as before: `<request_id hex>.<offset>`, the order fixed when the snapshot was made, so posts that arrive while the person pages neither repeat nor push another out, and a new request sees them. An expired snapshot answers a fresh first page.
- **Reads.** A request reads a fixed number of times whatever the number of candidates: the timeline and the sets (cached), one read of post metadata, one each for counters and follower counts, the viewer's affinity (cached 10 minutes per viewer by the event log), for reels the viewer's followees, one visibility check and one servable check per batch. The served page repeats the counter, follower and followee reads for the features it logs, as in stage 1.

Story tray: `Social::story_authors(followees)` (read through `sn_feed::FeedStore` until sn-social offers it, DECISIONS Revision 34) gives followees who are active and not restricted with at least one published, unexpired, non-restricted story. Hidden authors are removed, and the newest story comes first.

### 4.8 Ranking pipeline

#### 4.8.1 Stage 1 (first public version)

The modes are those of section 4.7.3. The value of stage 1 is the log. From day one, the default mode records who saw what, at which position, with which features, and what they did, which is exactly what stage 2 trains on. The non-profiled modes give the user a choice that records nothing about them: what they are shown and view only adds to counts per hour, surface and mode, summed over everyone in that mode (section 4.8.2).

#### 4.8.2 Event log path

- Profiled impressions are buffered in memory by `EventLog::log_impressions`. View events arrive by `POST /events/views`. Engagement events arrive as `SocialEvent::Engaged` and are handed to `EventLog::record_engagement` by the `sn-events` listener. Only what a profiled feed page produced is stored: a like, comment, not interested, share or save from `sn-social` that carries the request id of a page profiled for the viewer and names a post that request id served. Follow and profile open from `sn-graph`, report from `sn-safety` and unlike from `sn-social` never carry a request id (their routes take none and none is added), so they leave the log: the listener drops them, and ranking reads follows from the graph tables and hidden or reported posts from their own tables (sections 4.7.3, 4.8.5).
- A flusher writes each buffer with one multi-row `INSERT ... SELECT ... FROM unnest(...)` every `feed.event_flush_ms` (1 s) or at 5,000 rows, whichever comes first. Views and engagements are `SELECT *`; impressions pass their feature vectors as one flat `real[]` with a start and a length per row, each row taking its slice, because PostgreSQL cannot unnest a two dimensional array into rows of arrays. A failed flush is retried once, then the batch is dropped and counted in `sn_events_dropped_total`. Each buffer holds at most 50,000 rows; more are dropped and counted. At shutdown the log closes before its final flush, so anything arriving later is dropped and counted. Delivery is at-most-once by design: the log is for training and analysis, and losing a second of it on a crash is accepted.
- What is stored depends on one decision per page. A page is profiled only when it is served in `ranked` mode to an adult whose request was issued wanting a profiled page and was never served non-profiled (section 4.2.9). Its impressions and views are rows with viewer, request id, exact time, position and, for impressions, score and features, and engagements made from it are rows with their request id. A page served any other way is stored only as counts: `feed_totals` gets one row per UTC hour, surface and mode as served (`chronological`, `popular`, or `ranked_non_profiled` for a ranked request that was lowered), holding the number of impressions and the number of views. No post, author, position, dwell, watch time, completion, score, feature, viewer, request id or time finer than the hour of such a page is stored, and the counts of one hour sum every non-profiled page of that hour, surface and mode. Engagements from such a page, by a minor or from no page are not logged at all, whatever their kind; affinity (section 4.7.3) therefore reads profiled data only.
- The counts are kept in memory and written once, on the first flush after their hour has ended. The hour counts go to never moves back by up to 2 hours: a clock stepped back adds its counts to the latest hour seen, and once an hour is written, later counts go to the next one, so no hour is reopened. An hour more than 2 hours ahead of the clock is never kept as the hour counts go to, so one reading of a clock far ahead cannot take every later count; that far cell waits for its hour or the stop. A cell is written only when at least 5 distinct users contributed to it within its own hour; one person's sessions count once. The users are tracked in memory only, a set per cell that stops growing at 5, and never stored. A cell that ends its hour with fewer than 5 users is dropped and counted, as one cell and never as its events, in `sn_events_dropped_total{reason="small_cell"}`: nothing is carried to a later hour, so no cell is dated to an hour its events did not happen in, with one exception, a clock stepped back by up to 2 hours, whose counts join the latest hour seen as said above. A written cell's impressions and views are each rounded down to a multiple of 5, so subtracting one known viewer's activity from it never gives another's exact figure. The cost: a quiet instance records few or no non-profiled totals, the totals undercount, and that counter is the only trace of what was dropped. The limit that remains: four colluding accounts and a victim make a cell, and the colluders, knowing their own activity, bound the victim's to within 5 impressions and 5 views. Cells are written with `ON CONFLICT DO NOTHING`: a cell already stored (a false one the application role wrote ahead of the real one, or one met again after the clock stepped back more than 2 hours) is skipped, only its own counts are counted in `sn_events_dropped_total`, and the other cells of the hour are written. A crash or a stop loses the counts of the hour still running: on a graceful stop they are dropped and counted in `sn_events_dropped_total{reason="unfinished_hour"}`, never written early.
- `view_events` are accepted only for request ids issued to the same session within the last hour and for posts logged under that request id, which binds them to a real impression and to its profiled decision. A request id remembers at most 1,000 posts; a report naming a post shown past that cap is ignored and counted in `sn_events_views_ignored_total{reason="post_cap"}`, and the rest of its batch is served. Engagements follow the same two limits and are dropped without a count: one on a post shown past the 1,000 post cap, and one arriving more than 1 hour after its request id was issued. A request id spans every page served under it, so a like on a post from an earlier page of the same request id is stored. `POST /events/views` has its own rate (section 4.12), checked after the body is parsed (section 4.2.9).
- Rewatch. Section 4.8.5 defines rewatch within one view event, as watch time over the video's duration, so a rewatch is a `watch_ms` above `video_duration_ms` in a single report. A client reports an item once, when the viewer leaves it, with the dwell and watch time of that stay; the server counts a post once per request id and ignores a repeat. Work item 3-E builds the client and feed to this.
- `post_counters.view_count` and `completion_count` are updated from the same reports, profiled or not, at once: `EventLog::record_views` calls its `on_view` hook, which `sn-api` wires to `Social::record_view`, because `sn-events` does not depend on `sn-social`. Accepted limit: because the counter changes at the moment of the view, a database reader who watches a post's counter can see when it was viewed, to the second, even for a non-profiled view. The counter holds no viewer, but the time of the change is visible to anyone who can read the database.
- What the totals cannot answer. The PRD counter "share of feed impressions served in non-profiled modes" is computed from these totals: `sum(feed_totals.impressions)` over the sum of that and the number of `feed_impressions` rows in the same hours, per surface if wanted; its PRD source ("rows with null `viewer_id`") is stale and reads `feed_totals` instead. Cells of fewer than 5 users are dropped and written cells are rounded down to fives, so the share undercounts non-profiled traffic, most on a quiet instance, and `sn_events_dropped_total{reason="small_cell"}`, counting cells, is the only trace of the drops. Sections 4.8.3 to 4.8.5 use profiled data only, and lose what the log no longer holds: follow from a post and report are no event the log stores, so stage 2 cannot predict them from the log (section 4.8.5). No data is added for those or for the rest. What can no longer be computed from the log: follows made from a post, profile opens, reports and unlikes, for any page, and any feature or label built on them (`viewer_author_profile_opens_30d` left `FEATURES_V1`); likes, comments, not interested, shares and saves that no profiled page produced; non-profiled traffic of any cell that fewer than 5 users contributed to within its hour, which is dropped, and the remainder under 5 of every written cell, so the totals undercount, most on a quiet instance. For non-profiled traffic: per post impressions, views, dwell, watch time or completions by mode (only the overall `post_counters` remain); position bias or click through by position; the share of non-profiled traffic per viewer, or how many viewers choose a non-profiled mode; engagement or report rates from non-profiled pages; and any offline comparison of `chronological` or `popular` against `ranked` on our own logs.

#### 4.8.3 Offline evaluation harness (`sn-eval`)

Datasets: KuaiRec small and big matrices (CC BY-SA 4.0), and the VK-LSVD 10,000 user slice (Apache-2.0). Downloads are done by hand into a directory passed as `--data`; nothing is committed.

Protocol: a global time split (ADR-43, design choices).

- **Split.** All interactions are sorted by timestamp (then user, item and flags, so the order is total). With n interactions, `t_val` is the time of the one at index `floor(0.8 * n)` and `t_test` the one at `floor(0.9 * n)`. Train is everything strictly before `t_val`. Validation runs from `t_val` up to, not including, `t_test`. Test is everything from `t_test`. Interactions at exactly a cut belong to the later window. A model scored on a window is fitted only on what happened before the window starts, so no user's future leaks into another user's training. A part with fewer than 10 interactions, or with `t_val = t_test`, is refused.
- **Candidates.** Items that appear in the history of the window (train for validation, train plus validation for test), less the items the user already interacted with in that history, evaluated for users with at least one positive among their candidates. For our own log, the posts served to the user in the window (section 4.8.4).
- **Labels.** KuaiRec: positive when `watch_ratio >= 1.0`. VK-LSVD: positive for a like, or for `timespent >= 0.9 * duration`. Dislike is negative feedback: an item the user disliked in the window is never a positive of that window, and a disliked interaction is no positive for iALS. Relevance is binary.
- **Baselines**, all on the same split, each fitted on the history of the window it is scored on:
  - popularity: positive count in train, as of `t_val` for validation and `t_test` for test
  - recency: newest items first, by each item's first appearance in the history; an item the history never shows counts as the newest
  - `ranked-0` as the feed serves it (section 4.7.3), through `crates/sn-feed/src/score.rs` itself: likes, comments and completions of the item in the history, and its age from its first appearance in the history to the window's start. KuaiRec has no likes or comments in its matrices, so there `ranked-0` is completions over age.
  - matrix factorisation: iALS with factors in {32, 64, 128}, regularisation in {0.01, 0.1, 1} and confidence weight 10, tuned on validation (the highest mean NDCG@10, the first in that order on a tie), then refit on train plus validation and scored on test; 15 iterations; a hand written Cholesky solve and no linear algebra crate. A pair with a positive has preference 1 and confidence 11, every other pair preference 0 and confidence 1; the item factors start uniform in [-0.05, 0.05) from the seed.
- **Ties.** Candidates are ranked by score, highest first, and equal scores go to the lower item index (users and items are renumbered in the order of their original ids), so a ranking never depends on input order.
- **Metrics.** NDCG@10, Recall@50 and AUC, each with a 95 percent interval from 1,000 user bootstrap resamples (design choice). NDCG@10 sums `1 / log2(position + 1)` over positives in the top 10 and divides by the same sum for the first `min(10, positives)` positions. Recall@50 is the positives in the top 50 over all the user's positives. AUC is the share of (positive, other candidate) pairs in which the positive scores higher, a tie counting one half; a user whose candidates are all positive has no AUC and is left out of it. Each metric is the mean over users. The interval takes the sorted means of the resamples at indices `floor(0.025 * 1000) = 25` and `ceil(0.975 * 1000) - 1 = 974`; every ranker is resampled with the same seed, so the intervals are paired.
- **Determinism.** One seed (`--seed`, default 42) draws the iALS start and the bootstrap. The row solves of iALS run on `--threads` threads (default: every logical CPU), each row alone from shared inputs, so the thread count changes no result. Two runs of one commit on the same files write the same bytes; the files record no date and no duration.
- **Output.** `bench/results/YYYY-MM-DD-eval-<dataset>/metrics.json`, plus a `README.md` with the exact command, the SHA-256 and size of every file read, the commit hash (with `+modified` when tracked files differ from it), the machine (operating system, architecture, logical CPUs, CPU name), the seed and, per part, the split times, the iALS grid with each setting's validation NDCG@10, the chosen setting, and every ranker's three metrics with their intervals on both windows. KuaiRec is read from `small_matrix.csv` and `big_matrix.csv` in `--data`, each present file one part; a row whose timestamp or watch ratio is empty or NaN is dropped and counted.
- **Synthetic data.** `sn-eval synth --out <dir> [--seed N]` writes a seeded `small_matrix.csv` in KuaiRec's schema (150 users, 200 items, planted factors) and a `SYNTHETIC.txt` marker. A run over a folder holding the marker refuses an output folder whose name lacks `synthetic`, and labels `metrics.json` (`"synthetic"`) and `README.md` as synthetic. Such a run proves the harness runs and repeats, nothing about a ranker.

Command: `cargo run -p sn-eval --release -- run --dataset kuairec|vklsvd --data <dir> --out bench/results/<name> [--seed N] [--threads N]`. The research did not check the VK-LSVD file format, and work item 4-C could not download it (DECISIONS Revision 42). `sn-eval` reads every `*.csv` file of `--data` as one part with the columns `user_id`, `item_id`, `timestamp` (seconds), `timespent`, `duration`, `like` and `dislike`; these names are assumed, and a file that lacks one fails with the names it has. If the slice ships as Parquet, the documented conversion is `duckdb -c "COPY (SELECT * FROM '<file>.parquet') TO '<file>.csv' (HEADER)"`, run outside the workspace, with the columns renamed to those above, and `sn-eval` reads CSV only.

What it proves: a result on public datasets proves the method (the split, the labels, the baselines and the metric code), not the product. The product gate comes later (section 4.8.4).

#### 4.8.4 In-product evaluation gate

Once 8 weeks of ranked-mode logs exist (design choice), `sn-eval run --dataset own --data <export of feed_impressions, view_events, engagement_events>` applies the same protocol to our own logs. The candidates are the impressions served and the labels are the engagements and completions recorded. A learned stage 2 model replaces `ranked-0` only when its NDCG@10 interval lies above popularity's and matrix factorisation's on our own logs as well as on the public datasets.

The export is three CSV files with a header, in `--data`, written by psql with times as Unix milliseconds:

```sql
\copy (SELECT (extract(epoch FROM ts) * 1000)::bigint AS ts_ms, viewer_id, post_id FROM feed_impressions) TO 'feed_impressions.csv' CSV HEADER
\copy (SELECT (extract(epoch FROM ts) * 1000)::bigint AS ts_ms, viewer_id, post_id, completed FROM view_events) TO 'view_events.csv' CSV HEADER
\copy (SELECT (extract(epoch FROM ts) * 1000)::bigint AS ts_ms, viewer_id, post_id, kind FROM engagement_events) TO 'engagement_events.csv' CSV HEADER
```

A completed view, a like (1), a comment (3), a share (8) or a save (9) is a positive; not interested (5) is negative; an unlike (2) takes back a like; an engagement without a post or of another kind is dropped and counted. The training positives of the iALS model and of the vectors are taken for each (user, post) pair and not for each row: a pair with any not interested row contributes nothing positive whatever the order of the rows, a like followed by an unlike counts as no like (the net state by event time, a later like restoring it), and a completed view, a comment or a share of the same pair still counts. A user's candidates in a window are the posts served to them in it, and a positive must be one of them. `ranked-0` there counts likes, comments and completed views.

The gate is a command: `cargo run -p sn-eval --release -- gate --candidate <ranker> --metrics <metrics.json> [--metrics <metrics.json> ...]` exits 0 only when, in every part of every file given (the public datasets and our own logs together), the lower end of the candidate's test NDCG@10 interval is strictly above the upper end of popularity's and of `ials`'s. It exits 1 when any comparison fails or any file is synthetic, and 2 when a file cannot be read, lacks the candidate or a baseline, or the candidate is itself a baseline. A stage 2 ranker joins `sn-eval run` as one more ranker in the same files (milestone 8). It is given as `--candidate <name> --candidate-scores <csv>` (columns `viewer_id`, `post_id`, `score`) and is scored on the test window. On our own logs the gate answers only for a log of at least 56 days and at least 1,000 viewers with a positive in the test window, and says "not enough data to answer" with exit code 2 otherwise (DECISIONS Revision 73).

#### 4.8.5 Stage 2 (milestone 8, after the first public version)

- **Retrieval.** Candidates come from the timeline (the follow graph) plus the nearest neighbours of the viewer's vector in an HNSW index of item vectors. The index is `hnsw_rs` 0.3.5, MIT or Apache-2.0, chosen over `usearch` to keep C++ out of the build (ADR-20). Item and user vectors come from iALS trained offline by `sn-eval`.
- **Vector files** (`sn-eval vectors`, written by milestone 8, work item 8-A, read by `sn-rank`). One file per side, `user_vectors.snv` and `item_vectors.snv`, all integers little endian and all floats IEEE 754 binary32 little endian:
  - Header, 24 bytes: the magic `SNV1` (4 bytes), `version` (u32, 1), `kind` (u32, 1 for a user file and 2 for an item file), `dim` (u32, at least 1) and `count` (u64).
  - Then `count` records of `8 + 4 * dim` bytes: `id` (i64, the `viewer_id` of a user file or the `post_id` of an item file as the event log stores them), then `dim` f32 values. Ids are strictly ascending. The file is exactly `24 + count * (8 + 4 * dim)` bytes, with no footer and no padding.
  - A reader refuses, with a message and no partial result, a wrong magic, an unknown version or kind, a `dim` of 0, a length that is not exact, an id that does not ascend and a value that is not finite. A user or an item with no positive interaction in the training data has no record: its absence is the answer, and no zero vector stands in for it.
  - The vectors are trained on the positives of the log (section 4.8.4) and carry no time or other metadata, so two runs with the same seed and data write the same bytes.
- **Feature export** (`sn-eval export-features`). One row per profiled impression, read in one read only transaction: `ts_ms`, `viewer_id`, `post_id`, `viewed`, the 13 stored `FEATURES_V1` values, then the labels `completed`, `rewatch`, `shared`, `commented`, `saved`, `fast_skip`, `not_interested`, cut into `train.csv`, `valid.csv` and `test.csv` at the split times of section 4.8.3. Rewatch is a `watch_ms` above `video_duration_ms` in one report and fast skip a reel dwell under 1,000 ms, both from the view event; an event dated before its impression, or of another viewer, labels nothing. DECISIONS Revision 73 gives the readings.
- **Training recipe** (`crates/sn-eval/recipe`). One LightGBM binary model per event except save, on the 13 features alone, within what the evaluator of ADR-60 reads.
- **Vectors** (`sn-eval vectors`). iALS on the positives of section 4.8.4, written as the vector files above.
- **Ranker.** A LightGBM model trained offline with the LightGBM command line tool (MIT, v4.7.0) on `FEATURES_V1` rows exported from the profiled log. How it is scored in process is decided by a spike at the start of milestone 8 between two options: the `lightgbm3` binding of the C library (MIT), or our own small evaluator of the exported text model (trees of thresholds and leaf values, about 200 lines). `bosk` is dropped: the dependency spike A1 found it downloads a DLL at build time and needs libclang (ADR-52). Whichever wins must match the LightGBM CLI's `predict` output on 10,000 rows to 1e-6 before any model ships.
- **Predicted events (the maintainers' ruling, as amended in DECISIONS Revision 27):** rewarded are completion, rewatch (watch time over the video's duration), share, comment and save; penalised are fast skip (a reel dwell under 1 s) and not interested. Follow from a post and report are not predicted: the log stores neither, because neither carries a request id (section 4.8.2). Ranking reads follows from the graph tables (`viewer_follows_author`) and drops hidden and reported posts from their own tables, as every mode does. Save has no feature in the first public version (PRD section 9), so its weight stays 0 until a save feature exists.
- **Value model.** `score = sum(w_e * p_e)`, with one weight per event above in `[rank.value_model]` of the configuration file, positive for the rewarded and negative for the penalised, published on the terms page (DSA Article 27 style wording). Twitter's [published weights](https://github.com/twitter/the-algorithm-ml/blob/main/projects/home/recap/README.md) show how far such values can differ (reply 13.5, report minus 369); the values are set by the maintainers in configuration.
- **Final rerank:** no two consecutive items from one author.
- **Gate:** section 4.8.4 on both the public datasets and our own logs. `ranked` stays one choice next to the non-profiled modes, never a replacement for them.
- **Wiring.** The model is read from `rank.model_dir` once at start, refused when its oldest file is `rank.records_days` old or more, and no longer used once that age is reached while the server runs, the weights from `[rank.value_model]`, and ranked requests are ordered as section 4.7.3 describes, with the plain feed as the answer to any failure. `rank.enabled` is false by default and was not turned on: no gate on our own logs has been run (DECISIONS Revisions 73 and 82).

### 4.9 Media pipeline

#### 4.9.1 Upload

1. `POST /uploads` checks the purpose, the declared size against the cap, the content type, the rate limit, the quotas, and that the storage filesystem has at least `media.min_free_disk_percent` (5) free (else 503 `unavailable`; THREAT-MODEL T13). It then adds the declared size to `user_storage.day_bytes` (resetting the day at a new UTC date) and creates an `uploads` row and an empty `staging/{id}.part`, all in one transaction.
2. `PUT /uploads/{id}` with `Upload-Offset` equal to the current received size appends the body. It streams to disk with a running SHA-256 of the original (media purposes) or the blob key HMAC (ciphertext purposes), and stops with 413 at the declared size. A mismatched offset answers 409 `offset_mismatch` with `extra.offset` and the `Upload-Offset` header set to the current received size, so the client resumes from there.
3. `POST /uploads/{id}/complete` answers a finished upload with its earlier answer; otherwise it marks the upload busy before it hashes, so a second complete or a `PUT` of the same upload answers 409 at once and each upload is hashed at most once at a time (`sn_upload_hash_duration_us` counts the hashes). It then checks the size.
   - Media purposes: it keeps the SHA-256 on the upload row, so a repeated complete of the same bytes reads it back instead of hashing again; every complete, ciphertext ones too, locks the user's row first in its transaction (`FOR NO KEY UPDATE`, the first lock of the main lock order, as `Media::purge_user` takes it, and weak enough that a new upload's foreign key check does not wait on it) and answers 404 when the user is gone or pending deletion; it checks `blocked_hashes` (R45, an exact match of the uploaded bytes' SHA-256: a one byte change passes, a perceptual match is a later milestone), refuses with 429 when the user already has `media.max_open_media_per_user` (10) assets in states uploaded or processing, creates a `media_assets` row in state `uploaded`, and enqueues `media.process_image` or `media.process_video` (dedup key `media:<id>`, owner the user) in the same transaction. Answers 202.
   - Ciphertext purposes: it computes the blob key, then in one transaction raises the `blobs` row (insert with refcount 1, or refcount + 1 on conflict), runs `put_file`, adds the size to `user_storage.total_bytes` and records the blob on the upload. Answers 201. The blob must be claimed within 24 hours by `POST /attachments`, `PUT /devices/{id}/history` or `PUT /me/backup` (each calls `Media::claim_ciphertext`); otherwise `upload.gc` releases it.

The client normalises photos before upload: decode in the browser, apply orientation, and re-encode as JPEG of at most 4,096 px on the long side at quality 0.9 (design choice). This removes HEIC handling from the server and shrinks uploads. The server does not trust it and re-encodes everything (R20).

How the web client normalises:

- Transparency is painted onto white, as the server composites alpha onto white (section 4.9.3).
- An animated WebP or PNG becomes its first frame.
- Colours are converted to sRGB by the browser's own colour management while decoding; the original profile is dropped. Chromium's JPEG encoder writes its own sRGB profile.
- No other metadata is kept: the JPEG is encoded from pixels, so no Exif, GPS position, maker note, comment or XMP packet leaves the device.
- HEIC and HEIF are accepted only where the browser decodes them. The ftyp box's major and compatible brands decide: a HEVC brand is HEIC, an AVIF brand is refused, and the bare `mif1` or `msf1` brands leave the decision to the browser's decoder.
- Decoding, scaling and encoding run in a same origin module worker, which the content security policy allows through `script-src 'self'` (section 4.6). A worker silent for 30 s is stopped and the page does the work once.
- A file cut short is refused before decoding. A JPEG's segments are walked by their lengths, so an Exif thumbnail inside APP1 is skipped, and each scan's data is read to the next marker, with FF 00 stuffing and the restart markers FF D0 to FF D7 counted as data; the walk must reach an end of image marker after the last scan. A PNG's chunks are walked by their lengths from the signature to a chunk of type IEND with length 0; a length running past the file means the file was cut, and a file of more than 100,000 chunks is refused. A WebP's RIFF size, read from its fixed place in the header, must fit inside the file, and its chunks, walked by their lengths, must each end within that size with an image chunk among them, so a cut file whose RIFF size was rewritten to the cut length is refused too. Bytes after the end are tolerated in every format, as motion photos and some cameras append data there. The check runs in the worker, under its 30 s limit; where no worker answers, the page runs the same walk in slices of at most 1 MiB of examined bytes or 8 ms that yield to the event loop and stop when the generation is cancelled, so no task on the main thread exceeds 50 ms.

#### 4.9.2 States, settling and failure

```
uploaded --claim job--> processing --worker ok--> ready
                            |--deterministic failure--> failed           (no retry)
                            |--timeout or killed--> uploaded, retried once, then failed with code timeout
                            |--internal error--> uploaded, retried up to 8 times, then failed with code internal
                            \--output of FFmpeg's missing on disk--> uploaded, retried once, then failed with code internal
any state --post deleted, user purged, moderation remove, unattached for 24 h--> deleted
```

An output of FFmpeg's missing on disk (the poster, a rung's playlist, or an init or segment the playlist names, gone when the parent reads or copies it) uses the queue's retry once rule (`JobError::RetryOnce`), so it counts in the job's `timeouts` column like a timeout, and a timeout followed by a missing output fails at once. Transitions are compare-and-set on `(id, state)` plus the job's lease token, so a runner that lost its lease cannot move the asset. Settling is transactional (ADR-41). The transaction that moves an asset to `ready` or `failed` also enqueues `media.settled` with dedup key `settled:<media_id>` and payload `{"media_id":"<Id>"}`. When a job dies, `JobHandler::on_dead` does the same inside the transaction that marks the job dead. There is no other publishing job: `media.settled` is the only trigger that publishes a waiting post.

The `media.settled` handler (in `sn-social`) publishes every processing post whose media are now all `ready`, assigning `feed_id` at that moment, and marks failed any post with a `failed` medium. `POST /posts` locks the media rows `FOR UPDATE` through `Media::attach`. If all are ready, it publishes in its own transaction. Otherwise the settle transaction waits on the row lock until the post is committed, so the settle job always sees the post. Every publish takes the advisory lock (7006, 0) right before it mints the `feed_id` and holds it to its commit, so feed ids become visible in increasing order and a reader paging below a cursor never misses a post published later. A writer waits at most 500 ms for that lock (`SET LOCAL lock_timeout`, `PUBLISH_LOCK_WAIT`): a create then answers 503 with Retry-After 1 and keeps nothing, and a settle fails and its job retries. Before it takes a pool connection, a create whose media are all ready, and every settle, takes one of 4 places (`PUBLISH_SLOTS`, an in process semaphore) and keeps it to its commit, waiting at most 3 s for it and answering 503 with Retry-After 1 otherwise; so at most 4 connections of one process ever wait on the publish lock, and the rest of the pool stays with the reads. The bound is per process: N `snd serve` processes sharing a database hold at most 4 N waiting connections between them. Known limit (maintainers' ruling, revision 22): a place is held as long as its transaction lasts, and no timeout cancels a write whose commit may already be on the wire. The only stall inside the transaction in the code is the id generator, which waits up to 1 s when the clock steps back. In the gate's forced case of 4 creates stalled inside their transactions, the places stayed taken 35 s: other publishers answered 503 with Retry-After 1 at about 3 s, a `media.settled` job and a `posts.sweep` run returned Retryable at about 3 s, reads stayed at 200 (worst 18.3 ms), and the 4 stalled creates answered 500 once the stall ended, since the 30 s idle in transaction timeout had ended their sessions. Everything a publish reads besides its own rows (the author, the counter row) comes before the lock. A settle locks every post row it may change in id order first, then fails, then publishes under one take of the lock. No in-memory hook takes part, so a crash at any point leaves either a job to run or nothing to do.

A post fails for a server side cause when every medium that failed it failed with code `timeout`, `killed` or `internal` and none of its media is still waiting (`uploaded` or `processing`); it is marked `failed_by_server`, which the 30 posts rule skips (section 4.12). A missing or released medium is the user's cause. The mark depends on all of the post's media, not on their order: each settle also sets it again on the failed posts that hold its medium. Until the last medium settles the post counts toward the 30 posts rule, so a post failed by a timeout while a sibling still processes does not open room for another.

`posts.sweep` (in `sn-social`, every 10 minutes) is the way out when a `media.settled` job died or never came: for each post still in state 0 and older than 10 minutes, oldest first and at most 1,000 a run, through `posts_processing`, it reruns the idempotent settle of the post's first medium; a post older than 24 hours (maintainers' ruling) is failed instead, as a server side failure, once. A run stops at its first Unavailable settle (the publish lock stayed taken) and the job retries it. It counts `sn_social_posts_swept_total{outcome="settled"|"stranded"}`.

Per user limits (design choices): at most `media.max_running_media_jobs_per_user` (2) media jobs run at once per user, images and videos together, and of them at most one video job, enforced by `JobQueue::claim(.., per_owner)`, which counts every running job with that `owner_id` (only media jobs set one) of any kind, so a running image also holds a video back until it ends. That limit only affects the same user: another user's jobs are counted against their own cap, never this one. At most 10 assets are open per user (section 4.9.1). At the shipped `media.video_workers` (2), one user's slow uploads cannot occupy every video worker: one user holds at most one (`one_user_cannot_hold_every_video_worker`). A failed video job waits at least 30 s before it runs again, whatever the queue's backoff says (`JobHandler::min_retry_delay`, zero for every other kind), so another user's video queued meanwhile starts first (`retried_video_waits_behind_another_user`). A job whose task is dropped before it ends (an abort at shutdown, a lost lease) removes its work folder and fails its job as retryable at once, so the user's running slot is free before the lease ends.

Content blocked while its job runs ends released, never ready: the store transaction checks `blocked_hashes` again after it locks the asset, and releases the asset and enqueues `media.settled` instead of storing it.

#### 4.9.3 Images

The job copies the staging file into `work/{job_id}-{lease_token}/in/input`. `worker::run_image` refuses any other path shape (absolute and normal paths only, no `.` or `..`, no UNC, device or verbatim prefix, the input inside `in` and the output folder `out` of one job folder), then spawns `snd media-worker <confinement arguments>` (section 4.9.5), which confines itself before it reads its request: read on `work/{job_id}/in`, read and write on `work/{job_id}/out`, `RLIMIT_AS` = `media.worker_memory_limit_bytes` (512 MiB), `RLIMIT_CPU` = the larger of `media.worker_cpu_seconds` and the wall timeout plus 5 s (35 s), so a spinning child ends as `timeout` rather than `killed`, `RLIMIT_FSIZE` = 64 MiB, `RLIMIT_NOFILE` = 32, `RLIMIT_CORE` = 0 and `RLIMIT_NPROC` = 0. The parent kills the child after 30 s wall time.

In the child:

1. Read the header, and refuse anything other than JPEG, PNG or WebP (`unsupported_format`). Animated WebP is refused; an animated PNG gives its first frame.
2. Refuse more than `media.max_image_pixels` (50 megapixels) before decoding pixels (`too_many_pixels`).
3. Refuse, also with `too_many_pixels` and before decoding, an image whose decoding would need more than 80 percent of `max_memory_bytes`. The request carries `media.worker_memory_limit_bytes`, and `run_image` refuses a request whose value differs from the configuration, which also sets the child's `RLIMIT_AS`. The estimate, from the header and the requested widths, counts every buffer of a full or rendition size that `process_image` holds, plus 32 MiB for the process itself and the small buffers (the resizer's coefficients, the encoder's blocks, the decoders' rows). Two phases, the input freed between: decode (twice the input, the worker's copy and the JPEG decoder's or PNG's essential chunks; the decoded buffer, `total_bytes()`; the decoder's own working memory, 6 bytes per pixel for a progressive JPEG, 1 for a baseline JPEG, 4 for WebP, 0 for PNG), then renditions (the decoded buffer, packed in place and alive to the end, plus the most one rendition holds at once: the resized picture at 1 byte per pixel for grey or 3 for colour, with either the resizer's scratch image, the source width times the target height in the stored orientation, when both sides change, or the RGB output of the turn and the grey expansion; the thumbnail adds its RGBA copy). The same budget is the `image` crate's `max_alloc` limit. A 7071 x 7071 RGBA PNG at 16 bits, legal under the pixel cap, is refused; a 6618 x 6618 RGB PNG at 16 bits is accepted with an estimate of 306 MiB. The 80 percent rule is checked by `cargo test --release -p sn-media --test peak -- --ignored --nocapture`, which searches the largest accepted picture of every decode path (PNG grey, grey with alpha, RGB and RGBA at 8 and 16 bits, palette, interlaced, APNG; JPEG 4:2:0, 4:4:4 and grey; WebP lossy and lossless) in square, 1:8 and 8:1 shapes, serves each in the worker and fails when the child's peak passes 80 percent of the limit. On the development machine the largest peak was 382 MiB of commit, 75 percent (an interlaced RGBA PNG at 16 bits, 19102 x 2388).
4. Decode with `image` 0.25.10 (formats `jpeg`, `png`, `webp` only, default features off). The Exif orientation, which the crate reads but does not apply, is applied to each rendition, never to the full picture. A PNG reaches the decoder with only its `IHDR`, `PLTE`, `tRNS`, `IDAT`, `eXIf` and `IEND` chunks, so a compressed ICC profile or text chunk is never inflated. A JPEG without its end of image marker is `corrupt`, because the decoder fills missing data.
5. Pack the decoded samples to 8 bits in place, at the front of the decoder's own buffer, so no second full size buffer exists: grey keeps one byte per pixel, colour three, and alpha is composited onto white. ICC profiles are not applied: colours of wide gamut pictures shift slightly (a stated limit).
6. Resize with `fast_image_resize` 6.2.0 Lanczos3 to widths 1080, 640 and 320, never upscaling, straight from the packed buffer, with a fresh resizer for each rendition so its scratch image is freed with it.
7. Encode JPEG at quality 82, and compute the ThumbHash from a 100 px version with `thumbhash` 0.1.0. The encoder writes only its own JFIF header, so no metadata of the upload reaches a rendition.

While the child runs, the parent watches `out` every 200 ms and at the end, failing closed: it counts every entry by its path with `symlink_metadata` at its apparent size, so a file still open is seen as it grows; more than 16 entries or 256 MiB kills the child with `too_large` ("output quota"), a permanent code; a link, junction or reparse point, a folder (the image worker may make none) or any other error reading the folder kills it with `internal`, retried, so a scan that fails never passes and never fails a job for good. While the child runs, an entry listed a moment ago that is gone when its metadata is read (the child renamed or removed it) is skipped; the scan after the exit skips nothing, and any error there fails the job with `internal`. It then checks the reply on a blocking thread before the deadline: each output under the requested plain name, opened through the safe access path of section 4.9.5, of the reported size and of the reported dimensions by its JPEG header.

The parent hashes each output into a blob key. In one transaction it raises each blob row (the lock order of section 4.6), runs `put_file`, writes `media_files`, `byte_size` and `user_storage.total_bytes`, moves the asset to `ready` and enqueues `media.settled`, and commits; the files are in place before the commit.

Rejected alternative: decode in the server process with `spawn_blocking`. It is simpler, but a decoder bug would then run with the server's memory, sockets and database pool.

#### 4.9.4 Video

1. `video::probe` runs `ffprobe -v error -print_format json -show_format -show_streams -protocol_whitelist file -format_whitelist mov,mp4,m4a,3gp,3g2,mj2,matroska,webm <input>` through the launcher (section 4.9.5) with read on `in`, write only on an empty folder of its own (`work/{job_id}/probe`), `RLIMIT_AS` 1 GiB, `RLIMIT_CPU` 35, `RLIMIT_FSIZE` 1 MiB, `RLIMIT_NOFILE` 64, `RLIMIT_CORE` 0 and a 30 s timeout. The format whitelist makes FFmpeg itself refuse a playlist, a concat script or an image sequence, even renamed, before it opens anything they name. FFmpeg children get no `RLIMIT_NPROC`, because Linux counts their threads against it; their filter refuses new processes instead.
   A second ffprobe under the same sandbox, limits and timeout scans the packets of every video stream over the first 62 s (`-select_streams v -show_entries packet=stream_index,pts_time,duration_time -of csv=p=0 -read_intervals %+62`). The probe chooses one video stream: of those without the `attached_pic` disposition, the one whose scanned packets last longest, the first of equal ones, else the first without that disposition; a cover stored as a plain track lasts a frame or two, and Matroska reports no frame count to tell it by. It also chooses the first audio stream; every later run maps those two stream indexes and no other. The duration is the container's, else that video stream's; when neither has one (a browser's MediaRecorder WebM, a piped Matroska), the span from the chosen stream's first packet to the end of its last is the duration; when that finds none either, the duration stays unknown, which is no fault, since the run cuts its output. The frame rate is the larger of the stream's `avg_frame_rate` and the measured rate: the most of the chosen stream's packets that any one second window holds among those before the cut (60 s from the file's start), less one, less 2 frames a second of tolerance for rounded timestamps. `r_frame_rate` is never read, since without an average ffprobe reports the timebase there (`1000/1` for a recorder's WebM). With fewer than two packets before the cut nothing is measured and the header's average stands.
2. `video::check` is the single place where video limits live. In order:
   - a `format_name` other than `mov,mp4,m4a,3gp,3g2,mj2` or `matroska,webm` fails with `bad_container`
   - no video stream fails with `no_video_stream`
   - more than 4 streams fails with `bad_container`
   - a known duration above `media.max_video_duration_ms` (60,000) plus 1,000 fails with `too_long`: up to 61,000 ms passes and is cut at 60 s, and an unknown duration passes; what is decoded counts, not what a header says
   - width or height above 4,096 fails with `too_large`, for the stored size and for the shown size (sample aspect ratio and rotation applied)
   - width or height under 2 fails with `too_small`
   - an average or measured frame rate above 120 frames per second fails with `frame_rate_too_high`
   - for `reel_video` only, a non-vertical result after rotation fails with `not_vertical`

   Any codec the whitelisted demuxers deliver and FFmpeg decodes is accepted for the one video stream and the one audio stream chosen in step 1; other streams are never read. All of these are deterministic failures. The client sees them as `MediaView.failure`, and on the post as state `failed`.
3. `video::ladder` picks rungs no larger than the source (ADR-36; [Apple's HLS authoring specification](https://developer.apple.com/documentation/http-live-streaming/hls-authoring-specification-for-apple-devices) recommends keyframes about every 2 s and segments about 6 s, and has no startup rule):

| Rung | Box (vertical) | Video | Audio |
|---|---|---|---|
| 720 | 720 x 1280 | H.264 High, 1,600 kbit/s | AAC 96 kbit/s |
| 480 | 480 x 854 | H.264 Main, 800 kbit/s | AAC 64 kbit/s |
| 360 | 360 x 640 | H.264 Main, 450 kbit/s | AAC 48 kbit/s |

   A rung exists when its box's short side is no larger than the source's shown short side. Each rung fits inside its box keeping the shown aspect ratio: the shown size is the stored width times the sample aspect ratio, swapped by a quarter turn; the bounding side is taken exactly, the other is rounded to the nearest even number, and both are clamped to the box and to the source, so nothing is stretched or upscaled (a 1080 x 1080 source gives 720 x 720, 480 x 480 and 360 x 360). Horizontal sources use the boxes turned. A source whose short side is under 360 px gets one rung `src` at its own shown size rounded down to even numbers, 450 kbit/s video and 48 kbit/s audio. A source without audio gets `audio_kbps` 0 on every rung. The bitrates are design choices, sized for the egress line of section 3.5. The master lists the variants 480 first, then 720, then 360 (`src` when it is the only one), pinned by `master_codecs_match_each_init`. The order serves Safari, which plays the first variant listed (not tested here); hls.js chooses its own first level (in the 3-D gate Chromium with hls.js started on 360), so the web player sets its start level to the 480 variant and then chooses by the page's rule (the 480 rung in reels and the 360 rung in the home feed, capped at 480 on screens narrower than 600 CSS pixels).
4. `video::transcode` runs one FFmpeg through the launcher, with:
   - a filter graph that splits the chosen video stream (`[0:<index>]`) into the rungs, each scaled to its computed size with square pixels, and the poster
   - `libx264 -pix_fmt yuv420p -preset veryfast` (design choice; Meta's pattern is a fast H.264 ladder for every upload first), so 4:4:4 and 10 bit sources encode
   - `-threads` min(4, cores) for decoding and encoding, and `MALLOC_ARENA_MAX=2` in the otherwise cleared environment; this machine measured 1.10 GiB of commit without `-threads` and 359 MiB with 4
   - `-map_metadata -1 -map_metadata:s -1 -map_chapters -1` and only the chosen video and audio mapped, so no title, comment, location, creation time, chapter, handler name, subtitle or data stream of the upload reaches a rendition; FFmpeg turns the pixels by the rotation, so renditions are upright with no display matrix
   - `-fpsmax 30`: renditions run at no more than 30 frames per second
   - `-force_key_frames "expr:gte(t,n_forced*2)"` and `-sc_threshold 0`, so keyframes fall every 2 s of presentation time whatever the frame rate
   - `-hls_time 6`, `-hls_playlist_type vod`, `-hls_segment_type fmp4` (CMAF segments with `EXT-X-MAP`) and `-hls_flags independent_segments`
   - every output cut at `media.max_video_duration_ms` (`-t 60.000`), so no input makes more than 60 s whatever its header says
   - one poster JPEG as a second output of the same run: the first decodable frame at or after 0.5 s, else the first frame, with square pixels and at most 1,080 px on its long edge (never larger than the shown size)
   - limits: `RLIMIT_AS` 2 GiB, `RLIMIT_CPU` the thread count times the wall timeout (3,600 s for 4 threads), `RLIMIT_FSIZE` = `media.max_video_bytes`, `RLIMIT_NOFILE` 64, `RLIMIT_CORE` 0, and 15 minutes wall time
   - an output quota on `out`, watched every 200 ms and at the end and failing closed as in section 4.9.3: an entry limit that follows `media.max_video_duration_ms` (the segments of the longest accepted clip in each of three rungs and their playlists, with headroom, never under 256 and never over 1,024, so ten minutes fit) and `media.max_video_bytes`, no folder but the rung folders `720`, `480`, `360` and `src` and nothing below them, with the fail codes of section 4.9.3

   A timeout or kill is retried once.

   `-threads` sets FFmpeg's decoder and encoder threads, not the cores the run uses: the review counted 106 threads and about 6 busy cores for one job. What bounds a job's CPU on Linux is the sandbox's limits (section 4.9.5), not this option.

   Golden argument list of `ffmpeg_args(input, out, probe, ladder of 720, 480 and 360, 60000, 4)` for a 1080 x 1920 source whose video is stream 0 and audio stream 1. Arguments are separated by spaces, one or more per line, except that the `-var_stream_map` value is one argument; the test `ffmpeg_args_golden` compares it exactly (paths are those passed in):

   ```
   -nostdin -hide_banner -loglevel error -protocol_whitelist file -format_whitelist mov,mp4,m4a,3gp,3g2,mj2,matroska,webm -threads 4 -i <input>
   -filter_complex [0:0]split=4[vp];scale=720:1280,setsar=1[o0];scale=480:854,setsar=1[o1];scale=360:640,setsar=1[o2];[vp]select='eq(n,0)+gte(t,0.5)*eq(selected_n,1)*lt(prev_selected_t,0.5)',scale=608:1080:threads=1,setsar=1[p]
   -map [o0] -map 0:1 -map [o1] -map 0:1 -map [o2] -map 0:1
   -map_metadata -1 -map_metadata:s -1 -map_chapters -1
   -c:v libx264 -pix_fmt yuv420p -threads 4 -preset veryfast -sc_threshold 0 -force_key_frames expr:gte(t,n_forced*2) -fpsmax 30
   -profile:v:0 high -b:v:0 1600k -maxrate:v:0 1760k -bufsize:v:0 3200k
   -profile:v:1 main -b:v:1 800k -maxrate:v:1 880k -bufsize:v:1 1600k
   -profile:v:2 main -b:v:2 450k -maxrate:v:2 495k -bufsize:v:2 900k
   -c:a aac -b:a:0 96k -b:a:1 64k -b:a:2 48k -ac 2
   -t 60.000 -f hls -hls_time 6 -hls_playlist_type vod -hls_segment_type fmp4 -hls_flags independent_segments
   -hls_fmp4_init_filename init.mp4 -hls_segment_filename <out>/%v/seg_%05d.m4s
   -var_stream_map v:0,a:0,name:720 v:1,a:1,name:480 v:2,a:2,name:360
   <out>/%v/index.m3u8
   -map [p] -map_metadata -1 -frames:v 2 -update 1 -threads 1 -q:v 3 <out>/poster.jpg
   ```

   Without an audio stream, the `-map 0:<audio>` arguments, the `-c:a` line and the `a:N,` parts of `-var_stream_map` are left out. When the probe's packet scan ends the chosen video stream before the cut (`video_end_ms`, the end of its last packet counted from the file's start), `-af atrim=end=<s.mmm>` follows `-ac 2`, so audio never outlasts the video: a 10 s video with 40 s of audio plays 10 s in every rung. A video stream that starts after the audio keeps the audio before it, shown over the video's first frame (a frozen lead-in), a stated limit. The poster output keeps the last of at most two selected frames (`-update 1`): the first frame, then the first at or after 0.5 s when there is one. The select passes those two frames and none after, so the poster branch scales two frames whatever the clip's length, and its scaler and JPEG encoder run one thread each. Measured on 2026-12-12 at 4,096 x 4,096 for 60 s (`-benchmark`, three runs each): peak memory 494 MiB without the poster output, 509 MiB with it (3 percent); before this change 687 MiB, and the review measured 23.0 s of wall time with the poster against 18.0 s without. FFmpeg writes no master playlist.

   `probe` and `transcode` refuse paths other than one job's normal `in` and `out` folders, like `run_image`. A failed FFmpeg run is classified from its exit and the first 64 KiB of its stderr (the rest is drained): exit 125 (the launcher refused) and `SIGSYS` (the killing filter) are `internal`; another signal is `killed`; `Format not on whitelist` (AVI, FLV, MPEG-TS, GIF and every other demuxer outside the list) is `bad_container`; `Operation not permitted` or `Function not implemented` (a call the allow list refused) is `internal`; `Invalid data found when processing input` and `moov atom not found` are `corrupt`; anything else is `internal`, retried, so a call the untested allow lists miss cannot fail a job for good. A run that exits cleanly without a poster or without a rung folder decoded no frame of the chosen stream, and a media playlist that breaks the rules of step 5 is this upload's output: both fail once as `corrupt`, final, never retried 8 times.
5. After FFmpeg exits, on a blocking thread before the deadline, the parent checks through `sandbox::open_child_output` that each rung folder is a real directory and the poster a regular file. It reads each media playlist bounded (1 MiB) and checked line by line (THREAT-MODEL section 9), listing no more segments than the longest accepted clip makes at 6 s each plus 4 (never under 64); a playlist over that is a `too_large` and never a `corrupt`, rewrites it so that segment and init URIs are blob URLs, and stores segments, init files and playlists as blobs. It writes the master itself, never reading FFmpeg's: one `#EXT-X-STREAM-INF:BANDWIDTH=<b>,RESOLUTION=<w>x<h>,CODECS="<codecs>"` per rung in the order of step 3, where BANDWIDTH is the rung's peak rate in bit/s, rounded up, as RFC 8216 section 4.3.4.2 defines it, the highest rate over any contiguous run of its segments lasting 0.5 to 1.5 target durations (`#EXT-X-TARGETDURATION`), so a short last segment counts with its neighbour, never alone and never left out, or the rate of all its segments together when no run qualifies; CODECS is read from the rung's init segment (`avc1.` and the `avcC` box's profile, compatibility and level bytes; `mp4a.` with the `esds` box's object type and audio object type when there is audio, `mp4a.40.2` for this ladder's AAC LC), as RFC 8216 recommends and [Apple's HLS authoring specification](https://developer.apple.com/documentation/http-live-streaming/hls-authoring-specification-for-apple-devices) requires; the playlist URI is the rung playlist's blob URL. The asset's `duration_ms` is what the first rung's playlist plays (the sum of its `#EXTINF` lengths), never a header's, and at most `media.max_video_duration_ms`, since the rounded lengths of a clip cut at 60 s can sum a few milliseconds past it (the review saw 60,006). It writes `media_files`, moves the asset to `ready` and enqueues `media.settled`. Posters get a ThumbHash through the image worker.

FFmpeg is LGPL, but `libx264` makes a build GPL. We run the system `ffmpeg` binary as a separate program and do not distribute it. Our own code is AGPL-3.0, and calling a separate program does not combine the licences. H.264 patent licensing for a service that may earn money is a question for counsel. AV1 stays available behind `media.av1_enabled` (false at launch), using `libsvtav1`, which is BSD-3-Clause Clear plus the AOM patent licence.

#### 4.9.5 Sandbox

The sandbox has never run on Linux. It is not proven until the Linux CI run shows these tests green: `sandbox_prepare_before_spawn`, `sandbox_denies`, `worker_limits`, `worker_rlimits`, `ffmpeg_runs_sandboxed`, `ffmpeg_no_network`, `child_inherits_only_standard_streams`, `seccomp_log_mode_prints_denied_calls` (which prints the calls the allow lists still refuse), and the Linux unit tests `host_table_matches_libc` and `every_filter_compiles_here`.

Every child confines itself through safe APIs, then, when the program to run is another binary, replaces itself with it through `CommandExt::exec` (ADR-58). No code runs between `fork` and `exec`, and the workspace keeps `unsafe_code = "forbid"`. The image worker (`snd media-worker <confinement arguments>`) confines itself before it reads its request. FFmpeg and ffprobe are started as `snd confine <confinement arguments> -- <program> <args>`: the launcher confines itself and execs the program. Worker and launcher are the current executable: env `SN_MEDIA_WORKER_BIN` names another program only when the weak sandbox is allowed (the tests point it at their harness binary), so production never runs a program its environment names. The spec travels in arguments, never in the program's environment, which the parent clears but for `MALLOC_ARENA_MAX=2`; the working directory is `work/{job_id}`. The child inherits only stdin, stdout and stderr of what the server opens: this rests on close on exec flags, which Rust's standard library sets on every descriptor it opens; a descriptor the server itself inherited without the flag would pass on.

Confinement binds the calling thread (Landlock) or every thread (the filters, loaded with `TSYNC`). A process with more than one thread (more than one entry in `/proc/self/task`) refuses to confine itself, so `snd media-worker`, `snd confine` and `snd confine-probe` run before any runtime or thread starts.

`sandbox::confine_self` applies, in order:

1. the resource limits of sections 4.9.3 and 4.9.4 through `rustix::process::setrlimit`, soft and hard alike, never above the inherited hard limit, with `RLIMIT_CORE` 0. `RLIMIT_NPROC` is 0 for the image worker only. Per `man 2 setrlimit`, it limits the number of extant processes (threads, on Linux) of the real user ID of the calling process and is checked when that process calls `fork` or `clone`, so it stops the worker from starting anything without affecting the server or other children; FFmpeg's threads count against the same per user total, so FFmpeg gets none.
2. a Landlock ruleset through the `landlock` crate, best effort: filesystem rights asked at ABI 6, the TCP bind and connect rights where the kernel has ABI 4, and the abstract unix socket and signal scopes where it has ABI 6, restricted with `no_new_privs`. The image worker gets read on `in` and read and write on `out`, nothing executable. The launcher gets read on `/usr`, `/lib`, `/lib64` and `/etc/ld.so.cache`, read and execute on the program and its ELF interpreter (read from `PT_INTERP`), read on `in` and read and write on its write folder. Every other path is denied, which covers `/var/lib/snd/blob_key.secret`, `/etc/snd`, `/run/postgresql` and the rest of `storage.root`.
3. seccomp filters through `seccompiler`, loaded on every thread (ADR-59): a guard that kills the process on another architecture and on any call number at or above `0x40000000` (the x32 ABI); a filter that kills on `ptrace`, `bpf`, `io_uring_setup`, `io_uring_enter`, `io_uring_register`, `unshare`, `setns`, `mount`, `umount2`, `pivot_root`, `chroot`, `kexec_load`, `init_module`, `finit_module`, `delete_module`, `process_vm_readv`, `process_vm_writev`, `userfaultfd`, `perf_event_open`, `keyctl`, `add_key`, `request_key` and `open_by_handle_at`; for the launcher, `ENOSYS` for `clone3` (its flags sit behind a pointer seccomp cannot read, so libc falls back to `clone`); and last an allow list with a default of `EPERM`. Calls that take a command or flags are filtered on it: `fcntl` only for `F_GETFD`, `F_SETFD`, `F_GETFL`, `F_DUPFD_CLOEXEC` and `F_SETFL` without `O_ASYNC` (so never `F_SETOWN`, `F_SETOWN_EX`, `F_SETSIG`, `F_SETLEASE` or `F_NOTIFY`); `madvise` only for the advice glibc uses (`MADV_NORMAL`, `RANDOM`, `SEQUENTIAL`, `WILLNEED`, `DONTNEED`, `FREE`, `HUGEPAGE`, `NOHUGEPAGE`); `openat` never with `O_TMPFILE`. The image worker's list is file input and output, memory without `PROT_EXEC` in `mmap` and `mprotect` (it confines itself after Rust's runtime started, so it needs no new executable mapping), signals, time, `getrandom`, exit and `mkdir` on x86_64 (glibc's `mkdir` makes that call, `mkdirat` elsewhere; Landlock limits it to the job's `out` folder), with no `clone`, `clone3`, `execve`, `ioctl` or `prctl`. The launcher's list adds what the dynamic loader, glibc threads and FFmpeg use: `clone` only with `CLONE_THREAD`, one `execve`, `ioctl` only for `TCGETS`, `TIOCGWINSZ`, `FIONREAD`, `FIONBIO` and `FIOCLEX`, `prctl` only for `PR_SET_NAME` and `PR_GET_NAME`, `mmap` and `mprotect` with `PROT_EXEC` (the loader maps the program's libraries after the exec, under the filter), scheduling, `pwrite64`, `ftruncate`, `renameat`, `renameat2`, `unlinkat` and the like. `kill` and `tgkill` are allowed only toward the process's own pid; `pidfd_send_signal` is refused; with `fcntl` filtered, nothing else lets a confined process aim a signal at another, so signals go only to itself; Landlock's signal scope adds the same where the kernel has ABI 6. `prlimit64` may read limits, never set them; `setrlimit` is refused. The tables cover x86_64 and aarch64; arm64 has `renameat`, `getrlimit` and `setrlimit`, which the libc crate's table lacks, and the table carries them. Sockets are refused by the allow list, and io_uring, which can open sockets and files without those calls, kills. The lists were written from the libc, Rust standard library and FFmpeg sources and the published container default profiles, and have not run: the first Linux run tunes them with the diagnostic mode below.

The level is what the confined process found it applied: `Full` only when the limits, `no_new_privs`, the Landlock filesystem rules at ABI 3 or later (below ABI 3 truncation is not restricted) and the filters in their refusing mode all applied. A layer the kernel cannot apply (no Landlock, no seccomp, a failing `setrlimit`) makes the level `Weak` with the reason in the detail; it is not an error. `sandbox::level()` runs `snd confine-probe` once, with a 5 s timeout, and reads that report; the parent never assumes it. Below `Full` with `media.allow_weak_sandbox = false`, the worker answers `internal` before reading its request and the launcher exits 125 before the program runs; `snd serve` refuses media and reports `video_enabled: false`. Production requires a kernel with Landlock ABI 3 or later, that is Linux 6.2 or later.

Diagnostic mode: when the weak sandbox is allowed and the parent's environment has `SN_SECCOMP_LOG_DENIED=1`, the allow list's default becomes `SECCOMP_RET_LOG`: calls outside the lists are logged by the kernel and succeed, and the level is `Weak`. It never applies with `allow_weak_sandbox = false`, so never in production.

What is not guaranteed. The execute right is not a boundary: the ELF interpreter executes any readable ELF file, so what binds a second program is that it inherits the domain, the filters and the limits. The launcher's program may map executable memory and exec again within Landlock's execute rights. FFmpeg and ffprobe may start threads. Landlock below ABI 4 does not restrict TCP, and below ABI 6 it does not scope abstract unix sockets or signals; the allow list refuses `socket` in every case. Windows (development only) has no confinement at all. Landlock does not restrict metadata: a confined child can stat, test access to and read link targets of paths outside its rules, learning names, sizes and times but not contents.

Every reader of a tree a confined child wrote (this crate's checks, and the upload step that stores rung playlists and segments) opens files through `sandbox::open_child_output`, after the child has exited, so nothing changes the folders between the checks and the open: the relative path has plain components only; each intermediate component is checked with `symlink_metadata` to be a real directory, not a link, junction or reparse point; the final name must be a regular file, not a link or reparse point, with one name on unix, writable, under a size cap; it is opened without following (`O_NOFOLLOW` and `O_NONBLOCK` on Linux, `FILE_FLAG_OPEN_REPARSE_POINT` on Windows) and the open file is checked again (on unix the same device and inode). Reads are bounded, the parent never writes through an existing name (a new file under a name it chose with `create_new`, then a rename over the old name), and the work runs on a blocking thread before the job's deadline. The quota scan never descends through a link. std reads the link count on Windows only through an unstable interface and the workspace forbids unsafe code, so on Windows a hard link planted in a child written tree is not detected. Windows is a development target only: `sandbox::level()` is `Weak` on every target but Linux, so Windows has no control against a hard linked output, and production configuration refuses a weak sandbox.

On Windows there is no Landlock, no seccomp and no rlimit. Children run with the developer's rights, `sandbox::level()` is `Weak`, `deploy/dev.toml` sets `allow_weak_sandbox = true`, and the worker tests print "SANDBOX WEAK: development only". Production refuses that setting at start when the target OS is Linux and `environment` is `production` (section 4.13 validation).

#### 4.9.6 Playback

Native HLS is used where `video.canPlayType('application/vnd.apple.mpegurl')` is non-empty (Safari, and Chrome from 142), and `hls.js` elsewhere (Firefox, Edge). On iPhone only native HLS is used, never MSE. Reels preload the next two items into the browser's HTTP cache, the adjacent preload pattern: the poster and the master playlist where the browser plays HLS itself, and the first requests hls.js makes (master, start rung playlist, init file, first segment) where hls.js plays; nothing under Save-Data or reduced data (DECISIONS Revision 31). The service worker never caches media.

### 4.10 Chat protocol

#### 4.10.1 Roles and what the server sees

- The server is the MLS Delivery Service. It authorises, orders, stores and forwards, and it never holds group secrets.
- The authentication of devices does not rest on the server. Every device is vouched for by a certificate signed by the user's identity key, a key the server never holds in the clear (section 4.10.2).
- Each device is an MLS client with one Ed25519 signature key. Its MLS credential is a BasicCredential whose identity bytes are `<user_id>:<device_id>` in ASCII decimal.
- Ciphersuite 0x0001, `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519` (design choice; RFC 9420's mandatory suite per its section 17.1, which the research did not re-read).
- OpenMLS =0.9.2 with openmls_rust_crypto =0.6.0 and openmls_basic_credential =0.6.0. Group configuration: `PURE_CIPHERTEXT` wire format policy, the ratchet tree extension in Welcome messages, `max_past_epochs = 2`, sender ratchet out of order tolerance 16 and maximum forward distance 1,000 (design choices).

Metadata the server sees, and keeps for the retention of each table:

- the members of each conversation, and the devices of each member
- the sender device of every message, its size, time, content type (application, proposal or commit) and epoch
- the declared adds and removes of every commit
- who added whom, accepts, declines, leaves and removals
- read progress (`acked_seq`)
- attachment, history archive and backup sizes and upload times
- presence and typing signals in memory
- client IP addresses, in memory only, while a connection lasts

A group's name is not on that list. The server has no field, table or route for it: the name travels only inside an MLS application message (section 4.10.7, 4.10.11), so the server sees a sealed message of the usual kind, size, time and sender device and cannot tell a rename from any other message, which is how Signal treats a group title.

`PURE_CIPHERTEXT` hides the contents and the proposal types of handshakes, not who sent them.

#### 4.10.2 Identity key, device certificates and the recovery key

- **Identity key at sign up (ADR-49).** The sign up page creates the identity with `generate_identity()`, a recovery key with `recovery_key_generate()`, and the escrow: AES-256-GCM of the 32 byte seed under `derive_key(recovery_key, escrow_salt, "sn identity v1")`, with a 12 byte zero nonce. This is safe because every new seed comes with a new recovery key, so an escrow key seals one seed; `escrow_salt` is also 16 random bytes drawn for each escrow, which `new_identity_escrow` does inside the crate. It sends them as `identity` in the sign up request, and the server writes the `identities` row in the same transaction as the user, so no user ever exists without an identity and no later request can set the first one. The recovery kit screen shows the recovery codes and the recovery key. The seed stays in the browser's local store, in IndexedDB, in a record keyed by the user id, encrypted with AES-GCM under a non-extractable key with the user id as the associated data, so a record decrypts only under its own id; another user signing up on the same browser gets a record of their own, and signing out keeps it. The seed crosses a JavaScript string once, in the JSON that `generate_identity` returns; the byte copies the page makes are zeroed after use, the string cannot be.
- **Device certificates.** A device registers its signature key with `POST /devices` and is `pending`. A holder of the seed signs `certificate_message(user_id, device_id, signature_key, issued_at_ms, expires_at_ms)` with a validity of at most `chat.certificate_days` (14) and uploads it with `PUT /devices/{id}/certificate`, naming the identity seq it used. The server verifies it under `identities.identity_key` at that seq and marks the device active. Only active devices with an unexpired certificate can upload key packages, connect with a device id, appear in a `Directory`, or be added to a conversation. Every active device renews its own certificate, from the session bound to it, when it has less than 7 days left, at app start and daily while open; certifying any other device, a new one being linked included, needs a step up on the certifying session (DECISIONS Revision 43). The first certificate of a pending device that the session is not bound to also needs a completed comparison (section 4.10.9, Revision 77 amended in review pass 1): a `link_sas` row of that device, made by the session's own bound device, with the reveal stored and not expired, else 403. The exceptions are the ones that need no comparison because the holder of the seed is the device itself or the certificate is only a renewal: a device certifying itself from the session bound to it (the first device of an account, the first device after a reset, a device that unlocked the seed with the recovery key), and the renewal of a device that is certified already. Pending devices not certified within 24 hours are deleted by `devices.gc`.
- **Who holds the seed.** Every active device of the user:
  - The sign up browser has it from sign up.
  - A device linked from another device receives it in the link archive (section 4.10.9).
  - A device on a new browser with no other device unlocks it with the recovery key: `GET /me/identity/escrow`, then `open_identity_escrow`.
- **Revocation rotates the identity (ADR-50).** Every active device held the seed, so a revoked device could still sign certificates. `DELETE /me/devices/{id}` therefore revokes the device at once and sets `identities.rotation_due`. The next active device of the user that comes online then:
  1. generates a new identity
  2. signs `rotation_message(user, seq + 1, new key)` with the old seed
  3. signs fresh certificates for every device that stays active
  4. generates a new recovery key and escrow, because the user's recovery key cannot be read back from a device, and shows the new recovery kit once
  5. calls `POST /me/identity/rotate`

  The web client keeps the old seed until the server accepted the new key and the new one in a record of its own until it is stored, and settles a change after any answer other than a 2xx by reading which identity the server holds: the new key means it landed, a move past the base it was aimed at to another key means it never can, and anything else keeps it to be sent again (DECISIONS Revision 46).

  The server checks the old key's signature and the seq, revokes any device left without a new certificate, and clears `rotation_due`. A rotation keeps `identities.reset_at`; only a reset sets it. The checks and the replacement run in one transaction under the lock order of section 4.4.3: user row, live session, identities row, the user's devices in ascending id order, the session's bound device active, signature, device writes, `replace_identity`, audit rows last. While `rotation_due` is set, member clients add no device of that user.

  Clients that see the rotation stop accepting certificates under the old key. A revoked device can be added only until its last certificate expires, at most 14 days, provided the server is honest about the identity directory. A revoked device still holds the old seed and can sign a rotation to a key of its own: a server that shows a client that rotation before the honest one makes that client pin the attacker's key until the user compares security codes. Revoking a device, setting `rotation_due` and ending every session bound to the device are one transaction, and the rotate route requires a step up from the session bound to an active device. THREAT-MODEL R-11 records this bound.
- **Pins.** Each device keeps a pin set: for every other user it has seen, the identity key and seq. `update_pins` replaces a pin without confirmation, listing it as rotated, when the new key comes with a rotation signature from the pinned key at seq + 1. Two different keys for one user in one call, a reset (as the server labels it, through `identity_reset_at`) or any other change are reported, and the pin stays until the user confirms the new security code. The pinned key served at another seq changes nothing, so the server cannot move a pin's seq without a signature, and a seq outside 1 to 2^32 is refused. A fork across two calls (one client shown one rotation, another client a different one) cannot be seen by either client alone; the security code comparison is the user's check against it. Pins travel with the identity seed in the link archive and inside every backup, both authenticated by their AES-GCM encryption (section 4.10.9). A new device therefore inherits its user's pins instead of trusting whatever key the server serves.
- **Member checks.** Before adding a device, `MlsClient::add_devices` and `readd_device` check in wasm, and return `Untrusted` on any failure:
  1. the target user's `Directory` has the pinned identity key (after `update_pins`) and `rotation_due` false
  2. the device's certificate verifies under that key and is valid now
  3. the key package's leaf signature key and credential match the device

  A device that receives a commit runs the same checks on every leaf the commit adds, inside `MlsClient::process` (section 4.10.4), with the directories, the pins and its own `now_ms`, and a device that joins runs them on every member leaf of the Welcome's tree inside `MlsClient::join`: one function serves all three, so the rules cannot drift. It has two levels. A leaf being added gets all three checks: on the adding side, in `process`, and at join every leaf the server's view names as added by the Welcome's commit (`added_devices`), the joiner's own always included. Every other leaf seen by a joiner gets them except that an expired certificate and `rotation_due` are tolerated, as the members already in the group tolerate them: the pin must still equal the directory's key, the certificate's signature must verify under it, and the leaf key and credential must match. The split at join comes from the server's view, so a member colluding with the server can present a device with a rotation due or an expired certificate as one already in the group, and a rejoin after a refused commit lets such a leaf through the lenient path (THREAT-MODEL 7.1). `process` checks the commit in the same call that stages it and merges it only when every check passed, so a commit that fails the checks is never applied; `join` keeps no group whose roster fails, and a missing directory or pin is a failure. Proposals from other members are refused and never stored, and commits holding any proposal kind other than Add, Remove and Update, external commits included, are refused. A commit whose UpdatePath gives the committer's leaf another credential or signature key is refused too, because OpenMLS 0.9.2 accepts both changes and no flow here makes them through a path: a new key is a new device. `now_ms` is the device clock, so a clock set back accepts an expired certificate; no skew bound is applied.
- **Identity reset (ADR-49).** When every device and the recovery key are lost, `POST /me/identity/reset` sets a new identity with `Accounts::step_up_for_reset`, aimed at the identity seq the client read and the user it was made for (DECISIONS Revision 46). That needs the password or a passkey step up within 10 minutes, and also either a session older than 24 hours (from its creation, whatever its token rotations) or one unused recovery code, which is consumed and audited before the reset itself and stays spent if the reset fails. All devices are revoked, the conversations get pending removals with reason 5, the user sees a new recovery kit, every device of the user receives the security event, and every contact sees "this user's identity was reset". History is lost, as the maintainers decided, and the app says so before the reset.
- **Stolen session** (cookie only: no device, no recovery key, no password, no passkey).
  - It can read and change profile data, post, follow, delete the user's posts, and revoke devices. A revocation forces a rotation, is audited, and shows on every device.
  - It cannot obtain the seed, because the escrow is useless without the recovery key. So it cannot certify a device, add one to any conversation, or read any message.
  - It cannot pass step up, so it cannot add a passkey, change the password, regenerate recovery codes, delete the user, or reset the identity.

  THREAT-MODEL section 7.3 records this.
- **Recovery code holder.** Someone with one recovery code and the username can set a new password through `/auth/recover`. That ends every other session, records a security event and shows the banner on the next request. With a second unused code, they can then pass `step_up_for_reset` with that password and reset the identity. They still cannot read past messages, and every contact is warned. Recovery codes must therefore be kept like the password (THREAT-MODEL 7.3).
- **Security code.** `MlsClient::security_code` reads the group's leaves for the two users. Each leaf's signature key must carry a certificate in the supplied directories that is valid now and chains to one identity key per user. It then computes `H = SHA-256(b"sn-code-v1" || min(user_id) be8 || identity_key(min) || max(user_id) be8 || identity_key(max))`. For `i` in 0 to 11, the 5 bytes `H[2i .. 2i+5]` read as a big-endian integer modulo 100,000, zero padded, give 60 digits in groups of five. The identity key of each of the two users, the calling client's own included, is that user's pin, which `security_code` takes as `pins_json` (a user without a pin is refused, and so is a directory that shows another key). The directories are only the source of the certificates. The client keeps no identity key of its own (the seed lives with the web app), so the web app pins its own identity key when it writes its seed and again at each rotation. It changes when an identity rotates or is reset, and the app says which of the two happened.

#### 4.10.3 Guarantee

The chat delivery service guarantees, per conversation:

- **Delivery:** each accepted handshake or application message is delivered **at least once** to every device that is in the conversation at the message's sequence number, provided the device fetches within `chat.message_retention_days` (30).
- **Order:** **totally per conversation**, by `seq`.
- **Dedup:** at send by the unique key **(conversation_id, sender_device_id, client_msg_id)** in `chat_messages`, and at receive by the client on **(conversation_id, seq)**.
- **Visibility:** **read-your-writes** for the sender (the 201 carries the seq), and **eventual** for other devices (push now, fetch from the ack point always).
- **Ambiguity:** on a send timeout the client reports **UNKNOWN** and retries with the same `client_msg_id`, which returns the original seq.

A device that does not fetch within 30 days is told the missed range (`gap` in `GET /messages`) and recovers through the rejoin flow (section 4.10.6). R35 promises exactly this.

Retention: a message row is deleted when every device in `conversation_devices` has `acked_seq >= seq`, or after 30 days, whichever comes first.

#### 4.10.4 Sending

`POST /conversations/{id}/messages` runs in one transaction:

1. **Check the caller.** `Devices::owned_active(caller, device_id)` must succeed, the device must be in `conversation_devices`, and the user must be an accepted or requested member. For a direct conversation, neither user may block the other (else 404).
2. **Check the bytes.** Decode the base64. Parse with `mls_header::parse`. Require wire format Private and `group_id` equal to the conversation's. Size caps by content type (ADR-42): application 64 KiB, proposal 64 KiB, commit `chat.max_commit_bytes` (512 KiB), Welcome `chat.max_welcome_bytes` (512 KiB), else 413.
3. **Lock.** `SELECT epoch, next_seq FROM conversations WHERE id = $1 FOR UPDATE`.
4. **Check the epoch.**
   - Commit or proposal: the header epoch must equal the current epoch, else 409 `epoch_conflict`.
   - Application: `current_epoch - 2 <= epoch <= current_epoch` is required. If `pending_removals` has rows for this conversation, refuse with 409 `removal_pending`, listing the device ids. The refused sender's client commits the removal (any member device may) and resends. No application message is accepted while a revoked, departed, declined or removed device is still a leaf (ADR-40).
5. **Dedup.** Insert into `chat_messages` with `seq = next_seq`. On a conflict of the unique key, return 200 with the existing seq and epoch.
6. **Commits.** Set `epoch = epoch + 1`.
   - At most `chat.max_adds_per_commit` (64) adds, and the `welcome` must be present. One rule covers every add, including the creator's own other devices: each declared add must be a row of `pending_device_adds` of this conversation whose claim is held by the sender's device and unexpired. Such rows are created only by `POST /conversations`, `POST /conversations/{conversation_id}/members` and `POST /conversations/{conversation_id}/reopen` (pre-claimed by the caller's device for 10 minutes), and by `DeviceChange::Certified` and rejoin (unclaimed, claimed for 60 s through the claim route). The server then inserts `conversation_devices (added_at_seq = seq + 1)` and a `chat_welcomes` row per added device, and deletes the matching `pending_device_adds`.
   - Each declared remove deletes the `conversation_devices` row and the matching `pending_removals`.
   - A device in both lists is a re-add.
7. **Finish.** Set `next_seq = next_seq + 1`, commit, then push `msg` (or `fetch`) and `welcome` frames to online devices.

The server cannot read a commit, so it trusts `declared` for routing only. Every receiving client fetches the directory of every declared add, then hands the commit, the declared lists, the directories, its pins and its clock to `process` in one call. `process` checks the commit's actual adds and removes against the declaration and every added leaf against the directories and pins, and merges the commit only when all pass. A declared add that no fetched directory of a pinned user lists is `Input`: nothing changed, and the client fetches what is missing and calls again. On any other refusal of a commit (`Untrusted` from the checks, `State` when OpenMLS refuses it, among others) the storage is as it was before the call, the group stays at its old epoch and an own pending commit stays pending; the client shows a security warning in the conversation, stops sending until the user acknowledges it, and requests a rejoin, since the device takes no later message of the group until it rejoins (section 4.10.6). The echo of the client's own message or last commit answers `own`, a commit that removes the device answers `evicted`, and a proposal is `NotAccepted`, never retried. A member who sends a commit the others cannot process, or lies in its declarations, stalls the group they already belong to and leaves the server's device table wrong until the admin reopens the group (section 4.10.6): every honest client refuses the commit and rejoins, a stale device may not claim, so nobody holds a valid state at the server's epoch and no re-add can be committed. The server cannot tell such a commit from a real one. When the admin is the one who lies, the other members can only leave. Only an accepted member's live leaf may send a commit; a requested member sends none.

#### 4.10.5 Key packages, creating conversations and adding devices

**Key packages.** Each active device keeps 100 one-time key packages and one last-resort key package on the server (design choice) and replenishes when `count` falls below 20. At upload, `parse_key_package_head` checks cipher suite 0x0001, a signature key equal to the device's, a credential identity equal to `<user_id>:<device_id>`, and a lifetime that holds now (its start may be up to 5 minutes ahead of the server's clock). Packages that fail are refused with one 422 body, and an upload with one failing package stores nothing. Only an active device with an unexpired certificate uploads, from the session bound to it (DECISIONS Revision 43), under the user's row lock; anything else answers 404. Caps: 4,096 bytes a package, 100 one-time packages an upload, 200 one-time packages a device (409 above it), one last-resort package a device. Upload and count spend the `device` rule (DECISIONS Revision 47).

`POST /users/{id}/key-packages/claim` takes one package per active device of the target with `Devices::take_key_package`. It is refused with 404 where `Graph::may_message(caller, target)` is `Denied`, and it spends two rules of `key_package_claim` before any lookup: the caller's, then the pair's (caller, target), 5 at once and then one an hour, so one account cannot empty one user's stock. The refusal is one path: the claim's transaction runs first a single statement that reads every input of `may_message` for every claim (target and caller active, a block either way, a follow either way, the target a minor, the caller new or restricted) and whether the target has a device to list (certified, not revoked, at the current seq of an existing identity, unexpired), and every refusal ends there with the same 404; the route applies `may_message`'s rule to that row itself. The same transaction then reads the directory and takes one package per listed device; each take checks the device is still live in its own statement, so no device row is locked: a revocation, rotation or reset never waits for a claim, and a claim that starts after one answered serves nothing of the revoked device. A revoked device's packages stay until `devices.gc` deletes the device and are never served. A claim of one's own user (for one's other devices) needs only the user active and leaves out the session's own device. A one-time package must outlive by a day the 60 days `devices.gc` keeps it, so a stored one-time package is deleted before its lifetime ends; the claim also reads each package's lifetime and never serves one that has ended. `devices.gc` deletes one-time packages minted more than 60 days ago, found by id through the primary key, and never deletes the last-resort package.

Duties of the clients (DECISIONS Revision 47). `MlsClient::add_devices` verifies each claimed package on its own: a device whose package fails verification is left out of the commit and the rest are committed, never the whole add aborted, so one device's bad upload costs only that device's adds. The client's upkeep replaces the last-resort package before its lifetime ends, and refills one-time packages when the server tells the device its stock fell below a low mark: the server reports the device's one-time count in an authenticated response the device already fetches on connecting (not `GET .../count`, so the `device` rule is not spent), and the device refills on that connection. Many accounts that each pass `may_message` can still empty a device's stock between its connections; until it refills, adds use its last-resort package (THREAT-MODEL T25).

**Create.** The creator:

1. claims packages for every invited user and for its own other active devices
2. verifies each against the returned `Directory` and its pins
3. creates the MLS group and commits the Adds, at most 64 per commit, with further commits for larger groups
4. calls `POST /conversations` with its `device_id` and the group id
5. sends each commit with `declared.adds` and the Welcome through `POST /messages`

For a direct conversation, `direct_key` makes a second creation for the same pair answer 409 with the existing conversation, so there is never a duplicate. Invited devices receive the Welcome and read its `WelcomeRow` from `GET /devices/{id}/welcomes`, fetch the conversation view for the members it lists and the directory of each, `join` it with the group id, the epoch, the roster device ids and the added device ids of the WelcomeRow (the view holds none of these, and its epoch is the current one, not the Welcome's), those directories, their pins and their clock, and fetch messages after `added_at_seq`. A Welcome for another group, at another epoch than its WelcomeRow's, with another roster, no newer than an epoch the device held, or whose members fail the checks of section 4.10.2 is `Untrusted` and keeps nothing; the device asks for it again through a rejoin. With an honest server this refuses a Welcome for a group a member built under the real group's id at another epoch or with another roster; one at the real epoch with the real roster still joins, and the device, which cannot read the real group's traffic (`State`), recovers through a rejoin at a later epoch.

**New device of an existing member.** On `DeviceChange::Certified`, `sn-chat` inserts `pending_device_adds` for every conversation of that user where the user is requested or accepted, and pushes `pending_add`. A member device:

1. calls `POST /conversations/{cid}/pending-adds/{device_id}/claim`, which gives it the add for 60 s and one key package plus the target's `Directory`
2. verifies the device as in section 4.10.2
3. commits the Add

Other member devices get 409 on the claim and wait. One add burns one key package. If the claim expires without a commit, the package is spent and the next claim takes another, which is accepted; a pending add takes at most 2 packages in its life (`pending_device_adds.claims`), a third claim answers 409 and takes nothing, and the add is recreated only by `chat.reconcile` once it is missing. The claim route refuses a conversation that is a blocked direct conversation, as a send does. Until the commit lands, the new device shows the waiting state (PRD section 6).

#### 4.10.6 Revocation, leaving, removal, decline and rejoin

- **Revoked device** (`DELETE /me/devices/{id}`, or an identity reset): the server stops delivery and refuses the device's sends at once. It inserts `pending_removals` (reason 1 or 5) for every conversation of the device and pushes `pending_removal`.
- **Leave:** the member becomes `left`, their devices stop receiving, and pending removals (reason 2) are inserted.
- **Reopen** (direct only, ADR-51): a direct conversation keeps its id for ever, and `direct_key` stays unique. After a leave or decline, either user reopens it with `POST /conversations/{id}/reopen`, giving a device and a new `group_id`. The server then:
  - replaces `group_id` and sets `epoch` to 0, keeping `next_seq`, so sequence numbers keep growing
  - deletes the conversation's `conversation_devices`, `pending_device_adds` and `pending_removals`
  - sets the reopener `accepted` and the other user by `may_message`
  - creates pending adds for both users' active devices, pre-claimed by the reopening device

  The reopening device has created the new MLS group, so this is an external re-add that starts a fresh epoch chain. Messages of the old group stay only on devices. Nothing is created twice.
- **Reopen of a group** (group reopen, the recovery of a wedged group): the admin of a group reopens it with the same route, from any live device of theirs, stale or not. Everyone else, a member who is not the admin included, gets the 404 of a conversation that does not exist. The server keeps the conversation id, the members, their states and `next_seq`, sets the new `group_id` and `epoch` 0, deletes every `conversation_devices`, `pending_device_adds` (and with them every claim), `pending_removals` and `chat_welcomes` row of the old group, makes the calling device the only leaf, and creates pending adds for every other device of every requested or accepted member, pre-claimed by the calling device for 10 minutes. It spends `conversation_create`. Members' clients learn of it through the `conversation` frame and the view (new group id, epoch 0), and are added by the admin's device as after a create.
- **Decline:** the member becomes `declined`, with pending removals (reason 4). The other user is not told, and their client sees only that the device left the group.
- **Remove** (group only): `POST /conversations/{id}/members/{user_id}/remove` by the conversation's `admin_user_id`, who is the creator. If the admin leaves or is purged, the earliest joined member still accepted becomes admin (succession, ADR-40). The member becomes `removed`, with pending removals (reason 3).

Any member device commits the Removes. Until it does, application messages are refused (section 4.10.4 step 4), so a removed party cannot receive a message sent after the removal was recorded.

Rejoin, for a device that missed a commit beyond `max_past_epochs`, was offline past retention, or cannot process the group for any other reason:

1. The device calls `POST /conversations/{id}/rejoin`.
2. The server sets `stale = true` on its `conversation_devices` row (delivery stops; the row stays, so that it exists exactly as long as the leaf is in the tree and every removal path still finds it), inserts `pending_device_adds` with `readd = true`, and pushes `pending_add` with `readd: true`. A pending add has `readd = true` whenever a `conversation_devices` row exists for its device, stale or not, and creating it deletes the pending removal the device has in that conversation, since the readd commit removes and adds in one step. The commit clears `stale` and sets the new `added_at_seq`.
3. A member device claims it and commits with `MlsClient::readd_device`, which removes the old leaf and adds a fresh key package in one commit. The declared lists carry the device id in both adds and removes.
4. The device reads the `WelcomeRow` of its Welcome (`GET /devices/{id}/welcomes`), fetches the conversation view for the members and the directory of every member, and joins from the Welcome with `MlsClient::join`, passing the group id, the epoch, the roster device ids and the added device ids of the WelcomeRow. The Welcome's epoch must be the WelcomeRow's and newer than any epoch the device held of the group; one that passes every check replaces the copy the device still holds, one that fails leaves that copy as it was. A member revoked on the server and still a leaf is absent from its directory, so the join is refused until the members commit its removal (step 4 of section 4.10.4 holds messages back until they do); the device then asks again. The device receives messages from the new `added_at_seq`.

A device that no longer wants a group's state (it left, was removed or declined) drops it with `MlsClient::forget_group`, which keeps every other group. A commit that removes the device itself makes `process` answer `evicted` and forget the group the same way. In both cases the client keeps the highest epoch it held, so no Welcome of that epoch or older joins again.

A browser that lost its storage has lost its keys. It is a new device: it registers, is certified through a link or the recovery key, and is added as a pending add, while the old device id is revoked from the device list.

#### 4.10.7 Message plaintext format (inside MLS application data, UTF-8 JSON)

```
{"v":1,"type":"text","id":"<32 hex client_msg_id>","ts":<unix ms>,"text":s}
{"v":1,"type":"attachment","id":"<32 hex>","ts":<unix ms>,"kind":"image"|"video"|"voice"|"file","blob":"<64 hex>.bin",
 "key":"<b64 32 bytes>","sha256":"<64 hex of ciphertext>","size":int,"mime":s,"name":s|null,
 "width":int|null,"height":int|null,"duration_ms":int|null,"thumbhash":"<b64>"|null}
{"v":1,"type":"meta","id":"<32 hex>","ts":<unix ms>,"title":s|null}
{"v":1,"type":"delete","id":"<32 hex>","ts":<unix ms>,"target":"<32 hex>"}
{"v":1,"type":"group.rename","id":"<32 hex>","ts":<unix ms>,"name":s|null}
{"v":1,"type":"group.name","id":"<32 hex>","ts":<unix ms>,"name":s,"at":int,"by":"<user id>"}
```

The last two carry a group's name (DECISIONS Revision 81, section 4.10.11). `group.rename` names the group, or takes the name away with `null`. `group.name` says the current name again after an add; `at` is the sequence number of the rename that set it and `by` the user who sent that rename. Both are checked by the receiver as the sender checked them: after bidi embedding, override, isolate and mark characters are removed and the ends are trimmed, a name is 1 to 64 graphemes (and at most 512 code points) with no control character, no line or paragraph separator and at least one visible character; a message that breaks that is shown as unsupported and changes nothing.

Unknown types are shown as "unsupported message" and kept.

What a chat attachment keeps of its source (web client, DECISIONS Revision 69). Every image of type JPEG, PNG, WebP, HEIC or HEIF that is picked, with the photo button or the file button alike, is decoded and encoded again from pixels alone before it is sealed, so no Exif, GPS position, maker note, comment or colour profile of the original leaves the device inside the ciphertext. The client cannot do that for a video, a GIF or an image of any other type, nor for a document: those go as picked and keep whatever they carry. Before a video, a GIF or an unsupported image is sent, the screen says so in one sentence ("This file keeps details such as where and on what device it was made, and this app cannot remove them.") and sends it only when the person chooses Send anyway. A document, a PDF for one, is sent as picked and not asked about: its own metadata (an author, a program, a time) is a known limit.

What a receiving page writes and what two tabs share (web client, DECISIONS Revision 69, amended in review passes 1 and 2). The module deletes a message's key as it reads it and a commit retires the epoch it was made in. A message is written to the log with its place, and then the MLS state is saved. A commit is processed, the state is saved, and then the record gets the epoch and the place. A page that dies between the two writes of a commit leaves the state ahead of the place: the commit comes again and the device finds its digest (SHA-256 of the message as delivered) in the list of applied commits, which is saved in the same value as the state, takes it as applied, and writes the epoch and the place with no rejoin; the epoch in the envelope is the server's word and decides nothing, and a commit whose digest is not in the list is processed and refused if that fails. Before it encrypts, and in each sync, a device compares the epoch its record says with its saved state and sends nothing from a state below it. Every change of the state, every ingest of one envelope and every send's checks and encrypt run under one Web Lock named for the user; no request waits on it without a limit (what an envelope needs from the network is fetched before the lock, the request to rejoin is made after it, and any other request made inside it ends after 30 seconds as a failure to retry), and a chat that closes does not wait for another tab's lock. A Welcome for a group the state already holds at that epoch or later is already joined and is not refused. A kept ciphertext is made again when the record's epoch is above the epoch it was made at. Where the browser has no Web Locks (`navigator.locks` missing) nothing is held, and two tabs rest on the applied commit check and on the versioned write of each log page; a message read by both tabs at once is then deduplicated on its plaintext id or its sequence number, and that case is covered by the same tests but proven only on the fake module. A failure of the store while an envelope is read is shown as the storage failure and the envelope is read again, never logged as unreadable. Known limits: the duplicate check looks at the last two log pages; the real sn-mls client is not run by the death and redelivery tests.

#### 4.10.8 Who may message whom

`Graph::may_message(from, to)` returns:

- **Denied**, answered as 404 by every route: either user blocks the other; or `to` is a minor and does not follow `from`; or the pair is not mutual and `from` is restricted or younger than 24 hours.
- **Accepted:** `from` and `to` follow each other.
- **Request:** every other case.

A direct conversation with permission Request makes `to` a `requested` member, which is a message request (ADR-30). Their devices receive the Welcome and the messages, and the client shows the request apart, with no read state, until accept or decline.

Group adds: each added user's state follows `may_message(adder, added)`. A user who is a minor can be in a group only if they follow every other member (`Graph::follows_all`). Adding any user to a group that contains a minor requires that the minor follows the added user. Otherwise `POST /conversations/{conversation_id}/members` answers 403. Every commit that declares adds is checked by the single rule of section 4.10.4 step 6.

#### 4.10.9 History transfer, backup and local storage

History transfer, with both devices signed in to the same user:

1. The new device B registers (pending), makes a key pair for this link that stays in its page, then shows a QR code `{"d":"<B device id>","g":"<b64 64 byte signature>","k":"<b64 B signature key>","o":"<origin>","p":"<b64 32 byte public key>","x":<expiry>}` (Revision 65, and Revision 67). `g` is B's Ed25519 signature, made with the device key behind `k`, over the label `sn link code v1`, `d`, `o`, `x` and `p`. The code holds no secret.
2. The existing device A scans it, checks that B is a pending device of the same user with the signature key `k`, and checks `g` under `k` over `d`, `o`, `x` and `p`; a code that fails is refused and nothing is sent. A signs B's certificate with the identity seed, and uploads it; the server refuses it unless the comparison below was completed (403) and while a rotation is due (409 `rotation_due`). When a rotation is due A rotates the chat key first, before it says hello, so the digits are computed with the key B will keep. It then builds the link archive. Its first line is `{"kind":"link","identity_seed":"<b64>","identity_seq":int,"pins":Pins}`; then come message lines; then the end line. A seals the archive under a fresh content key, seals that key to `p` with HPKE (the info names both device ids and the origin), uploads the result as `history_archive`, and calls `PUT /devices/{B}/history`, from the session bound to A (any other session of the user is answered 403).
3. A performs the pending adds for B.
4. B fetches the archive with its own session (any other session of the user is answered as for an unknown device), opens it with its private key, stores the seed, and imports the history. The server deletes the record and the blob when B fetches it, or after 7 days.

No key that opens the archive reaches the server or the code; the server sees the archive's size.

Comparing the two screens (Revision 77). The code proves that B's public key was signed by the device the server lists for B, and nothing more: a second pending device of the same account, or a server that lists one, has a code that verifies. So A and B also show the same six digits, and A sends nothing until the person says they match. The digits are a hash of everything the link will rely on, with a random value from each side so that no side can choose its inputs after seeing the digits.

1. B's code carries one more field, `c`: the first 16 bytes of `SHA-256(frame("sn link commit v1") || frame(nonce_b))`, base64, where `nonce_b` is 16 random bytes that stay in B's page. `frame(x)` is a two byte big endian length and then x. The code is then `{"c","d","g","k","o","p","x"}`; a code without `c` is refused as one of an older version. `c` is not under `g`: a changed `c` can only make the digits differ. A new code always carries a new `nonce_b` and a new `c`, and B clears its earlier hello with `DELETE /devices/{B}/link-hello` when it makes one.
2. A reads and verifies the code as before, then makes `nonce_a` (16 random bytes) and sends `PUT /devices/{B}/link-hello` with its device id, `nonce_a` and the `c` of the code. Nothing else is sent. When a rotation of the chat key is due, A does that first (step up, the kit shown and confirmed) and only then says hello, so its identity key and sequence, and B's, are the ones after the rotation; a hello sent before it would make B refuse the archive as `stale`. A keeps its own identity key and sequence, read from the escrow after checking that its seed is the seed of that key (the check every certificate already needs).
3. B polls `GET /devices/{B}/link-hello`, which answers with the source device id, its signature key, `nonce_a` and `c`. B deletes a hello whose `c` is not the one in its current code (so the device that made it is told), keeps the first other hello it sees, and a later hello that replaces it ends the comparison on B (it shows a new code, below), because a second hello after a reveal would let the other side choose its value after it saw B's. B then reads the escrow (identity key and sequence), computes the digits (below), shows them, and only then sends `PUT /devices/{B}/link-reveal` with `nonce_b`. B shows its digits before it reveals `nonce_b`, and reveals `nonce_b` once, naming the `nonce_a` it answers; a reveal for a hello that was replaced meanwhile is refused. Once B has digits they are the first thing on its screen, above the code, with focus on them and announced to a screen reader.
4. A polls `GET /devices/{B}/link-reveal`. It accepts `nonce_b` only when the first 16 bytes of `SHA-256(frame("sn link commit v1") || frame(nonce_b))` equal the `c` of the code it scanned, then computes the digits and shows them. Until then its confirm button is disabled and says it waits for the other device. A waits 60 seconds at most. Then it stops, sends nothing more and says "The other device did not answer. Nothing was sent. Start again from the other device." The stop counts as a failed attempt. A goes on asking, more slowly, while its digits are on screen: when B made a new code, the row expired or another window of A replaced the hello (the answer is 404, or carries another `nonce_a`), the digits go and A says "This comparison ended, because the other device made a new code or another window of this app started one. Nothing was sent. Scan the code the other device shows now."
5. The digits are `u32_be(SHA-256(frame("sn link sas v1") || frame(A_key) || frame(B_key) || frame(p) || frame(origin) || u64_be(x) || frame(identity_key) || u32_be(identity_seq) || frame(nonce_a) || frame(nonce_b))[0..4]) mod 1,000,000`, six decimal digits with leading zeros, shown as two groups of three. `A_key` is the 32 byte signature key of A's device, `B_key` is `k`, `p` is B's link key, `origin` and `x` are those of the code, and `identity_key` is the identity public key as raw bytes. On A, `A_key` and the identity are its own and `B_key`, `p`, `origin`, `x` are those of the code it scanned. On B, `B_key`, `p`, `origin`, `x` are its own, `A_key` is the key the server gave with the hello, and the identity is the one the escrow serves.
6. A's confirm button stays disabled until the person ticks "The code on my other device is the same". Another control, "They are different", cancels on A, sends nothing, and tells the person to remove the device they do not know, with a link to the devices page. A also shows when the pending device was registered and, when more than one device is pending, how many are.
7. B keeps the identity key it used in the digits. The archive it opens later is stored only when its seed belongs to that key and sequence, whatever the escrow serves by then; otherwise nothing is stored (`stale`).
8. A hello that B latched and that then expires without a certificate, or that another hello replaced, stops the comparison on B: B shows "The comparison was stopped" and makes a new code, and the sentence stays above the new code until new digits come.
9. A retry is one of five things, and none of them waits for an expiry. A chooses another code (its one control that goes back, "Choose another code"): its hello is deleted, and given back while no reveal was stored, three times at most for the device. B makes a new code (a reload): the row goes, nothing is given back, and A reads the end of the comparison and scans the new code. A closes a tab or opens a second window and says hello again over a stored reveal: the new hello replaces the row, B stops and shows a new code, and both windows of A say the comparison ended. A scans the same code again: A refuses, since it sends one hello for each code, and says the other device must show a new code and that, if it still shows the same one, that page is to be reloaded; B shows a new code whenever its hello went away, so the person scans again a moment later. A hello for an earlier code of the same device is deleted by B. Only a stop, a hello ended by B, or "They are different" stays counted.
10. B keeps a history only from the device whose hello it compared: the source of the history it opens must be the source of the hello it latched, or nothing is stored (`stale`).

What this closes and what it does not. An attacker who controls the server and one pending device of the account can show A the code of that device, serve B another identity key, or seal an archive of its own seed to B's `p`; each of these changes one input of the hash on one side. The attacker has to fix those inputs and its `nonce_a` before it learns `nonce_b`, because B shows its digits before it reveals `nonce_b` and A's digits need `nonce_b` as well, and `nonce_b` is 128 bits it cannot compute from `c`. After that both digits are values the attacker cannot predict, so it forces a match with probability one in a million (2^-19.9) for one attempt, and it has only one for each code the person scans: B ignores a second hello and reveals once, and A sends at most one hello for a code, remembering the commitments it said hello for in the page and, as a hash and never the code, in the tab's session storage, so a server that keeps B's code and withholds the reveal gets no new chance by a rescan of the same code (a server needs a new code, which B makes only by its own reload or when its hello goes away, and each new code is a new scan by the person). The bound is per code scanned, not per link: a malicious server that shows B a hello and then makes the person scan again gets one chance for each code B shows, and each chance that fails shows two different codes or a stop to a person who is told to stop. Each failed attempt shows either two different codes or a stop, to a person who is told to stop. A server that withholds the reveal when it sees a mismatch looks like a stall, and a stall is a stop: A gives up after 60 seconds and counts it. It cannot grind keys to hit a known target, which a plain hash of public values would allow in about a million hashes. What it does not stop: a person who ticks without looking, a person who compares against a screen the attacker draws instead of their own device, and a server that serves modified page code (R-9). A server that drops a hello or a reveal only makes the link fail.

Limits and lifetimes of the relay. A `link_sas` row lives five minutes from its hello, and `devices.gc` removes expired rows. A pending device takes at most 5 hellos in its life and an account at most 10 an hour, less the ones A gave back by choosing another code, which is given back only while the row is live and holds no reveal and at most 3 times for the device; the next one is refused. At the device's limit (429, `extra.reason` `link_hellos`, sent with no Retry-After because no wait lifts it) A tells the person to open their devices, remove the new device (which changes the chat key and shows a new recovery kit), sign in on it again and link it from there. At the account's limit (429, `extra.reason` `link_hellos_account`, Retry-After in seconds, checked first) removing the device cannot help, so A says only that the server takes no more for at most so many minutes (a hello given back after a refund can lift the limit sooner), that nothing was sent and to wait, and holds "Try again" until then. A refused hello also clears the row the same device left, so the new device stops showing digits nobody can use. B's new code gives nothing back, or a device that withholds its reveal could reset its own count. Once a reveal is stored a hello from any device other than the source of the stored hello is refused (409) until the row expires or B made a new code, which clears the row. A thief of the session of a certified device can spend these limits (hellos and refunds are bounded, not free), and so delay the linking of a pending device until that session is revoked; this is denial only, since it learns nothing and certifies nothing, and removing the device it uses ends it. The comparison has to stay unstallable by anyone else: it can make one attempt fail, never keep a link waiting.

STREAM encryption (`sn-mls::stream`, design choice) runs over AES-256-GCM:

- Every stream starts with 16 random bytes, its salt, drawn by the sealer. The chunks are sealed under `derive_key(key, salt, "sn stream v1")`.
- The plaintext is split into 65,536 byte chunks; the final chunk holds 1 to 65,536 bytes, or 0 for an empty plaintext.
- Chunk `i` is sealed with nonce `[0u8; 7] || u32_be(i) || [last as u8]` and empty associated data.
- The output is the salt then the sealed chunks, so a stream of n bytes is 16 + n + 16 x max(1, ceil(n / 65,536)) bytes.
- Because every stream has its own salt, sealing twice under one key gives unrelated ciphertexts, and no caller has a salt to manage. Truncation, reordering, a dropped or duplicated final chunk, a cut or missing salt and a chunk from another stream are detected.
- Attachments, history archives and backups are sealed through `StreamSealer` and opened through `StreamOpener`, which hold at most two chunks, so a stream of any length (archives and backups up to 1 GiB) fits in a tab. The whole buffer functions keep input and output in memory: for 100 MiB, about 230 MiB of wasm memory, which never shrinks, and about 530 MiB of tab memory, against about 26 to 30 MiB of wasm memory and about 100 MiB of tab memory at peak through the classes.
- The opener returns a chunk once a later byte proves it is not the last. Such chunks are authentic, but the stream is proven complete only when `finish` returns Ok; a client that writes chunks to disk discards them if `finish` fails.

Uses:

- **Attachments:** a fresh `random_key()`. The ciphertext is uploaded as `chat_attachment` and registered with `POST /attachments`, and the key and SHA-256 travel in the MLS message. Blobs are deleted 30 days after upload.
- **History archive:** JSON lines, one `{"conversation_id":Id,"group_id":"<b64>","seq":int,"sender":Dev,"ts":int,"body":<message plaintext object>}` per message, oldest first, then `{"end":true,"count":int}`. Message lines are version 2 of the line format: the first message line is `{"sn_archive":{"v":2}}`, and after the texts of each named group comes one name record, a line of the same shape with `seq` the place of the rename that set the name, `sender.user_id` the member who sent it (or null) and `body` `{"v":1,"type":"group.rename","id":"<32 zeros>","ts":0,"name":"<name>"}`. A direct conversation and a group with no name have no record. An archive with no version line is version 1 (texts only) and is read as before; a record in it is ignored. A version line that names any other version makes the whole archive unreadable, before a seed, a pin or a message is written: the reader fails closed instead of guessing what a newer writer meant.
- **Backup:** the same format, with the first line `{"kind":"backup","pins":Pins}` instead of the link line, under `derive_key(backup_key, kdf_salt, "sn backup v1")` with a fresh 16 byte salt per backup, where `backup_key` is `derive_key(recovery_key, b"", "sn backup key v1")`: a backup device keeps that key and never the recovery key.

Neither the history archive nor the backup needs a caller supplied salt for safety, because every stream carries its own: a re-upload after a network error under the same derived key produces a different ciphertext.

Backup rules (ADR-14, ADR-38):

- Backups are off by default.
- Turning them on names the current device as the backup device (`backups.device_id`), and only that device may replace the backup. A `PUT /me/backup` from another device answers 409, and the app offers to move the backup role. The move seals the new backup and stores its blob first, and only then does `DELETE /me/backup` and `PUT /me/backup` (the server swaps the row in one transaction on a PUT from the holder, but it refuses a PUT from another device and keeps the role of a revoked one, so the DELETE stays). A failure before the DELETE leaves the old copy in place; a lost answer to the PUT is retried with the same blob, which the server accepts as the same upload.
- The backup device uploads at most daily while the app is open, and each upload releases the previous blob.
- Revoking the backup device stops backups until another device takes the role.
- A backup is sealed under the recovery key of one identity sequence. The backup device keeps its backup key with that sequence and compares it with the escrow the server serves before every upload. An identity rotation makes a new recovery key, so the keys differ: the device never seals under the old key. The device that performs the rotation has the new recovery key when it shows the kit; it hands the key to the backup in memory at once and the kit is shown without waiting for the upload. When it is the backup device it derives the new backup key and replaces the server's backup with one sealed under it, asking the user nothing. When another device rotated, the backup device stops uploading, says so on the backup settings page and in the banner of the signed in pages, and resumes when the user enters the new recovery key, which is checked against the escrow. Backups made under the old key can no longer be restored, because the old kit is refused. The settings page states the last backup the current recovery kit can open, or none, or that it cannot tell: when the escrow cannot be read, and for a record of the first build, which did not note its sequence (a pause raised for a changed key is kept, and no date is shown as openable).
- The held recovery key lives in memory only, for at most ten minutes, and is wiped by a timer at expiry, right after the backup key was made from it, at once when the browser keeps no backup, when the upkeep stops and when the chat closes at sign out. No export of the module that holds it returns it: `backup.ts` claims the single reader when it loads. The device page path wipes it when it ends and the module wipes it at sign out. The rotation runs on the device page, where no upkeep listens: the rotation flow then calls the backup itself (`backupAfterRotation`, loaded at that moment, over a chat it opens and closes), so the rekey and the upload need no running upkeep and the kit does not wait for them.
- A move checks first that this device is active, certified and unexpired in `GET /me/devices`, and refuses plainly if not. The sealed upload is written into the record before the DELETE; after the DELETE nothing is forgotten, a failed PUT is kept and told ("the old backup was removed and the new one is not registered yet"), and the upkeep sends the same PUT again with a growing wait. Turning on or moving forgets the record only when no PUT was accepted. Every request made under the lock ends (30 seconds for an api call, 120 seconds and the stored size plus 1 KiB for the blob), a stop waits for a hung tick at most three seconds, and a server that keeps serving a copy that is not ours is answered with one corrective upload per six hours. A date is shown as openable only for a copy verified as ours.
- The count of failed uploads in a row is kept in the backup record, so a reload between tries does not start it again. The open settings page reads its state again whenever the backup changes by itself.
- One upload, enable, resume, takeover or turning off runs at a time per user: a promise chain per chat in the tab, and a Web Lock named for the user across tabs. Where the browser has no Web Locks the chain alone orders one tab, and the record write below keeps two tabs from overwriting each other. After the PUT the escrow is read again; the backup is recorded as the last one (`lastUploadAt`, `lastSalt`, hash, counter) only if the escrow sequence and the record's key and sequence still equal what it was sealed with. Otherwise the record and the notice stay as they were and the backup is made again at once, under the new key or with the pause raised, up to three times. What the client cannot close is the time between the server taking a PUT sealed under an older key and the read that follows, and a device that still holds an old backup key and writes after a rotation; the server closes both by refusing a PUT whose salt sequence (bytes 12 to 16 of `kdf_salt`) is below the identity sequence (follow-up, crates).
- The record keeps the SHA-256 of the last ciphertext sealed. The daily check on the young path, the upkeep tick, downloads the stored blob and compares: another blob under the kept salt, a record with no hash, or a replay is not ours and is uploaded over; a copy with another salt is opened with the device's key and is ours only with a counter not lower; a download that fails is not verified, is tried again at the next tick, is never taken for ours, and after three in a row is told to the user. The cost is one download of the blob per upkeep tick (every hour while the app is open, so up to 24 a day, each as large as the backup, which can be several megabytes) and one per read of the backup settings page, never more than one per tick.
- The `kdf_salt` of a backup is eight random bytes, the marker `sbk1` and the identity sequence as four bytes, so a restore with a current kit can say "this backup was sealed under an earlier recovery key" instead of calling it unreadable. An old kit is refused as the wrong key. Inside the sealed backup, after the pins line, comes a line `{"sn_backup":{"counter":n,"epoch":"<32 hex>"}}` (the epoch is random, made at each enable and takeover, and a copy is ours only under the same epoch) that the backup device raises with every upload (a restore skips it). The device keeps the counter and the salt of its last upload: a copy on the server with another salt is opened, and one with a lower counter, none, or that does not open is not taken for current, the settings page says so and the next upload replaces it. A device that does not keep the backup compares the sequence in the stored salt with the escrow sequence and says when the only copy predates the current kit, and offers the move. A young record is not forgotten when the server has no copy for one read: it is told (`missing`), and another holder's name within the day is told as a lost role.
- A lost role (a 409), a changed recovery key and three failed uploads in a row are shown to the user and never swallowed by the upkeep loop. The server holds four rules of its own (Revision 77). A PUT is refused when the salt carries the marker `sbk1` and an identity sequence below the account's current one, 409 with `reason` `old_identity`; a salt without the marker is refused when the account's sequence is above 1 (the same reading the client has of a backup older than the kit) and accepted at 1. A PUT and a DELETE are made from the session bound to a certified, active, unexpired device, and a DELETE also needs a fresh step up, so a stolen session of the user that is not the holder device's cannot stop, destroy or roll back the backup. The server, not the client, counts the record's `version`: a PUT carries `expected_version`, the version the client last read (0 for none), and the server compares and swaps, storing the version plus one and answering it. A PUT whose `expected_version` is not the stored one is refused, 409 with `reason` `version` and the stored version, and the client then reads the record, verifies the copy as it always does (the digest, or the counter inside the blob, which stays the client's own check against a copy put back) and decides; the same blob and salt again is a retry and answers 200 with the stored version. The holder device's own session is the holder to the server, so a thief of that session can replace the copy; the holder notices at its next check and seals again, and no value a thief sends can keep it from doing so. A DELETE removes the row and its version, so a copy replayed after a turn off and turn on starts again from the epoch check of the client. When a takeover or a first backup replaces a copy sealed under an earlier recovery key, as the first certified device after a reset does, the page says in one sentence that the earlier backup could not be kept and that a new one was made. `GET /me/devices` gives each certificate's identity sequence, so a client can tell a device certified under an earlier identity.
- A backup holds text and attachment references, never MLS group state or private keys. An attachment older than 30 days is no longer on the server, so a restore shows it as "attachment expired" unless a device kept it. The app says so when backups are turned on.

A group's name is kept in the conversation record of the device (`name`, `nameAt`, `nameBy`) and not in the log (DECISIONS Revision 81). The history archive and the backup carry it as one name record for each named group (section 4.10.9, DECISIONS Revision 84), written from the record and read back through `readNameMessage` and `takeName`: the receiver checks the name by the same rule as a received rename (a name that breaks it is dropped and the rest of the archive is kept), keeps it only when its place is above the one the device holds, and shows no rename line. A device that joins gets the name from the sync after its add commit as well (section 4.10.11); the two routes agree by the same order rule. The name is inside the sealed archive and in no request.

Local storage on the device: the MLS state (`MlsClient::save`), the identity seed, the pinned identity keys and the message history live in IndexedDB. They are encrypted with an AES-GCM `CryptoKey` created non-extractable and stored in IndexedDB, which stops export but not use by script on the page. Where the WebAuthn PRF extension works, that key is also wrapped by a key derived with HKDF from the PRF output. The device settings page says which applies.

The state of `MlsClient::save` ends with a SHA-256 digest, which refuses a truncated or corrupted state; it is not a key. sn-mls reads OpenMLS state through its own storage, whose reads return errors, so a crafted state with a matching digest returns `MlsError` in release builds (0 panics in 200,000 crafted states). One OpenMLS assertion stays reachable in debug builds only, for about 1 in 1,000 crafted states driven after load (`debug_assert!(size > 0)` in openmls 0.9.2 `binary_tree/array_representation/treemath.rs:317`). sn-mls cannot tell an older saved state from the latest one: loading an older save brings back keys the device had deleted, so the store keeps only the latest save.

Rejected alternative for attachments: a key derived from the MLS epoch's exporter secret. It saves sending a key, but ties the file to an epoch the receiver may already have deleted, and makes history transfer of attachments impossible.

#### 4.10.10 Maximum group

64 users x 8 devices = 512 leaves. A Welcome carrying the ratchet tree for 512 leaves, plus up to 64 Adds, is estimated at about 250 KiB, under the 512 KiB caps. The estimate is ours, since no source in the research sized it. The test `max_group_build` in `sn-mls` builds this group natively in 64 device batches and asserts that every commit and Welcome is under its cap. If it is not, R30 and R32 drop to the largest group that passes, and `chat.max_group_members` and `chat.max_devices_per_user` follow.

#### 4.10.11 Group screens (web)

The web app reaches every group route of section 4.4.3 through three screens and a change to two others (DECISIONS Revision 78). Every membership change calls the chat library (`create` through `start`, `addMembers`, `removeMember`, `leave`), which makes the MLS commit under the lock of the MLS state, so the screens hold no second path.

- **New group** (`/chat/new/group`, from the conversation list and from New message). The people are found with the user search of `GET /search/users` and picked, at least two (a group of one other person is a direct conversation, section 4.10.5) and at most 63 besides the creator. The screen says the rule for people under 18 and the limit of 64 before anything is refused. A refusal names the person it is about. A blocked account and a missing one answer alike (section 4.10.8), so no sentence says why a person cannot be added. A person whose key changed is held back with the sentence and the confirm button of a direct conversation. The screen has an optional name field, labelled, with the sentence "Only the people in the group can read the name. The server never sees it." A name that breaks the rules of section 4.10.7 is refused on the screen with a sentence, before anything is made. The name does not go in `POST /conversations`: the chat library makes the group and then sends the name as the group's first message, once the encryption note of the thread has been read (it waits in the outbox until then, and the title is the member list until it goes out). A group with no name is called by its first three other members and the number of the rest.
- **Members** (`/chat/{id}/members`, from the thread of a group). It lists the accepted and requested members in the order the server gives them (the order they joined), marks the viewer and the admin, lists those who left or were removed apart, and says "Waiting to accept" for a requested member. Any accepted member can add people (the picker of New group, limited to the room left under 64) and read the security code with each other member; the code is that of the two users in this group (R37). Only the admin sees Remove, and only against another person. Remove and Leave ask once in a modal dialog: "{name} will stop receiving new messages. Messages already on their devices stay there." and "You will stop receiving new messages from this group. Messages already on your devices stay there."; an admin who leaves is also told who takes over, the first accepted member in the server's order other than the admin (section 4.10.6), or that no one else can. A person whose account is being deleted is left out of the server's list and is not shown; a thread names the sender of such a message "A former member" when no name was ever known.
- **Conversation list and thread.** A group shows a round badge with the first letters of its first two other members. A group request is called an invitation and its buttons name the group. A thread of a group is called by the members who are in it now (accepted or requested), never by one who left or was removed, and names the sender over each message from another member, shows one line for each member who left ("Ana left.") or was removed ("Ben was removed."), taken from the member states of the conversation view and drawn after the messages with the time this device first saw the member gone (the view carries the state and not the time, and the time is kept in the conversation record of the device, not in a backup or an archive), names the sender of an old message with the name last known on this device and "(left)" for a member who is gone, or "A former member" when no name was ever known, and never asks for the name of a hidden or deleted account again, and offers a Members link in place of the single Security code button of a direct conversation.

**Group name** (DECISIONS Revision 81). The Conversation of section 4.4.2 has no name and no route takes one; the name is an end to end encrypted part of the group.

- Who and how. Any current member who can send may name the group, rename it or take the name away, from the Members screen (a labelled field, Save name, and Remove name when there is one). The name is sent as a `group.rename` message (section 4.10.7) through the same send path as a text, with the same checks before it: a member who has not read the encryption note is told to read it first, and nothing is sent. The library checks the name before it encrypts and every receiver checks it again; a bad name is shown to the sender as a sentence ("Use 64 characters or fewer for the group name.", and one each for control characters and a name with nothing visible).
- What is shown. Each rename is one centred line in the thread with the sender and the time, as the posts show theirs: "Ana named the group Weekend", "You named the group Weekend", "Ana removed the group name". The name is the title of the group in the conversation list, the thread header and the Members screen, drawn by the one helper `hidden_partner.ts` (`listTitle`, `threadTitle`), never by a screen; an empty or missing name falls back to the member list, and a group with exactly one other listed member (the rest hidden or gone) is titled "Group with {name}" so it does not read as a direct conversation. A direct conversation never takes one (a name message in a direct conversation is shown as unsupported).
- Order. A device keeps a name only when the place (server sequence number) of the message that set it is above the place of the name it holds, a rename's place being its own and a sync's being its `at`. The server orders every message of a conversation, so two renames close together leave the one ordered last on every device whatever order they are read in, and a rename read late never replaces a later one. A device applies its own rename at the place the server gave it.
- A member who joins later. The device that commits an add (a person added, or a device of a member linked) puts one `group.name` message in its outbox in the same step that records the commit as landed, so it exists once and survives a reload; its fields are fixed when it is first encrypted, from the name that device holds then. It is sent when the next check of the chat finds the group working, and nothing is queued for a group with no name. A receiver applies it by the order rule and makes no line, so members who already know the name show nothing for the repeat, and a new member learns the name without a line.
- Two members adding at once. The adder may hold a name that another member's rename, ordered after the add commit but sent at the earlier epoch, has replaced, which the new member cannot read. The new member then holds the adder's older name. To converge, a member who sees a sync with an `at` below the place of the name it holds, and who sent that rename, sends one sync of its own with the newer name; every other member says nothing. The new member applies it by the order rule. This heals when that member's device is online; until then the new member shows the older name.
- Carried. The history archive and the backup hold one name record for each named group (section 4.10.9), so a restore from a backup and a linked device both show the name at once, with no rename line.
- A sender the server stops listing. An account pending deletion is left out of the member list, so its messages read "name (left)" with the last name this device knew, and "A former member" when it never knew one. Nothing leaks: the name is one the device already held, and no lookup is made (DECISIONS Revision 90).

### 4.11 Jobs and outbox

Guarantee: the job runner delivers each job **at least once**, with **no ordering** across jobs. It deduplicates at enqueue by the unique key **(kind, dedup_key)** while the job row exists, which is 7 days after it finishes, after which the same key can run again. It is visible to readers as **eventual**. When a handler's outcome is unknown because its lease expired, it reports **UNKNOWN** by moving the job back to ready, where the next attempt must be safe to repeat.

Mechanism:

- `enqueue` runs inside the caller's transaction: this is the outbox. A domain write that needs follow-up work inserts the job in the same transaction, so the job exists if and only if the write committed.
- `claim` works one kind at a time, with `kind = $kind` so `jobs_ready (kind, run_at)` returns rows in `run_at` order and the scan stops at the limit. An uncapped claim (`per_owner` i64::MAX) runs one statement:

  ```sql
  UPDATE jobs SET state = 1, attempts = attempts + 1, lease_token = nextval('job_lease_seq'),
      locked_until = now() + $lease
  WHERE id IN (SELECT id FROM jobs WHERE kind = $kind AND state = 0 AND run_at <= now()
               ORDER BY run_at LIMIT $max FOR UPDATE SKIP LOCKED)
  RETURNING id, kind, payload::text, attempts, max_attempts, lease_token, owner_id
  ```

- A capped claim (finite `per_owner`) runs in one READ COMMITTED transaction whose every statement reads a number of rows bounded by `$max`, never by the backlog:
  1. The window: the oldest `4 * $max` ready jobs of the kind (at least 32, at most 512) through `jobs_ready`.
  2. The owners of the window, in order, are locked with `pg_try_advisory_xact_lock(7002, owner)` (the owner id folded to 31 bits; an owner another claim holds is skipped, never waited for), at most as many at a time as places are left. A new statement then counts their running jobs of every kind through `jobs_running_owner`, and each gets `per_owner` minus that count, until the batch is full. The count starts after the lock, so it sees every claim that committed for that owner, and no other claim counts the owner until this one commits: the cap is exact, across kinds, and claims for different owners never wait for each other. A lock per kind would not do: an image claim and a video claim would each count the same owner from their own snapshot and could fill the same places.
  3. When places are left, up to 32 more owners with ready jobs of the kind are found by a loose scan over `jobs_ready_owner (kind, owner_id, run_at)` (a recursive query, one index probe per owner), continuing after the last owner the queue's previous claim of the kind visited and wrapping to the lowest id; they are locked and counted as in step 2.
  4. One statement takes each chosen owner's oldest ready jobs through `jobs_ready_owner`, and the window's unowned jobs, with `FOR UPDATE SKIP LOCKED` and a recheck of `state = 0`.

  Fairness: owners of the oldest jobs are served first, in `run_at` order; an owner below its cap with a ready job is offered a place within ceil(D / 32) consecutive claims of the kind that reach step 3, D being the number of owners with ready jobs of the kind, however many jobs other owners have ahead of it. A failed try lock means only that this claim skips the owner: another claim holds it and is counting it, and the lock is released when that claim commits, a few milliseconds later. An owner of the window is offered again by the very next claim, whose window still holds its old jobs; an owner reached by step 3 is offered again once the scan has wrapped, within ceil(D / 32) further claims. So a skipped owner is delayed, never starved. A claim with `per_owner` i64::MAX for a kind whose jobs have owners ignores the cap, so it can still push an owner past a cap another kind enforces.
- The runner claims again at once after a claim that returned jobs while places are free, after one of its jobs ends, and, for a capped kind, after any job with an owner ends in the same queue, which may free a place for an owner at its cap; otherwise it polls every 200 ms.
- The runner renews every lease at a third of its length, from a future polled beside the handler in the job's own task, so dropping a job drops its heartbeat too. Renewals use a pool of 2 connections of their own, so handlers holding the main pool cannot starve them; a heartbeat renews only a lease that has not passed. On `Lost` it cancels the handler's future and discards its result.
- The claims, the capped window and the purge batch take their LIMIT as a literal written from an integer clamped to 0 to 10,000, never from input text, and the purge deletes its batch by row address (`ctid = ANY(ARRAY(...))`, a TID scan), so their plans stay ordered index scans under any `plan_cache_mode`, `force_generic_plan` included; a LIMIT given as a parameter lets a generic plan join the batch to a sequential scan of the whole table.
- `complete` and `fail` are `UPDATE ... WHERE id = $1 AND lease_token = $2 AND state = 1`, and zero rows means `Lost`. The lease token is the fencing token: domain writes that must not happen twice (media state moves) check it through a join on `jobs` in the same statement.
- `fail`:
  - `Retryable` goes back to state 0 with `run_at = now() + d`, d drawn uniformly from [b / 2, b] where b = 10 s * 2^(attempts - 1) capped at 1 hour, until `max_attempts`, so retries after an outage spread out.
  - `RetryOnce` goes back to ready only if `timeouts` is 0, and sets it to 1; a second `RetryOnce` makes the job dead (the one definition, as in section 4.2.4).
  - `Permanent`, or retries exhausted, goes to state 3 (dead), with `on_dead` run in the same transaction, counted in `sn_jobs_dead_total`.
  - When `on_dead` fails or panics, the transaction is rolled back and `dead_hook_failures` counted; the third failure marks the job dead without `on_dead`, with a `last_error` naming the hook failure, logged at error level and counted in `sn_jobs_dead_hook_failures_total`, so a failing hook cannot keep a job alive.
- `reap_expired` runs every 30 s and moves running jobs past `locked_until` back to ready. A lease is always longer than the handler's wall time limit. A job claimed again after the lease of its last attempt passed (attempt > max_attempts) is failed permanently by the runner before its handler runs, so a job that kills its process ends dead and `on_dead` runs.
- `purge_finished` deletes at most 10,000 rows per statement, oldest finished first, until a statement deletes fewer.
- On shutdown the runner stops claiming and enqueuing, waits at most 30 s (`SHUTDOWN_DRAIN_LIMIT`) for jobs in flight, still renewing their leases, then drops the rest. Each job still in its handler hands the handler's future to the blocking pool to be dropped there, so a destructor that blocks never holds a runtime worker, which would stop every timer of the runtime; a job already recording its outcome is aborted. Then, within 2 s (`SHUTDOWN_RELEASE_LIMIT`), for every dropped job side by side, the runner waits for its drop, runs its handler's `stopped` (media removes the job's work folder) and releases its lease without spending the attempt (`JobQueue::release`, so a job on its last attempt is queued again, not dead), and returns; shutdown takes at most the drain limit plus 2 s. It counts the jobs dropped in `sn_jobs_shutdown_dropped_total` and those whose cleanup did not finish in `sn_jobs_shutdown_abandoned_total`, logged at warn. Leases that can remain: a job whose drop or `stopped` had not finished at the 2 s limit keeps its lease until it passes, since its old attempt may still be working and a release would let a second attempt start beside it (the review pass 3 gate saw a job released at 662 ms run again at 674 ms while its old drop ran until 3,359 ms); a release that fails on the database leaves the lease too. Either way the job is reaped when its lease passes. Three jobs dropped with one `stopped` that never returns: the other two are released within the limit (`shutdown_releases_the_others_when_one_stopped_hangs`). A process killed outright releases nothing: its jobs keep their leases until they pass (20 minutes for a video) and are then reaped.
- Periodic jobs use dedup key `<kind>:<period start as YYYY-MM-DDTHH:MM:SSZ>`, the period start being floor(epoch(now()) / every) * every on the database clock, so any number of runners enqueue a period once.
- The weekly blob sweep is not periodic itself: each hourly `blob.gc` run enqueues a `blob.gc` job with dedup key `blob.gc:sweep:<YYYY-MM-DD>`, the date being the Monday that starts the current UTC week, and payload `{"sweep":true}`, so the first run of a week enqueues it and the later ones find the key taken. A `blob.gc` job with that payload runs the sweep instead of the collection.
- Measured on the development machine (PERFORMANCE P15): at 1,000,000 ready jobs of the claimed kind, one claim alone takes 0.27 ms at p50 and 1.1 ms at p99 uncapped, and about 1 ms at p50 and at most 3.8 ms at p99 capped in each of the three owner shapes of P15, as at 100,000 and 300,000: the cost is flat in the backlog. 8 runners on a no-op handler complete about 22,700 jobs/s uncapped and 14,100 to 15,700 jobs/s capped over 1,000 owners.

Job kinds (design choices for every number):

| Kind | Owner crate | Lease | Concurrency | Period | Idempotency |
|---|---|---|---|---|---|
| media.process_image | sn-media | 2 min | 4, 2 per user | | CAS on media state with lease token |
| media.process_video | sn-media | 20 min | 2, 1 per user (2 media jobs of any kind) | | same; max_attempts 8, RetryOnce for timeouts, every retry at least 30 s later (`min_retry_delay`) |
| media.settled | sn-social | 1 min | 4 | | publishes only posts in state 0 |
| posts.sweep | sn-social | 5 min | 1 | 10 min | reruns the settle of posts waiting over 10 minutes, which changes only posts in state 0; fails one waiting over 24 hours only from state 0 |
| story.expire | sn-social | 5 min | 1 | 1 h | expires only state 1 stories past expires_at |
| note.expire | sn-social | 5 min | 1 | 1 h | deletes only notes past `expires_at`, 500 to a transaction, at most 100 transactions to a run, rows locked elsewhere skipped; a note is deleted within one period of its expiry and is served by no read after it |
| counters.reconcile | sn-social | 30 min | 1 | 24 h | recomputes from likes and comments |
| events.partitions | sn-events | 5 min | 1 | 24 h | `ensure_event_partitions` |
| upload.gc | sn-media | 5 min | 1 | 1 h | expired open uploads (idle for `media.upload_idle_expiry_minutes` or 24 h old), each marked busy first so a `PUT` in flight keeps it, refunding its declared bytes to the counter of its creation day when the owner's counter still holds that day (never below 0); registrations not yet released are kept by the purge of finished rows; staging parts no upload or asset needs, each decided under the upload row's lock; work folders whose lease is no longer held; unregistered ciphertext blobs after 24 h; media never attached after 24 h; failed media after 7 days; upload rows finished more than 7 days ago |
| blob.gc | sn-media | 30 min | 1 | 1 h, sweep weekly | skips blobs with a live evidence hold; rechecks the count under `FOR UPDATE`; unlinks the file and deletes the row in one transaction; the sweep inserts a count 0 row first (section 4.6); deletes `evidence_holds` rows whose `until` has passed |
| devices.gc | sn-devices | 10 min | 1 | 1 h | expired `link_sas` rows and hello log lines older than an hour, pending devices after 24 h, revoked devices 30 days after revocation unless a backup, a history transfer or a chat table still names them (DECISIONS Revision 43), one-time key packages minted more than 60 days ago, by id (never the last resort), history transfers after 7 days |
| chat.gc | sn-chat | 30 min | 1 | 1 h | acked or expired messages, welcomes older than 30 days, attachment blobs older than 30 days, expired pending add claims |
| chat.reconcile | sn-chat | 5 min | 1 | 1 min | re-pushes pending adds and removals; creates pending adds for certified devices that miss them |
| users.adult_date | sn-accounts | 24 h | 1 | 1 h | sets `adult_from` to 1970-01-01 for users whose date has passed, 10,000 per statement, through the partial index `users_minor_until` (migration 0019, which also sets the past dates once) |
| sessions.prune | sn-accounts | 5 min | 1 | 24 h | deletes sessions ended or expired more than 30 days ago, and sessions last seen more than `auth.session_idle_days` + 30 days ago, 10,000 per statement, both through `sessions_prune` (the idle rule scans the sessions whose key is before now plus `session_absolute_days` minus `session_idle_days` minus 30 days and filters on `last_seen_at`, which no index covers so the touch stays a HOT update; each batch starts at the largest key the previous batch deleted, so batches do not rescan live sessions); day counts and LIMIT are integer literals |
| notifications.prune | sn-graph | 10 min | 1 | 24 h | deletes notifications older than `safety.notification_retention_days` (180) |
| reports.prune | sn-safety | 10 min | 1 | 24 h | deletes reports, actions and statements older than `safety.report_retention_days` (1,095), at most 100,000 of each table a run; the next run goes on |
| user.export | sn-privacy | 30 min | 1 | | writes into the exports row by id |
| user.purge | sn-privacy | 30 min | 1 | 1 h scan for due users | each crate's purge_user is idempotent |
| exports.expire | sn-privacy | 5 min | 1 | 1 h | marks expired, releases the blob |
| instants.expire | sn-social | 5 min | 1 | 1 h | sets state 4 on sent instants older than 24 hours, deletes `instant_sends` rows older than 24 hours and ends tombstones no evidence hold names any more (row and photo); deletes no other instant |
| instants.archive | sn-social | 5 min | 1 | 1 h | ends instants older than `instants.archive_days` with their opens, reactions and photos (a held one stays a tombstone until the hold ends), up to 100 batches of 100 a run |
| audit.verify | sn-safety | 10 min | 1 | 24 h | read only on the database; checks the chain and the anchor file (section 4.3.1), sets `sn_audit_chain_broken`, moves the anchor forward when intact |
| audit.prune | sn-safety | 10 min | 1 | 24 h | verifies against the anchor and refuses a broken log; `audit_prune` at the earliest of `now()` less the retention (the larger of `safety.audit_retention_days` and `safety.evidence_hold_days`), `now()` less 3 years and the newest row's `at`, the new first row written to the anchor as pending before the delete and promoted after |
| moderation.decided | sn-safety | 1 min | 4 | | enqueued in a decision's transaction (dedup key the action id, 10 attempts): `PostGone` for a removed post, the suspension hook, one `report_decision` notification per decided report, each written only if absent |

In-memory effects are not jobs. Fan-out, counter deltas, hub pushes and cache invalidation happen after commit, through the bus, the device change hook or direct calls. Losing them on a crash is harmless, because the memory is lost too and is rebuilt from PostgreSQL. Every durable consequence (settling, publishing, pending adds and removals) is a row or a job.

### 4.12 Rate and abuse limits

GCRA per key, in memory (design choices for every number). A restart resets the limits, which is accepted (THREAT-MODEL R-5).

- The emission interval is 3600 / rate seconds, rounded up to the nanosecond, so the admitted rate never exceeds the table.
- An IPv6 address is counted by its /64 prefix, because one subscriber holds a whole /64; the `notice` rule counts it by its /48, the allocation of one site. An IPv4 address is counted whole.
- A username key is the lowercased name, stored as a 128 bit keyed hash, so `Ana` and `ANA` share one budget and a long name costs no more memory than a short one.
- Each rule holds at most `MAX_KEYS_PER_RULE` (100,000) keys (103,000 until DECISIONS Revision 88 made room for the note rule, 131,072 until DECISIONS Revision 26, 115,000 until Revision 43, 111,000 until Revision 41 and 107,000 until Revision 47 made room for six rules in the same memory). At the budget the rule drops its idle keys, at most once a second, and then refuses a new key of that rule with 429 and `Retry-After: 1`. Keys already held keep their normal decision, and no other rule is affected. A key is held until its theoretical arrival time passes, at most burst times the interval after its last admitted request, so a flooded sign up rule refuses new sign up keys for up to 24 minutes after the flood stops (2 x 12 minutes).
- Idle keys are also swept by the server on a timer (`RateLimiter::sweep`), so memory is given back when no new keys arrive.
- A check with no rule for its action and key kind is a programming error. It asserts in debug builds and is denied in release builds, never admitted.
- The step up budget is kept twice, so one session cannot spend what the others of the same person need (DECISIONS Revision 86). The account budget above is unchanged: 5 at once, then one every 6 minutes, which is at most 15 guesses in the first hour and 10 in each hour after. A session also has its own bucket of the same rate and a burst of 2 (the account burst less 3, never below 2), so a session that guesses wrong is refused after 2 tries and the account keeps at least 3 for its other sessions. Each check spends one try of the session and one of the account, the session's first.
- A request with two keys (login and recover: address and username) uses `check_all`, which spends nothing unless every key admits. The 429 has the same status and body whichever key refused; Retry-After is the refusing key's wait (up to 360 s for the address and 720 s for the name of recover), which shows that a budget is spent and never whether a username exists.

| Action | Key | Rate per hour | Burst |
|---|---|---|---|
| signup | IP | 5 | 2 |
| login | IP | 30 | 10 |
| login | username | 10 | 5 |
| passkey_login | IP | 120 | 30 |
| passkey_login | user | 30 | 10 |
| passkey_finish | IP | 240 | 60 |
| passkey_finish_ceiling | IP | 36,000 | 600 |
| recover | IP | 10 | 3 |
| recover | username | 5 | 2 |
| step_up | user | 10 | 5 |
| post | user | 10 | 10 |
| comment | user | 60 | 20 |
| like | user | 300 | 60 |
| follow | user | 100 | 30 |
| follow_new_user | user | 50 | 15 |
| report | user | 30 | 10 |
| notice | IP | 20 | 5 |
| notice_ceiling | all senders | 60 | 30 |
| upload | user | 60 | 20 |
| chat_send | user | 1,200 | 120 |
| conversation_create | user | 30 | 10 |
| key_package_claim | user | 120 | 30 |
| key_package_claim | pair (caller, target) | 1 | 5 |
| search | user | 600 | 60 |
| feed | user | 3,600 | 120 |
| export | user | 1 | 1 |
| graph_read | user | 600 | 120 |
| post_delete | user | 60 | 20 |
| device | user | 10 | 10 |
| block | user | 200 | 60 |
| note | user | 10 | 10 |
| event_views | session | 1,800 | 30 |

`passkey_login` by address covers `POST /auth/login/passkey/start`, apart from the password login budget so a sign in page that starts a passkey ceremony as it loads does not spend it; by user it covers each passkey sign in whose assertion verified, before the session is made; `passkey_finish` covers both visitor finishes, `POST /auth/login/passkey/finish` and `POST /auth/signup/passkey/finish`, and is spent only by a finish whose passkey failed verification, after its checks, so a finish that succeeds is never refused by it; `passkey_finish_ceiling` covers the same two finishes and is checked and spent by every one of them whose body parses, before any database or verification work, so one address causes at most 600 verifications at once and then one every 100 ms; `POST /auth/signup/passkey/start` spends `signup`, and `POST /me/step-up/passkey/start` and `POST /me/passkeys/start` spend `step_up` (DECISIONS Revision 26). `graph_read` also covers `GET /posts/{post_id}` and `GET /users/{user_id}/posts`; `post_delete` covers `DELETE /posts/{post_id}` (added by revision 22, since the table named no rule for them). `device` covers `POST /devices` and `DELETE /me/devices/{device_id}`, spent after the body is checked and before any database work, so registering and revoking in a loop is bounded (DECISIONS Revision 43); it also covers `POST /devices/{device_id}/key-packages`, spent once the packages are read and before any database work, and `GET /devices/{device_id}/key-packages/count` (DECISIONS Revision 47). `key_package_claim` covers `POST /users/{user_id}/key-packages/claim`, by caller and then by pair (caller, target), both spent after the path id and the body are read and before the first statement, so every refusal spends one of each; the pair's rule cannot say 5 a day, since `per_hour` is at least 1, so it allows 5 at once and then one an hour; it counts `sn_rate_limited_total{action="key_package_claim"}`. `note` covers `PUT /me/note`, checked after the text, so a refused text spends nothing; it answers 429 with the sentence "You have changed your note often. Try again in N minutes." and Retry-After, and counts `sn_rate_limited_total{action="note"}`; `like` also covers `PUT` and `DELETE` of `/notes/{note_id}/like`, `graph_read` covers `GET /notes` and `GET /me/note/likes`, and `post_delete` covers `DELETE /me/note`. `block` covers `PUT` and `DELETE` of `/me/blocks/{user_id}` and `/me/mutes/{user_id}`, checked before anything else, so a refused target, a missing id and an unparsable one spend alike; it is apart from `follow` because blocking is a safety action (DECISIONS Revision 41). `event_views` covers `POST /events/views`, keyed by session and held by `sn-events` itself rather than the shared limiter, one request every 2 s after a burst of 30; a client batching up to 100 reports every 10 s never meets it. It is checked after the body is read and parsed, so a malformed body is 400 whatever the budget (section 4.2.9). It answers 429 `rate_limited` with Retry-After and counts `sn_rate_limited_total{action="event_views"}` (DECISIONS Revision 27). `notice_ceiling` covers every `POST /notices` together, held by `sn-safety` itself rather than the shared limiter and checked after the `notice` rule, so a sender past that rule spends nothing of it; a flood from any number of addresses stores at most 1,470 notices a day, about 34.7 MB at the largest row of 23,625 bytes; while a flood holds it, every sender answers 429 (DECISIONS Revision 40).

Abuse limits enforced in SQL (design choices):

- Users younger than 24 hours are checked against `follow_new_user` instead of `follow` by the in-memory limiter (half the rate), and cannot start message requests (`Graph::may_message`, in SQL).
- At most 7,500 followees per user, counted with the user's pending outgoing follow requests, so an approval never passes it, and at most 1,000 pending outgoing follow requests. A follow or request past either answers 409 `conflict` with `extra` `{"limit":"followees"}` or `{"limit":"follow_requests"}`; the count and the insert run under the follower's advisory lock (7008), taken after the users rows, so parallel follows cannot pass it. An approval and a request converting when its target turned public take the same lock and add a follow only in the transaction that deleted the request, so they never raise the count, and a converting request passes even at the cap.
- At most 50 posts per user that are processing or failed (maintainers' ruling): `POST /posts` beyond that answers 409 `conflict` with `extra` `{"limit":"unpublished"}`, even for a post whose media are all ready, counted under the author's advisory lock (7005) like the rule below. The rule below is checked first, so an author over both gets its 429.
- At most 30 posts per user in any 24 hours, including stories, counted in SQL by `sn-social` at `POST /posts` (429 `rate_limited`). Every post created in the window counts, whatever its state, so a deleted post still counts, and so does one failed for a cause in the user's file; a post failed for a server side cause (media code `timeout`, `killed` or `internal`, or stranded by `posts.sweep`) does not (maintainers' ruling, revision 22). The count and the insert run under the author's advisory lock (7005), so parallel requests cannot pass it.
- A suspended user's sessions end, and they cannot sign in.
- The pending deletion rule is enforced by `session_layer` (section 4.4.4).

### 4.13 Configuration

`/etc/snd/config.toml` is read once at start. Environment overrides: `SND_DATABASE_URL` overrides `database.url`, and `SND_MIGRATE_DATABASE_URL` overrides `database.migrate_url`, so secrets need not be in the file. Unknown keys are an error.

Validation at start:

- `cli_node_id != node_id`, and both are below 1024.
- `limits` holds exactly one rule for each (action, key) row of section 4.12 and no other, each with `per_hour >= 1` and `burst >= 1`.
- `media.allow_weak_sandbox = true` is refused when `cfg!(target_os = "linux")` and `environment` is `production`, which is the default when the key is absent. `node_id` only keeps generated ids apart between nodes and says nothing about production. On other targets the setting is accepted, and there it means decoders run unconfined with the developer's rights: it is for development only (section 4.9.5). With the setting false, `snd serve` refuses media unless `sandbox::level()` is `Full`, which needs a kernel with Landlock ABI 3 or later (Linux 6.2 or later).
- `http.source_url` is non-empty (AGPL-3.0 section 13).
- `auth.signup_resume_minutes` is from 1 to 60. `media.max_video_duration_ms` is from 1,000 to 600,000 and `auth.identity_reset_session_hours` from 1 to 168; `GET /meta` publishes both (`limits`), with `auth.signup_resume_minutes`, so the screens say them without a typed figure.
- `rank.records_days` is from 1 to 90 and is required when `rank.enabled` is true (the start is refused naming the key); it is ignored when ranking is off. It is how long the files of the ranking may stand: a model whose oldest file in `rank.model_dir` is that many days old or more is not used, at start or at any later request, so the records a model was trained on do not outlive what the notice says of them.
- `rank.budget_ms` is from 10 to 5,000; `[rank.value_model]` names all of `completion`, `rewatch`, `share`, `comment`, `fast_skip` and `not_interested` or the file does not parse, and `save` defaults to 0. Whether the weights have the right sign, and whether `rank.model_dir` holds a model, is checked when stage 2 loads, not when the file is read: a failure there does not stop the server, it serves the plain feeds (section 4.7.3).
- `hub.max_connections` is from 1 to 1,000,000 and `hub.unconfirmed_close_minutes` from 1 to 1,440, what `sn_hub::HubConfig::new` takes; the `[hub]` table may be left out, its keys then 20,000 and 10.

One `snd serve` process per storage root and database. The marks that make a second `PUT` or complete of a busy upload answer 409 live in that process's memory, so two server processes on one database would not see each other's marks. Deployment runs exactly one. A second process with the same `node_id` is refused by its node lock (section 4.2.1); one with another node id is not, and stays outside the design.

```rust
#[derive(Clone, Debug, serde::Deserialize)] #[serde(deny_unknown_fields)]
pub struct Config { pub node_id: u16, pub cli_node_id: u16, pub http: HttpConfig, pub database: DatabaseConfig, pub storage: StorageConfig,
                    pub media: MediaConfig, pub feed: FeedConfig, pub chat: ChatConfig, pub rank: RankConfig, pub auth: AuthConfig,
                    pub limits: Vec<RateRule>, pub safety: SafetyConfig, pub log: LogConfig }
pub struct HttpConfig { pub listen: std::net::SocketAddr, pub metrics_listen: std::net::SocketAddr, pub public_origin: String,
                        pub source_url: String, pub max_json_body_bytes: usize, pub body_read_timeout_ms: u64,
                        pub max_connections: usize, pub dev_serve_media: bool }
pub struct DatabaseConfig { pub url: String, pub migrate_url: Option<String>, pub max_connections: u32,
                            pub statement_timeout_ms: u64, pub idle_in_transaction_timeout_ms: u64, pub acquire_timeout_ms: u64 }
pub struct StorageConfig { pub root: std::path::PathBuf, pub public_media_prefix: String }
pub struct MediaConfig { pub video_enabled: bool, pub ffmpeg: std::path::PathBuf, pub ffprobe: std::path::PathBuf, pub max_image_bytes: u64,
                         pub max_video_bytes: u64, pub max_attachment_bytes: u64, pub max_archive_bytes: u64, pub max_video_duration_ms: u32,
                         pub max_image_pixels: u64, pub image_widths: Vec<u32>, pub jpeg_quality: u8, pub image_workers: usize,
                         pub video_workers: usize, pub worker_memory_limit_bytes: u64, pub worker_cpu_seconds: u64, pub av1_enabled: bool,
                         pub quota_daily_bytes: u64, pub quota_total_bytes: u64, pub max_open_media_per_user: u32,
                         pub max_open_uploads_per_user: u32, pub upload_idle_timeout_ms: u64, pub upload_idle_expiry_minutes: u32,
                         pub max_running_media_jobs_per_user: u32, pub allow_weak_sandbox: bool, pub min_free_disk_percent: u8 }
pub struct FeedConfig { pub ranked_enabled: bool, pub timeline_capacity: usize, pub fanout_follower_threshold: u32, pub timeline_cache_bytes: u64,
                        pub timeline_idle_days: u32, pub counter_flush_ms: u64, pub event_flush_ms: u64,
                        pub ranked_window_hours: u32, pub reels_window_days: u32 }
pub struct RankConfig { pub enabled: bool, pub model_dir: String, pub budget_ms: u64, pub value_model: Option<ValueModelConfig> }   // `[rank]` may be left out: off, "", 150, none
pub struct ValueModelConfig { pub completion: f64, pub rewatch: f64, pub share: f64, pub comment: f64, pub save: f64 /* default 0 */, pub fast_skip: f64, pub not_interested: f64 }
pub struct ChatConfig { pub enabled: bool, pub max_devices_per_user: u32, pub max_group_members: u32, pub key_package_target: u32,
                        pub message_retention_days: u32, pub max_application_bytes: usize, pub max_commit_bytes: usize,
                        pub max_welcome_bytes: usize, pub max_adds_per_commit: u32, pub message_body_limit_bytes: usize,
                        pub ws_push_max_bytes: usize, pub certificate_days: u32 }
pub struct AuthConfig { pub signup_mode: SignupMode, pub rp_id: String, pub rp_origin: String, pub session_absolute_days: u32,
                        pub session_idle_days: u32, pub session_rotate_hours: u32, pub argon2_m_kib: u32, pub argon2_t: u32,
                        pub argon2_p: u32, pub argon2_max_concurrent: usize, pub argon2_queue: usize, pub min_age_years: u8,
                        pub terms_version: i32, pub step_up_window_minutes: u32, pub identity_reset_session_hours: u32,
                        pub signup_resume_minutes: u32 }
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)] #[serde(rename_all = "snake_case")]
pub enum SignupMode { Open, Invite, Closed }
pub struct RateRule { pub action: RateAction, pub key: RateKeyKind, pub per_hour: u32, pub burst: u32 } // RateAction, RateKeyKind: section 4.2.1
pub struct SafetyConfig { pub deletion_grace_days: u32, pub export_ttl_days: u32, pub audit_retention_days: u32,
                          pub report_retention_days: u32, pub notification_retention_days: u32, pub evidence_hold_days: u32 }
pub struct InstantsConfig { pub archive_days: u32 } // 1 to 365, default 365; published in GET /meta as instants_archive_days
pub struct LogConfig { pub level: String, pub json: bool }
```

`deploy/config.example.toml`. These are the defaults, and every value is the design choice named in this document:

```toml
node_id = 1
cli_node_id = 2
limits = [
  { action = "signup", key = "ip", per_hour = 5, burst = 2 },
  { action = "login", key = "ip", per_hour = 30, burst = 10 },
  { action = "login", key = "name", per_hour = 10, burst = 5 },
  { action = "recover", key = "ip", per_hour = 10, burst = 3 },
  { action = "recover", key = "name", per_hour = 5, burst = 2 },
  { action = "step_up", key = "user", per_hour = 10, burst = 5 },
  { action = "post", key = "user", per_hour = 10, burst = 10 },
  { action = "comment", key = "user", per_hour = 60, burst = 20 },
  { action = "like", key = "user", per_hour = 300, burst = 60 },
  { action = "follow", key = "user", per_hour = 100, burst = 30 },
  { action = "follow_new_user", key = "user", per_hour = 50, burst = 15 },
  { action = "report", key = "user", per_hour = 30, burst = 10 },
  { action = "notice", key = "ip", per_hour = 20, burst = 5 },
  { action = "upload", key = "user", per_hour = 60, burst = 20 },
  { action = "chat_send", key = "user", per_hour = 1200, burst = 120 },
  { action = "conversation_create", key = "user", per_hour = 30, burst = 10 },
  { action = "key_package_claim", key = "user", per_hour = 120, burst = 30 },
  { action = "key_package_claim", key = "pair", per_hour = 1, burst = 5 },
  { action = "search", key = "user", per_hour = 600, burst = 60 },
  { action = "feed", key = "user", per_hour = 3600, burst = 120 },
  { action = "export", key = "user", per_hour = 1, burst = 1 },
  { action = "graph_read", key = "user", per_hour = 600, burst = 120 },
  { action = "post_delete", key = "user", per_hour = 60, burst = 20 },
]
[http]
listen = "127.0.0.1:8080"
metrics_listen = "127.0.0.1:9091"
public_origin = "https://app.example.org"
source_url = "https://example.org/source"
max_json_body_bytes = 65536
body_read_timeout_ms = 10000
max_connections = 512
dev_serve_media = false
[database]
url = "postgres://snd_app@127.0.0.1:5432/snd"
# migrate_url comes from SND_MIGRATE_DATABASE_URL, role snd_owner
max_connections = 16
statement_timeout_ms = 5000
idle_in_transaction_timeout_ms = 30000
acquire_timeout_ms = 2000
[storage]
root = "/var/lib/snd"
public_media_prefix = "https://media.example.org/m/"
[media]
video_enabled = true
ffmpeg = "/usr/bin/ffmpeg"
ffprobe = "/usr/bin/ffprobe"
max_image_bytes = 31457280
max_video_bytes = 536870912
max_attachment_bytes = 104857600
max_archive_bytes = 1073741824
max_video_duration_ms = 60000
max_image_pixels = 50000000
image_widths = [1080, 640, 320]
jpeg_quality = 82
image_workers = 4
video_workers = 2
worker_memory_limit_bytes = 536870912
worker_cpu_seconds = 35
av1_enabled = false
quota_daily_bytes = 2147483648
quota_total_bytes = 21474836480
max_open_media_per_user = 10
max_open_uploads_per_user = 20
upload_idle_timeout_ms = 30000
upload_idle_expiry_minutes = 60
max_running_media_jobs_per_user = 2
allow_weak_sandbox = false
min_free_disk_percent = 5
[feed]
ranked_enabled = true
timeline_capacity = 300
fanout_follower_threshold = 10000
timeline_cache_bytes = 536870912
timeline_idle_days = 7
counter_flush_ms = 1000
event_flush_ms = 1000
ranked_window_hours = 72
reels_window_days = 7
[chat]
enabled = true
max_devices_per_user = 8
max_group_members = 64
key_package_target = 100
message_retention_days = 30
max_application_bytes = 65536
max_commit_bytes = 524288
max_welcome_bytes = 524288
max_adds_per_commit = 64
message_body_limit_bytes = 2097152
ws_push_max_bytes = 262144
certificate_days = 14
[hub]                                   # may be left out: these are the defaults
max_connections = 20000                 # 1 to 1,000,000; one client address holds a tenth
unconfirmed_close_minutes = 10          # 1 to 1,440
[rank]                                  # may be left out: these are the defaults
enabled = false                         # stage 2 ranking (section 4.8.5); off until its gate passes
model_dir = ""                          # user_vectors.snv, item_vectors.snv, model_<event>.txt
budget_ms = 150                         # 10 to 5,000: what ranking one request may spend before the plain feed answers
# records_days = 14                     # 1 to 90, required when enabled: the days after which the oldest model_dir file is no longer used
# [rank.value_model]                    # completion, rewatch, share, comment, fast_skip, not_interested; save defaults to 0
[auth]
signup_mode = "invite"
rp_id = "app.example.org"
rp_origin = "https://app.example.org"
session_absolute_days = 90
session_idle_days = 30
session_rotate_hours = 24
argon2_m_kib = 19456
argon2_t = 2
argon2_p = 1
argon2_max_concurrent = 4
argon2_queue = 16
min_age_years = 16
terms_version = 1
step_up_window_minutes = 10
identity_reset_session_hours = 24
signup_resume_minutes = 10
[instants]
archive_days = 365
[safety]
deletion_grace_days = 30
export_ttl_days = 7
audit_retention_days = 1095
report_retention_days = 1095
notification_retention_days = 180
evidence_hold_days = 90
[log]
level = "info"
json = true
# Every key below is commented in the shipped example.
[operator]
# name, postal_address, privacy_contact, supervisory_authority_name, supervisory_authority_url,
# country, eu_representative, dpo_contact
```

The `[operator]` section says who runs the instance (the controller of the personal data). The software cannot know this, so it is never in the source tree. All keys are text, may be left out, and are public (`GET /meta`). Limits: name 200 characters, postal address 500 and eu_representative 500 (line breaks allowed in these two only), supervisory authority name 200, country 100, privacy contact and DPO contact 254 (an email address, a `mailto:` address or an `https://` address), supervisory authority URL 2048 (`https://` only); a control character is refused, and a single line field refuses the line and paragraph separators (U+2028, U+2029). Three more keys: `transfers` (500 characters, where data goes outside the European Economic Area and the safeguard used, or `none` when the servers and every provider are inside it), `contact_languages` (200) and `processors` (500, optional, the providers that handle data for the operator). The rule: when `environment` is `production`, whatever `auth.signup_mode` is, `snd serve` refuses to start unless name, privacy contact, supervisory authority name, country, transfers and contact_languages are given, a value counting as given only when it holds a letter or a digit. A field that holds a zero width space, a bidirectional control or another invisible character is refused in every mode, except that U+200E and U+200F (the left to right and right to left marks) are accepted directly after a visible character that is not a space, once, so a bracket after Arabic text keeps its place; a value must still hold a letter or a digit. The zero width non joiner and joiner (U+200C, U+200D) are accepted only after a letter (skipping the combining marks directly before it) and before a letter or a combining mark, by Unicode general category, so never at an end, never doubled, never next to a space and never between marks that have no base letter, which keeps Persian, Urdu, Kurdish, Hindi, Bengali and similar words. A variation selector (U+FE00 to U+FE0F, U+E0100 to U+E01EF) is accepted only right after a character that can take one, which keeps emoji and some Japanese names: a character of general category So, Sk or Sm, or an ideograph (U+3400 to U+4DBF, U+4E00 to U+9FFF, U+F900 to U+FAFF, U+20000 to U+3FFFF). After a Latin or other letter, a digit, punctuation or a mark it changes nothing and is refused. U+2028 and U+2029 are refused in every field, the multi line ones included. The category comes from `unicode-properties` (feature `general-category`), a crate already in the production build through the database driver, so the crate count stays 288. `serve_on` runs the same check as `serve`, so a test harness cannot start a production node without them. The error names each missing key; and its error names each missing key; on a development node with sign up not closed it starts, logs one warning naming them, and the privacy notice shows the banner "This instance has not published its operator details". The web app shows every value as text and makes a link only from `https` or `mailto`.

`limits` is a top level key, so it stands before the first table header; it holds the 21 rows of section 4.12.

`deploy/dev.toml` differs from the example as follows:

- `public_origin = "http://localhost:5173"`, `dev_serve_media = true`, `public_media_prefix = "http://localhost:8080/m/"`
- `storage.root = "./var"`
- `database.url = "postgres://snd_app@127.0.0.1:5433/snd"`; the password comes from `SND_DATABASE_URL`, which the developer sets from their own a file kept outside the repository, and `SND_MIGRATE_DATABASE_URL` likewise
- `ffmpeg` and `ffprobe` taken from PATH (`"ffmpeg"`, `"ffprobe"`)
- `allow_weak_sandbox = true`, `signup_mode = "open"`, `rp_id = "localhost"`, `rp_origin = "http://localhost:5173"`
- `environment = "development"`, which is what allows the weak sandbox on Linux; `node_id = 1000` and `cli_node_id = 1001` only keep generated ids apart from a production node's

`deploy/bench.toml` differs from the example only in `environment = "development"`, `node_id = 1000`, raised login, recover and feed limits for P1 and P9, and `signup_mode = "open"`.

### 4.14 Observability

- **Logs:** `tracing`, one JSON line per event to stdout, collected by journald. Every request gets a request id (16 random bytes, hex) in a span and in the `X-Request-Id` response header. Never logged: cookies, tokens, passwords, recovery codes, recovery keys, identity seeds, key packages, MLS bodies, report plaintext, upload bytes, email addresses, message content and client internet addresses (the request span holds the request id and the method only). Logs can name a user number, so they are kept 30 days at most: `snd.service` writes to the journal namespace `snd` (`LogNamespace=snd`), whose `deploy/journald@snd.conf` sets `MaxRetentionSec=28day` and `MaxFileSec=1day`, so that journald closes a file a day and deletes whole files (28 days of kept files, a day for the file that holds the oldest line and a day of slack come to the 30 days), and Caddy's own log rolls a file every `roll_interval 24h` and drops it after `roll_keep_for 672h` (an error line there can carry an internet address; the shipped Caddyfile writes no per request log). snd writes no log file of its own, so the retention is a deploy setting the operator must keep (runbook section 12). A test greps the captured logs of the integration suite for marker strings (THREAT-MODEL `no_secrets_in_logs`).
- **Metrics:** on `127.0.0.1:9091/metrics`, Prometheus text, from `sn_core::Metrics`. Names, all prefixed `sn_`, which the caller writes in full (the registry adds no prefix):
  - HTTP and database: `http_requests_total{route,status}`, `http_request_duration_us{route}` (histogram), `db_pool_in_use`, `db_query_duration_us{op}`
  - Graph: `graph_bitmap_rebuilds_total` (follower bitmaps read from PostgreSQL because none was cached)
  - Feed and events: `feed_build_total{source}`, `feed_timelines_cached`, `feed_fanout_inserts_total`, `feed_fanout_failures_total`, `feed_follower_cache_total{outcome}` (hit, miss, big), `feed_bus_lagged_total`, `events_dropped_total`
  - Jobs: `jobs_claimed_total{kind}`, `jobs_completed_total{kind}`, `jobs_failed_total{kind}` (every recorded failure), `jobs_retried_total{kind}`, `jobs_dead_total{kind}`, `jobs_lease_lost_total{kind}` (a heartbeat, complete or fail found the lease gone), `jobs_dead_hook_failures_total{kind}`, `jobs_shutdown_dropped_total{kind}` (jobs still running at the shutdown drain limit, dropped), `jobs_shutdown_abandoned_total{kind}` (dropped jobs still not gone a drain limit later; expected 0), `jobs_queue_depth{kind}` (a gauge the runner sets at each reap tick, every 30 s, from a count of ready jobs of its handlers' kinds, so it is a snapshot that lags by up to 30 s; the count is linear in the backlog, reads `jobs_ready` under a custom plan, and under a forced generic plan is a sequential scan of the whole table with a sort); the kind label is `unknown` for a job of a kind the queue never claimed or ran
  - Media: `media_processing_duration_us{kind}`, `media_worker_exit_total{code}`, `media_sandbox_weak` (gauge)
  - WebSocket and chat: `ws_connections`, `ws_frames_sent_total{t}`, `ws_queue_full_total`, `ws_frames_too_big_total`, `ws_session_check_failures_total`, `ws_session_check_panics_total`, `ws_session_check_warnings_total`, `ws_handler_panics_total{handler}`, `ws_clock_restarts_total`, `chat_messages_total{content_type}`, `chat_epoch_conflicts_total`, `chat_removal_pending_total`
  - Abuse and safety: `rate_limiter_keys` (gauge, the keys the rate limiter tracks, set after each sweep, every 60 s), `rate_limited_total{action}`, `quota_exceeded_total{quota}`, `auth_failures_total{method}`, `urgent_reports_total`
  - Password hashing gate: `auth_hash_running` (gauge, hash places in use, never above `auth.argon2_max_concurrent`), `auth_hash_waiting` (gauge, requests queued for a hash place, never above `auth.argon2_queue`), `auth_hash_refused_total` (logins and sign ups refused with 429 because every gate place was held). A request that holds a gate place while it still looks up its user is in neither gauge.
  - Failed login burst alert: `auth_burst_pending` (gauge, names waiting for their check, never above 4,096), `auth_burst_checks_total` (checks run), `auth_burst_dropped_total` (names dropped because the set was full), `auth_burst_check_failed_total` (check tries that failed and were retried or given up)
  - Host: `disk_free_bytes{path}`, `sn_audit_chain_broken` (gauge: -1 until the process's first verification, then 0 or 1), `process_resident_bytes` (gauge, the resident set of `snd serve` from `/proc/self/status`, set at each scrape; Linux only, absent elsewhere)
  - Registry: `metrics_conflicts_total`, always rendered, counting the series a release build refused for an invalid name or label, a type clash or a clash with a histogram's `_bucket`, `_sum` or `_count` (a debug build asserts instead); expected to stay 0
- **Alerts** (operator side, design choices): `/readyz` failing for 2 minutes; a `jobs_dead_total` increase; a `jobs_dead_hook_failures_total` increase; an `auth_burst_dropped_total` increase, which means the pending set of the failed login burst alert was full and some users' burst checks were dropped (THREAT-MODEL R-15); `sn_audit_chain_broken = 1`; `sn_audit_chain_broken = -1` for more than 25 hours; an `urgent_reports_total` increase, which pages the on-call human; `media_sandbox_weak = 1` in production; disk free below 15 percent; `process_resident_bytes` above 2 GiB for 15 minutes, twice the caches' budget of section 3.6 (`deploy/snd.service` carries the same note); peak egress above 600 Mbit/s for 15 minutes (the CDN trigger); p99 of the home feed above the `PERFORMANCE.md` target for 15 minutes; `ws_session_check_failures_total` rising for 5 minutes, since open sockets are then unconfirmed and close with 1013 after `hub.unconfirmed_close_minutes`.
  The rules are `deploy/alerts/snd.rules.yml`, in Prometheus format: one rule for each entry above, and two more for the backups of section 6.3 (a backup unit in the failed state, and `pg_stat_archiver` counting failed archive attempts). `/readyz` is probed at `/api/v1/readyz` through Caddy's path or at 127.0.0.1:8080 directly. Disk free is a percentage, so the rule reads the filesystem size from node_exporter; the home feed rule uses the 25 ms ranked target, since the histogram has no mode label. The two job alerts also fire for the first dead job of a kind: those counters are registered the first time a job of that kind dies, so their first sample is already 1 and `increase` alone would miss it. The expressions have not run against live series.
- **SLOs** (design choices): `/api/v1` availability 99.5 percent per 30 days; home feed p99 as in `PERFORMANCE.md`.

### 4.15 Failure behaviour

| Dependency | Slow | Dead | Lying or wrong |
|---|---|---|---|
| PostgreSQL | statement timeout 5 s and pool acquire timeout 2 s answer 503 `unavailable` | `/readyz` 503, all writes fail, the job runner backs off 1 s to 30 s | n/a (trusted) |
| Disk full | | `POST /uploads` and a `PUT` whose write fails for lack of space answer 503 `unavailable` with `Retry-After: 60` (a `PUT` keeps the bytes written before the failed chunk), jobs fail retryable, blob.gc continues | |
| Upload client | a `PUT` body silent for `media.upload_idle_timeout_ms` (30 s) ends as a broken body and frees the upload; a connection that never finishes its headers never reaches the handler and is left to the HTTP server's header and request timeouts: the headers must arrive within 10 s, and on every other route the whole body within `http.body_read_timeout_ms` (10 s), or it answers 400 `bad_request` | | |
| Media worker | wall timeout kills it, retried once | spawn failure is retryable | output is untrusted: sizes and dimensions re-checked by the parent; only plain file names inside `out/` accepted |
| ffmpeg or ffprobe | wall timeout, retried once | missing binary: video uploads refused at `POST /uploads` with 503, `video_enabled` false in `/meta` | probe JSON parsed defensively, any missing field is `corrupt` |
| WebSocket client | 256 frame or 2 MiB queue per socket, then close 4001; a write waits only until the socket is told to close or the idle limit; a handler that does not keep up fills a 16 frame inbox, then close 1008; a panic in on_connect or on_frame closes 1011, a slow on_connect 1013 | disconnect cleans hub state; at shutdown a socket that takes no close frame is dropped after 5 s | malformed frame closes with 1003; foreign device closes with 4003; an ended session closes with 4002 at the next answered check; with no answered check for 10 minutes, 1013 spread over 60 s |
| Social event bus | | | a lagged receiver clears in-memory feed state |
| Device change hook | | lost on a crash | `chat.reconcile` recreates pending adds and removals from the device table every minute |
| Clock | | | IdGen waits up to 1 s for a backward step, else `ClockBehind` and 503; leases use PostgreSQL's `now()` |

Nil and empty inputs are traced as their own paths. An empty followee list gives an empty feed page with the popular users suggestion (PRD section 6), not an error. An empty `media_ids` is 422. An empty `post_ids` on SSE is 422. An empty `limits` list in configuration is a start error.

## 5. Alternatives considered

Each row is one major choice; the ADR carries the full record.

| Choice | Picked | Rejected | Why the rejected one lost |
|---|---|---|---|
| Do nothing | Build | Recommend Pixelfed or Loops | Neither offers end-to-end encrypted chat or a performance number; both are PHP with federation cost |
| Runtime | tokio multi thread, axum | thread per core (monoio, glommio, compio) | monoio and glommio do not run on Windows; naive io_uring swaps gain 1.06 to 1.10x (ADR-4) |
| Durable store | PostgreSQL 18 | SQLite | one writer at a time (ADR-5) |
| Database roles | owner for migrations, app role for serving | one superuser role | the audit log's append-only rule needs a role that cannot delete (ADR-33) |
| Hot cache | in process | Redis | Redis 8 is RSALv2, SSPL or AGPL; an extra process for one machine (ADR-6) |
| Feed | fan-out on write in memory | SQL pull on read | cost per read grows with followee count (section 4.7.2, ADR-17) |
| Feed order | publish time feed id | creation id | a late ready video sank (ADR-35) |
| Blob store | local filesystem behind a trait | RustFS or SeaweedFS from day one | an extra process; presigned multipart not needed yet (ADR-9) |
| Decoder isolation | child process with Landlock and seccomp | separate OS user | needs a setuid helper or root; Landlock and seccomp work as the same user (ADR-32) |
| Image format | JPEG | AVIF via ravif | build cost, unmeasured encode speed (ADR-11) |
| Chat crypto | MLS via OpenMLS | Signal protocol via libsignal | unsupported outside Signal, [no WebAssembly target](https://github.com/signalapp/libsignal) (ADR-12) |
| Device trust | certificates from a user identity key | the server's device registry | the registry is the server vouching for itself (ADR-31) |
| Chat ordering | server seq with epoch CAS | client side vector clocks | MLS needs one commit order per epoch (ADR-13) |
| Rejoin | re-add by a member device | external commit | external joins need a published GroupInfo and a wider authorisation rule (ADR-39) |
| Realtime | WebSocket and SSE | WebTransport | Rust `h3` is "still very experimental" (ADR-8) |
| Ranking | staged; ranked default logs, non-profiled modes log nothing about the viewer | learned ranker at launch | no data to train on (ADR-18, ADR-46) |
| Jobs | PostgreSQL table | apalis | one table and one query (ADR-21) |
| Metrics, rate limits | hand written in sn-core | metrics crates, governor | each under 300 lines (ADR-25) |

## 6. Cross-cutting concerns

### 6.1 Security

`THREAT-MODEL.md` owns security. The design hooks are:

- a separate media origin with no cookies and a single allowed CORS origin
- Origin checks on writes, WebSocket and SSE
- 404 for invisible objects
- sandboxed decoders
- `snd_app` cannot rewrite the audit log
- device certificates
- the CSP of section 4.6

### 6.2 Privacy and retention

| Data | Retention | Deletion path |
|---|---|---|
| User, posts, comments, likes, follows | until deleted by the user or moderation | `user.purge` after the 30 day grace period |
| Original uploads | until processing ends | removed from staging; only renditions are kept |
| Unattached media, unregistered ciphertext | 24 hours | `upload.gc` |
| Failed media | 7 days | `upload.gc` |
| Upload rows | 7 days after finishing | `upload.gc` |
| Sessions | 90 days absolute; rows 30 days after ending | `sessions.prune` |
| Notifications | 180 days | `notifications.prune` |
| Profiled impressions, views, engagements | 90 days | partition drop |
| Non-profiled impressions and views | stored only as hourly counts per surface and mode in `feed_totals`, 90 days | deleted by `ensure_event_partitions` |
| Chat messages (ciphertext) | until all devices ack, at most 30 days | `chat.gc` |
| Welcomes | until fetched, at most 30 days | `chat.gc` |
| Chat attachments (ciphertext) | 30 days | `chat.gc` |
| History transfers | 7 days or the first fetch | `devices.gc` |
| Revoked devices | 30 days after revocation, while nothing still names them | `devices.gc` |
| Backups | until replaced, deleted or purged | user, purge |
| Reports, moderation actions, statements | 3 years (lawyer question 1) | `reports.prune` |
| Evidence holds | `safety.evidence_hold_days` (90 by default) from the moderator's preserve action; this version has no way to extend a hold | `blob.gc` keeps held blobs and deletes hold rows whose `until` has passed |
| Audit log | 3 years | `audit.prune` |
| Exports | 7 days | `exports.expire` |
| Birth month | never stored; a minor's `adult_from` (the date they turn 18) is kept until that date passes | `users.adult_date` replaces it with 1970-01-01 within a day of that date (it runs daily); an adult at sign up stores 1970-01-01 |
| IP addresses | never stored; held in memory by the rate limiter and the hub | process restart |
| Off-site copies | WAL and base backups 30 days; deleted blob files removed from the off-site mirror 7 days after local deletion | operator scripts (section 6.3) |

Purge order for a user (`user.purge`):

1. memberships and pending rows (sn-chat), before the devices: the device delete cascades away `conversation_devices`, so afterwards no pending removal could name the leaves of the purged user and the other members would keep them in the tree. The pending removals have no foreign key to `devices` and survive it. A direct conversation that stays for the other member (ADR-51) gets the key of the conversation id as 8 bytes big endian then 8 zero bytes in place of its `direct_key`, which held both user ids; a real key never ends in 8 zero bytes, since no user id is 0. `Chat::purge_user` cannot tell the wrong order from a user who never had a device, so the order is held by the purge itself
2. devices, key packages, backups, history transfers and identity (sn-devices)
3. posts with their media released, comments, likes, not interested rows, and the notifications about the user's posts with the like and comment notifications the user caused (sn-social), in one transaction for the one user in this lock order: the user's `users` row `FOR UPDATE` and no other `users` row; the user's posts `FOR UPDATE` in ascending id order; their media released in ascending id (a post delete, a settle and a create take the author's `users` row `FOR KEY SHARE` before their posts, so the purge waits for them and never meets them in a circle, DECISIONS Revision 50); the comments the user wrote or that are on the user's posts, locked in ascending id order and deleted; likes and not interested marks; the notifications, locked in ascending id order and deleted; the posts' counter rows, locked in ascending post id (the counter flush's order) and deleted; then the posts. Comments come before notifications because a comment delete takes the comment and then its notification, and a post delete, a moderation removal or a story expiry takes the post, its media and then its notifications in ascending id order; the moderation hooks take the owner's `users` row before any content (DECISIONS Revision 35)
4. follows, requests, blocks, mutes, notifications, counters (sn-graph)
5. media assets and uploads (sn-media)
6. reports made: reporter_id set NULL (sn-safety)
7. impressions, views and engagements the user made, written or buffered (`EventLog::purge_user`, sn-events): it ends every live request id of the user first and remembers the user as purged for 2 hours, so nothing of theirs arriving later is stored, then drops the buffered rows, then deletes the stored ones; it waits for at most one flush in flight, which holds the lock for at most its budget of 10 s and leaves the rest owed: measured 4.7 s behind a lock, 9.8 s behind a flush that keeps moving, 9.7 s behind a flush repairing (section 4.2.9). Outside that bound: the commit of the flush's last statement (a commit time deferred trigger is not cut by the statement timeout), and a stored row of the user in a partition someone holds a lock on, which waits for that lock as long as it is held (the review measured about 20 s behind a 20 s lock). Not reached: rows in an expired partition the owner detached from its parent, which only the owner can do (section 4.3.7)
8. sessions, passkeys, recovery codes, the password, the identity and the link of a used invite (the invite row stays), then the `users` row (sn-accounts, `Accounts::purge_user`): it takes the user's row `FOR UPDATE` first, so a sign in waiting on it answers 401 after the purge, and deleting the row cascades to any row of steps 1 to 7 still naming the user

While an account is pending deletion (PRD R49, DECISIONS Revision 66 amended in review pass 2): its streams of section 4.5.2 end with its sockets at `DELETE /me`; another user's chat member lists, member briefs, `admin_user_id` and pending adds leave it out, and its unclaimed pending adds are dropped at the request; an export built meanwhile for another user lists it nowhere; its ready export stops being served and expires at the request; and a write that was in flight as the request committed finds the actor row locked and not active, and writes nothing. A request or restore is limited to 3 an hour per account, counted from `deletion.scheduled` and `deletion.cancelled` audit rows. `user_counters` still count a pending follower until the purge.

These columns keep the numeric id for their retention period, by design: `audit_log.actor_id`, `audit_log.object_id`, `moderation_actions.moderator_id`, `moderation_actions.target_owner_id`, `moderation_actions.target_id`, `reports.target_owner_id`, `reports.target_id`, `statements_of_reasons.user_id` and the `target_id` key inside `statements_of_reasons.body`, and for 90 days, until their partition is dropped, `feed_impressions.author_id` and `engagement_events.author_id`: the purge deletes the rows the user made as a viewer, not other viewers' rows that name the user as the author. `target_id` is kept beside `target_owner_id` because a report, a moderation action and a statement of reasons about a user are legal records (the Digital Services Act statement of reasons and the record of the decision) that must still say whom they were about for their retention of 3 years, which `reports.prune` ends; for a user target the two columns hold the same id, and for a post or comment target `target_id` is the content's id and `target_owner_id` the author's. These are the only places that keep a purged user's id apart from the audit log and the two 90 day columns; the purge test scans every column of every type and lets through exactly them. `audit_log.detail` is kept with its row for the same 3 years: it holds what the action names (passkey credential ids, device ids, session ids) as well as numeric user ids. The privacy notice says so. A job row lives 7 days after it finishes and keeps no purged id: the purge sets `jobs.owner_id` to NULL, takes the user's id out of the payload of the `moderation.decided` jobs of the decisions against them (`suspended`, `post_gone`), and the failure text of `user.purge` names no user (the server log line of a failed purge does, and the logs are kept 30 days at most, see the Logs bullet of section 4.14). Ciphertext already delivered to other users' devices cannot be deleted by the server, and the deletion confirmation says so.

### 6.3 Backup and restore

- **PostgreSQL:** continuous WAL archiving with `archive_timeout = 60` and a nightly `pg_basebackup`, both encrypted client side with `age` before upload to off-site storage and kept 30 days. Recovery point 60 s, recovery time 4 hours by hand (design choices). The rows of an Instant the author deleted (caption, opens, reactions, photo key, never the photo) stay in base backups for up to 30 days and in the WAL for up to 31, until those age out; a restore from them brings the rows back.
- **Blobs:** a nightly `restic` snapshot of `blobs/` (encrypted by restic), with snapshots older than 7 days forgotten and pruned, so a deleted file leaves the off-site copy within 7 days. The private files (`*.priv`, the photos of Instants) are excluded from the snapshot, so a deleted or released Instant photo is never in the off-site copy and a held one is kept on the server only; a restore brings back every Instant's row and no photo. Export archives (`*.tar`, `Ext::Tar`) are excluded too: an archive is a copy the user asked for, it holds the photos of the Instants the user had when it was made, it is removed from the server when its link expires, and it can be made again. Recovery point 24 h for media. RAID 1 covers one disk loss.
- The off-site provider is a processor and goes into the processing register.
- A restore drill runs before the beta and every 90 days.
- The files: `deploy/backup/snd-wal-archive` (`archive_command`: gzip, then `age`, then `rclone copyto --immutable`, so a segment is never replaced; a `<segment>.sha256` object holds the hash of the plaintext, so a segment PostgreSQL archives a second time after a crash succeeds when the content is identical and is refused, replacing nothing, when it differs), `snd-basebackup` (`pg_basebackup` as a tar stream with `-X fetch`, gzip, `age`, then a marker object written last, so a restore never takes a half uploaded file; the marker holds the WAL start segment), `snd-blobs-backup` (restic over `blobs/`, plus `audit_anchor.json` and `blob_key.secret`, which a database backup does not hold, then `forget --keep-within 7d --prune`), `snd-backup-prune` (base backups 30 days, WAL 31, but never the newest base backup that has its marker and never WAL from that backup's start segment, however old; with no such backup it deletes nothing and fails), `snd-wal-fetch` (the `restore_command`: exit 1 only for a segment that is not in the archive, exit 255 for every other failure so that recovery stops instead of promoting at the wrong point, PostgreSQL 18 documentation 19.5.5) and `snd-restore-drill` (the restore, on a machine that holds the age private key; the server never does; it writes a scratch configuration, has a timeout and fails unless the replayed WAL position reaches the newest archived segment). `deploy/tests/` runs these scripts against stand-in binaries and proves control flow only. Timers run the base backup at 02:30, the blob snapshot at 03:30 and the retention at 05:00. The steps, the checklist of what has not been run on Linux and the drill's timing record are in `docs/runbook.md`.

### 6.4 Operational burden

There is one systemd unit for `snd`, one for Caddy, and PostgreSQL from the distribution. Upgrades: `snd migrate`, then restart. A restart takes under 2 s (P11), and in-memory state rebuilds on demand. Migrations are additive within a release, so a destructive change ships in two releases.

### 6.5 Testing strategy

Three layers (ADR-24):

1. **Unit and property tests**, with no external service. They cover ids, config, the JSON extractor, the limiter, metrics, blob keys, the tar writer, the MLS header and key package parsers, the ffprobe JSON parser, the video check and argument builder, image processing in process, timeline logic, scoring, STREAM, and the whole `sn-mls` crate natively. Property tests use `proptest`.
2. **Integration tests**, which start with `sn_db::db_or_skip!()` and need only `SN_TEST_DATABASE_URL`: a superuser URL that carries its password. On the development machine that is `postgres://postgres:<password>@127.0.0.1:5433/postgres`, where `<password>` marks the superuser password the maintainers take from a file kept outside the repository when setting the variable; the marker appears only in this explanation and in the gate commands of the build plan, never in a configuration file, a script or an interface, and the password itself is never written into the repository. `test_db_with(test_path, migrator)` does exactly this:
   1. Connect as the superuser and take `pg_advisory_lock(727001)` before anything else, so concurrent test processes and worktrees serialise. Advisory locks are per database, so every worktree's `SN_TEST_DATABASE_URL` must name the same database (`postgres`); two URLs naming different databases would not exclude each other.
   2. Run `ensure_roles(su, "snd_owner_test", "snd_test", "snd_app_test", "snd_test")`. It creates roles only when missing and never alters an existing role, so the development roles `snd_owner` and `snd_app` and their passwords are never touched by tests.
   3. Make sure database `sn_test_meta` exists (owned by the superuser), holding `templates (name TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, last_used TIMESTAMPTZ NOT NULL)`.
   4. Let `h = migrations_fingerprint(migrator)[..12]`. If `sn_tmpl_<h>` exists without `IS_TEMPLATE` (the remains of a failed build), drop it `WITH (FORCE)`. If it does not exist, create it with owner `sn_owner`, run the migrations as `snd_owner_test` (which does `SET ROLE sn_owner`), and mark it `IS_TEMPLATE true ALLOW_CONNECTIONS false`. Then set its `last_used` to `now()`.
   5. Create `sn_test_<unix seconds, 10 digits>_<8 lower case hex>` from `sn_tmpl_<h>` with owner `sn_owner`. If a later step fails, this database is dropped before the error is returned.
   6. Drop every other template in `templates` whose `last_used` is more than one day old and whose name is exactly `sn_tmpl_` followed by 12 lower case hex digits (setting `IS_TEMPLATE false` first, then deleting its row); a row naming anything else is left alone. Drop `WITH (FORCE)` every database whose name matches `^sn_test_[0-9]{10}_[0-9a-f]{8}$` exactly and whose seconds are more than one hour old; `sn_test_meta` and every other name are never dropped.
   7. Unlock.
   8. On the new database, call `ensure_event_partitions()` when the function exists, because the template may be days old.
   9. Return pools as `snd_app_test` and as `snd_owner_test` (with `SET ROLE sn_owner` after connect).

   Several worktrees with different migration sets share one cluster safely. Each migration set has its own fingerprint and so its own template. A template another worktree still uses is refreshed on every use and is never more than a day stale. Each test gets a database of its own. A changed migration changes the fingerprint, so the template rebuilds by itself. Without the variable, tests print `SKIPPED` and pass; CI sets `SN_REQUIRE_DB=1`, so absence fails there.
3. **Video tests**, using `ffmpeg_or_skip`, with CI setting `SN_REQUIRE_FFMPEG=1`. The development machine has FFmpeg 9.1 on PATH.

WebAssembly: `wasm-bindgen-test` runs `sn-mls` in headless Chrome and Firefox. The runner is `wasm-bindgen-test-runner` from `wasm-bindgen-cli` =0.2.130 installed with `cargo install wasm-bindgen-cli --version 0.2.130 --locked --root .tools`, and selected with `CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=.tools/bin/wasm-bindgen-test-runner`; chromedriver and geckodriver must be on PATH, else the test prints `SKIPPED` (CI installs both). The dependency spike C2 ran the OpenMLS build in Chromium; Firefox is first run by CI at milestone 1, and Safari is tested by the maintainers by hand (PRD section 7). Web: vitest unit tests for stores and the API client.
Web client on phones (the build rules Mobile bar, DECISIONS Revision 21): the supported sizes are CSS viewports from 320 x 568 in portrait and 568 x 320 in landscape, up. The browser probes run the seven viewports of the Mobile bar, 320 x 568, 360 x 740, 390 x 844, 412 x 915, 844 x 390, 768 x 1024 and 1280 x 800, each also rotated. Inside the supported sizes every rule of the Mobile bar holds, including one scroll to a form's submit control with the on screen keyboard open. No media query on the height chooses a form's layout: the short screen layout (a window at most 500 px tall and at least 568 px wide) is a class the shell sets on the root element from the window's width and a believed height, never the current one, and the viewport meta sets `interactive-widget=resizes-visual`. A height that grows is believed at once, with a field focused or not. A height that shrinks is believed only when no field has focus and none has lost it in the last 2 s, once the size has been still for 100 ms. A rotation is a turn of the screen itself, read from `screen.orientation`, else from `window.orientation` and its `orientationchange` event (older Safari), else from the screen's shape; a change of width alone is never one. With a field focused, or within 2 s of focus leaving one, a rotation takes the largest of the height last believed in the new orientation, the screen's height in that orientation, the window's width before the turn and, once the window has resized, the window's height (a turn read from `orientationchange` before the window has its new size leaves the window's height out), and the rule above then believes a smaller height. Otherwise a rotation is measured once the resizes have been still for 100 ms, unless a field took focus or lost it by then, when it takes the same estimate. Moving between pages measures nothing. Known limits, each reproduced by the gate: a keyboard that shrinks the layout and is still open more than 2 s after focus leaves reads as a window resize, and the layout recovers when it closes (at 960 x 600, a keyboard still open 2.5 s after blur shows the short layout of a 960 x 270 window until it closes); a window made shorter while a field has focus keeps its layout until 2 s after focus leaves (1280 x 520 to 1280 x 480 on a desktop with the field focused); after a turn with a field focused, whether or not the keyboard is open, the estimate can be too tall, in a split screen or floating window and also full screen when the screen's short side is between 501 and about 556 CSS px, and is corrected 2 s after blur (D3: a 540 x 1200 phone whose landscape window is 484 px tall keeps the tall layout until then; a floating 600 x 500 window on an 800 x 1280 screen that turns while the window keeps its size takes 800 and is short again 2 s after blur); after a fold and an unfold in emulation it can be too short (D5: with the keyboard open, folded to 344 x 505 and unfolded to 841 x 303 where the screen follows the window, the width before the turn gives 344 and the short layout shows until the keyboard closes); in older Safari, when the resize comes before `window.orientation` changes, the width before the turn reads as the new width, and a turn with a field focused keeps the tall layout until 2 s after blur. All of it is proven in headless Chromium with both screen models, the screen following the window and the screen held as on a phone; no real keyboard, Safari or iOS was run. With both ways of standing in for a keyboard in headless Chromium, shrinking the layout viewport and shrinking only the visual viewport, nothing re-lays out when it opens; a real on screen keyboard, Safari and iOS are untested. Below the supported sizes (split screen windows such as 320 x 400 or 360 x 300, and rooms under 200 px tall) and at 200 percent zoom, the guarantees are no sideways scroll, nothing unreachable and the focused field's top in view; one scroll to the submit control is not promised.
Web client boot and the author's unpublished tiles: index.html preloads its boot file before any other file, and the boot file asks, as it starts and before kit does, for the root error page and the nodes of the route in the address bar with their files, so they load beside the root layout; the root layout's modules send the start GET /me and, when the browser last saw a signed in visitor, beside it the first data request of the screen opened (home feed, profile and then its first grid page, post, notifications). That mark is the `localStorage` key `signed-in` with the constant value `1`, set when GET /me answers a user and removed on sign out and when GET /me answers 401, only by a GET /me that no sign in or out overtook, in this tab or another; a storage that throws counts as no mark. In a browser whose mark matches its session, a signed out boot therefore sends exactly one GET /me, which answers 401, and no other request that needs a session; a signed in visitor whose storage was cleared loses the early request once. A browser whose mark says signed in while the session is gone (its cookie cleared, or the session ended on the server) sends the first data request once beside the start GET /me; both answer 401, the mark is removed and the reader is sent to sign in, so its next boot is that of a signed out browser. A start answer is used only when the GET /me that settles the start names the same account; a start GET /me that fails, or one replaced by a sign in or out, drops every start answer. A screen takes such an answer once, the first navigation drops the rest and the kept start GET /me, and the signed in layout's first check reuses the start GET /me once, only when it did not fail, so Try again and a return of the connection reach the server. On the author's own profile, the `unpublished` posts of the first grid page show as the first cells of the same grid as the published posts, in the same three columns and newest first. One list cannot name a group inside it, so instead of a list of their own the tiles are each described (`aria-describedby`) by the words "Processing and failed posts". A processing post is a tile linking to its post, with the badge "Processing". A post that publishes keeps its tile's cell, now holding its post, so no cell moves; when the first page does not carry the post (24 newer posts came first), the tile keeps its cell and its post is asked for by id (`GET /posts/{post_id}`), one request at a time per post: a 200 gives the cell to the post, a 404 lets the cell go, and any other answer or a lost request leaves the tile waiting, asked for again on the schedule of the watch below, after a 429 no sooner than its `Retry-After` whenever that 429 lands, even after the check stopped waiting for it; an ask unanswered after 60 s is aborted and asked again, so a waiting tile is asked for until a 200 or a 404, and a 200 or a 404 that lands late still settles it. The lists of first pages are applied in the order they were sent, whichever read sent them (the first load, the watch, the way back): a list that answers after a later one was applied is dropped, so a late answer never turns a published post back into a tile or brings a deleted one back. A tile whose state first changes through a later read of the first page (a post made in another tab) may move the cells after it, a known limit (layout shift 0.1039 at 1280x800 in the re-review of review pass 1); so may a new post made elsewhere taking the first cell and a tile deleted elsewhere leaving (0.0621 and 0.1851 at 390x844 on the way back, in the second re-review and in the revision's run of review pass 3 alike). A failed post is a tile without a link, with the badge "Failed", the words of its first failed medium's code (PRD section 6, "Processing failed on the server." when no medium carries a code) and a Delete control at least 44 px tall and wide, 8 px inside the tile (a tile under 60 px wide cannot hold 8 px on both sides: at 160 CSS px of screen, a 320 px screen at 200 percent zoom, a tile is 52 px and the end side inset is 0, without overflow) and named "Delete failed post: " followed by the tile's description; such a tile grows past a square to hold its words, and its row grows with it. Delete asks "Delete this post? This cannot be undone." and sends `DELETE /posts/{post_id}`, once per post while its request runs, several posts at once; a 204 or a 404 takes the tile away, reads the profile again for its counts and moves focus to the next failed tile's Delete, else to the profile heading; any other failure is said in an alert above the grid with the profile's words for it. A deleted post stays away from every first page sent before its delete finished, until a first page sent after it omits the post. A badge is words on a pill, never a colour alone. After Share the profile reads its first page again, never a kept one, so the new post's tile shows at once, and "No posts yet." is never said while an unpublished tile shows. While a processing tile is on screen or a tile waits for its post, the page reads its first grid page again 2 s later, asks for each waiting post (waiting at most 10 s for the answers, a post still on its way not asked for again), doubling the wait while nothing changes up to 30 s and going back to 2 s after a change; it sends nothing while the page is hidden or the browser offline, asks at once when either comes back, and stops once no post is processing and no tile waits, so a tile becomes a post and the counts follow without a reload; a failed read or ask counts as a failed check, except that a check whose read saw a change before an ask failed starts again at 2 s, no sooner than that failure's `Retry-After`. On a 401 it reads GET /me, waiting at most 10 s: when that says signed out, the watch stops and the reader is sent to sign in as every ended session is (`/login?next=...&ended=1`, which makes the sign in page say "Your session ended. Sign in again to continue." as a status; only a refused call of a signed in tab sets it, never a plain visit or a sign out, and only the value 1 counts); when it still names the user, fails or does not answer in 10 s, the 401 counts as a failed check under the doubling schedule, and the page coming back visible or online asks again at once. After a 429 the next read waits at least its `Retry-After`. Every failure code of DESIGN 4.2.6 has its own words for a photo and for a video. The tiles come again with every first grid page the page fetches and stay with the kept grid on the way back, where the grid speaks to the page that came back, which reads the first page once more for its tiles when any is kept, so a tile deleted or published elsewhere is reconciled once that read answers, unless a list sent after it was applied first; should that read fail, the watch reconciles the tiles while a processing or waiting tile keeps it running, and otherwise the next visit does; the kept grid records its viewer and is dropped for another one, and is forgotten on sign in, on sign out and wherever the home feed is forgotten. No other viewer's page asks for the tiles or shows them, and the server never sends them to another viewer. Following "your profile" in the sentence of a 409 at Share leaves the new post page and loses the caption written there. Every other user's profile offers the button: a tap on a private account the viewer does not follow sends a request (`PUT /users/{user_id}/follow` answers `requested`, DECISIONS Revision 41), the button then says Requested, and a tap on Requested withdraws it with `DELETE /users/{user_id}/follow`; a follower keeps the button to unfollow. The sentence "Follow requests are not available yet." is retired. On a private account the button shows only the follow state the server confirmed: while the unfollow runs it keeps saying Following, is marked busy (`aria-busy`) and ignores taps, and the follower count does not move; a failed unfollow shows the button's alert and leaves it on Following; once confirmed, the page shows what a reload shows, "Only approved followers can see this user's posts." with "Follow requests are not available yet." under it, no posts and no button, and reads the profile again (temporary, DECISIONS Revision 24). A public account's button shows a tap's outcome at once and rolls back on a failure. The shell and the sign up page share one GET /meta: a successful answer is kept for the life of the app and does not refresh until the app reloads, a failure is never kept, and the shell asks once more 3 s after a failed one.
Web client after the first run on the real server: the post page (`/p/{post_id}`) opened on a post whose `state` is `processing` asks for it again (`GET /posts/{post_id}`) on the schedule of the author's tile watch (`PostPage` in `web/src/lib/feed/post_page.svelte.ts`; an answer for a post the page has left changes nothing), the same code: first 2 s later, doubling while nothing changes up to 30 s, nothing sent while the page is hidden or the browser offline and an ask at once when either comes back, at least the `Retry-After` of a 429, and on a 401 a GET /me that stops the watch and sends the reader to sign in only when it says signed out. An answer whose post or media states differ replaces the post on the page with no reload, a 404 shows the neutral page, and the watch stops once the post is no longer processing and when the page is left, aborting an ask in flight. The frame keeps the shape it had while processing (square, since processing media carry no size) and the photo that arrives is contained and centred in it, so nothing moves (layout shift 0); a reload shows the photo in its own shape. A failed medium, on the post page and anywhere else a post shows, says the words of the author's failed tiles (`web/src/lib/media/failure_words.ts`, "Processing failed on the server." without a code), and words that change are a new element, so the change moves nothing. A browser whose `signed-in` mark is set and whose GET /me never reached the server (a request that failed before any answer, not a 401 and not a 5xx) keeps the signed in chrome on the app pages: the bar of five entries below 640 px and the header row above, no Sign in or Sign up, and no identity: the profile entry is a button named Profile, `aria-disabled` and dimmed at the same size, described as "Your profile opens once the server can be reached.", that asks GET /me again and opens the own profile once it names the account, and otherwise says the retry message again in the shell's live region (`web/src/lib/offline_profile.ts`); the signed in pages show their retry state. The sign in and sign up pages keep their own header (Home, Sign in, Sign up) and no bar. A 5xx answer of GET /me shows the signed out chrome. The own profile entry is labelled Profile in every session state and at every width; the username is its title and accessible description. The offline button has the links' weight and size, so a session confirmed again moves no entry. Any answer of GET /me, a sign in and a sign out end that state. A screen whose request never reached the server says "You are offline. Check your connection and try again." when `navigator.onLine` is false and "The server could not be reached. Check your connection and try again." otherwise; the sign in page keeps "You are offline. Signing in needs a connection." The age of a post (the feed, the post page) and of a notification is a `<time>` whose `datetime` is the server's timestamp and whose `title` is the full local date and time (`dateStyle: 'full'`, `timeStyle: 'short'`): under a minute "now", under an hour "N min", under a day "N h", under a week "N d", older the short local date (`month: 'short', day: 'numeric'`), with the year only when it is not the current one; a time ahead of the clock reads "now". One function, `postTime` in `web/src/lib/post_time.svelte.ts`, makes it, and a clock in that module ticks every 30 s while the page is visible and at once when it shows again. On a post card the time sits at the start of a box at least 3.5 em wide, so a time that ages moves nothing. On the new post page the photo buttons share one line when they fit and each fills its line when they wrap, so stacked buttons have one width; each stays at least 44 px tall. Post media is never taller than the visible viewport less the app chrome: the frame keeps its aspect ratio and narrows, centred, to `(100dvh - chrome) * ratio` (`100vh` where `dvh` is not supported), the chrome being the part of the header that stays on screen (`--header-stuck`) and, on a phone with a session, the bar with its border (57 px and the bottom safe area). Its size is set before anything loads; the post page holds a square under the same limit while the post loads. At 844 x 390 a 4:5 photo is 269.6 x 337 px; portrait phones and the tablet are unchanged; a desktop window shorter than the photo less the header narrows it too (at 1280 x 800 a 4:5 photo is 597.6 x 747 px where it was 630 x 787.5 px).

### 6.6 Dependencies and compile budget

All Rust dependencies, declared once in `[workspace.dependencies]`:

| Crate | Version | Why | Source |
|---|---|---|---|
| tokio (rt-multi-thread, net, time, sync, macros, process, signal, fs, io-util) | 1.54.1 | the runtime | |
| hyper | 1.13.0 | HTTP, through axum | |
| axum (json, query, macros, tokio, original-uri) | 0.8.9 | routing; the WebSocket upgrade is sn-hub's own over hyper, without the `ws` feature (Revision 30) | |
| tower (util), http-body-util (dev) | latest at milestone 0 | in-process route tests: `ServiceExt::oneshot` on the router and reading response bodies | design choice |
| futures-util | latest at milestone 0 | stream utilities for SSE and the WebSocket split | design choice |
| sqlx (postgres, runtime-tokio, migrate, macros, time; no TLS feature; `macros` only because `sqlx::migrate!` needs it, the compile time checked query macros are not used) | 0.9.1 | durable store, plaintext over loopback on one host |, the dependency spike A2 |
| moka (sync, future) | 0.12.16 | bounded caches with TTL and weights | |
| roaring | 0.12.0 | follower and hidden sets | |
| unicode-segmentation | 1.14.0 | the length of a note in extended grapheme clusters (UAX 29), the unit the browser's segmenter counts; one package, no dependencies of its own, which takes the count of `sn-server` from 288 to 289 of 300 | Revision 88 |
| argon2 | 0.6.0 | password fallback | |
| webauthn-rs (default features) | =0.6.2 | passkeys, audited by SUSE; builds on Windows without OpenSSL |, the dependency spike B |
| webauthn-authenticator-rs (dev, software authenticator) | the release of the webauthn-rs 0.6 line, pinned at milestone 0 | passkey ceremony tests in sn-accounts | design choice |
| ed25519-dalek | latest at milestone 0 | server side certificate verification | design choice |
| aes-gcm, hkdf, sha2, hmac | latest at milestone 0 | STREAM, escrow, blob keys, token hashes; RustCrypto, audit status unchecked | design choice |
| image (jpeg, png, webp only), fast_image_resize, thumbhash | 0.25.10, 6.2.0, 0.1.0 | image pipeline, worker only | |
| landlock, seccompiler (Linux only) | latest at milestone 0 | decoder sandbox | design choice |
| rustix (features `process`, and in sn-media `fs` and `std`; Linux only) | 1.1.6, already locked through tempfile | safe `setrlimit` and `getrlimit` for the sandbox; `statvfs` for the free space check of `POST /uploads` (`fs`), with `Path` arguments and `Errno` into `io::Error` (`std`) | design choice |
| libc (Linux only) | latest at milestone 0 | constants for the sandbox (`O_NOFOLLOW`, `EPERM`, `ENOSYS`, call numbers checked in tests) | design choice |
| url | latest at milestone 0 | notice URL mapping | design choice |
| openmls (feature js on wasm32), openmls_rust_crypto, openmls_basic_credential | =0.9.2, =0.6.0, =0.6.0 | MLS, sn-mls only; 0.10.0-rc.1 exists as a prerelease and is not used |, the dependency spike A1 |
| openmls_traits | =0.6.0 | the storage trait sn-mls implements with fallible reads; already in the tree through openmls, so the package count is unchanged | design choice |
| wasm-bindgen, and getrandom 0.2 with `js` on wasm32 | =0.2.130, 0.2 | browser binding; the getrandom 0.2 that RustCrypto pulls must have `js` on wasm32 or the build fails | the dependency spike C1 |
| wasm-bindgen-test (dev) | =0.3 release paired with wasm-bindgen 0.2.130 | headless browser tests | design choice |
| serde, serde_json, toml, time, tracing, tracing-subscriber, base64, getrandom | latest at milestone 0 | plumbing | design choice |
| proptest (dev) | latest at milestone 0 | property tests | design choice |
| hdrhistogram, hyper-util, tokio-tungstenite (sn-bench; hyper-util and tokio-tungstenite also sn-hub) | latest at milestone 0; tokio-tungstenite pinned at 0.29.0, the version axum 0.8.9's `ws` feature uses | load generator; the WebSocket client for P5 and P6; sn-hub's WebSocket protocol over the HTTP/1.1 upgrade it does itself, without axum's `ws` feature, so it can read off a client's input after a close (Revision 30) | design choice |
| hnsw_rs | 0.3.5 | stage 2 only, milestone 8 | |

Not in the table: `bosk` (does not build here, the dependency spike A1) and `lightgbm3`, which milestone 8 may add after its spike (section 4.8.5).

The sn-mls wasm target section, literally:

```toml
[target.'cfg(target_arch = "wasm32")'.dependencies]
openmls = { workspace = true, features = ["js"] }
wasm-bindgen = { workspace = true }
getrandom02 = { package = "getrandom", version = "0.2", features = ["js"] }

[target.'cfg(not(target_arch = "wasm32"))'.dependencies]
openmls = { workspace = true }
```

The crate's `[lib]` section sets `crate-type = ["cdylib", "rlib"]`, so the wasm build emits `sn_mls.wasm` for wasm-bindgen and native crates still link it. Groups are created with `use_ratchet_tree_extension(true)` (the dependency spike C2). Measured sizes before any wasm-opt pass: OpenMLS 2.63 MiB after wasm-bindgen, 0.59 MiB gzip (sn-mls itself, built with the workspace release profile, about 3.1 MiB and 0.79 MiB gzip); mls-rs 1.46 MiB and 0.31 MiB, kept as the named fallback (ADR-12). `wasm-opt` is not built on the development machine (MSVC runs out of heap, the dependency spike C1), so nothing local depends on it; CI may run it from a prebuilt binaryen release.

npm dependencies, declared once in `web/package.json`:

| Package | Why | Source |
|---|---|---|
| @sveltejs/kit 3.5.0, svelte 5.60.2, @sveltejs/adapter-static, vite | the client | |
| hls.js | HLS where native playback is missing | |
| thumbhash (the JavaScript implementation from the ThumbHash repository, MIT) | placeholders | |
| qrcode-generator, jsqr | QR display and scanning for device linking | design choice, licences checked by 0-E |
| vitest, eslint, eslint-plugin-svelte, prettier, svelte-check, typescript; typescript-eslint 8.74.0, prettier-plugin-svelte 4.2.0, @types/node 24.19.4 | gates: the last three lint TypeScript, format `.svelte` files and type-check the Node build scripts | design choice |

Not used, on purpose: tower-http (axum covers body limits, and Caddy compresses), reqwest, governor (ADR-25), utoipa, apalis, chrono, tantivy, and any Parquet or Arrow crate.

The workspace table fixes each version and turns off default features that add weight (axum, tower, toml); members enable the features they use. Only workspace wide decisions keep their features in the table: sqlx, image and the software authenticator.

Lints, in the root `Cargo.toml` and inherited by every crate with `[lints] workspace = true`:

- `[workspace.lints.rust] unsafe_code = "forbid"`
- `[workspace.lints.clippy] unwrap_used, expect_used, indexing_slicing, panic = "warn"`, made errors by `-D warnings` in the gates and CI
- `clippy.toml`: `allow-unwrap-in-tests`, `allow-expect-in-tests`, `allow-panic-in-tests`, `allow-indexing-slicing-in-tests`; each integration test file allows the four lints at its top with a reason, because its helper functions are outside `#[test]`

Build configuration:

- `[profile.dev] debug = "line-tables-only"`
- `[profile.dev.package."*"] opt-level = 1`
- `[profile.release] lto = "thin", codegen-units = 16`
- `rust-lld` on Windows, and sccache optional
- one target directory

Compile budget (ADR-48, ADR-53). The reference is the dependency spike A3, measured on the development machine (4 build jobs) for the whole dependency set with no real code: clean release 2 min 01 s and clean debug 3 min 08 s. Milestone 0 copies those figures into `bench/results/build-baseline/` with the machine description, and adds the first real figures and the first incremental timing. Every milestone gate then records:

- clean `cargo build -p sn-server --release`: at most 6 minutes, and at most 1.25x the previous milestone's figure unless an ADR explains the jump
- incremental `cargo build -p sn-server` after a one line change in `sn-social`: at most 20 s
- packages in the `sn-server` binary's tree: at most 300 (the maintainers' ruling from the 275 measured for the server core). The count is made by `cargo metadata --format-version 1 | node scripts/count-crates.mjs sn-server`, which counts the production build closure of `sn-server` (DECISIONS Revision 26): what its default features compile for target `x86_64-unknown-linux-gnu`, with that platform as the build host too, over normal and build dependency edges (build scripts and proc macros included, dev dependencies not), turning on optional dependencies and features as cargo's feature resolver 2 does, and counts unique (name, version) pairs, so two versions of one crate count twice. `sn-bench`, `sn-eval` and `sn-mls` are counted the same way and reported separately, with no limit
- `sn-mls` wasm release build: at most 3 minutes (42 s measured)

## 7. Migration and rollout

This is a greenfield system, with no data to migrate. Migrations are numbered by milestone, and each is owned by one track (the build plan). Rollout and kill switches are in `PRD.md` section 8.

## 8. Open questions

Engineering questions, each answered by the named track in its report and recorded as an ADR consequence:

| Question | Answered by |
|---|---|
| Does OpenMLS 0.9.2 run in Firefox under wasm-bindgen-test? (Chromium passed in the dependency spike; webauthn-rs needs no OpenSSL, closed) | milestone 1 (work item 1-E), in CI |
| Does it run in Safari on macOS and iOS? | the maintainers, before launch (PRD section 7) |
| Does `image` 0.25.10 apply EXIF orientation? | milestone 1 (work item 1-D) |
| Does the Landlock and seccomp sandbox let FFmpeg 9.1 run with the rules of section 4.9.5? | milestone 1 (work item 1-D), on Linux CI |
| What is the CPU cost per input second of the ladder? | milestone 3 (work item 3-D), P8 |
| What is the VK-LSVD file format? (open: work item 4-C could not download it; `sn-eval` assumes the columns of section 4.8.3, DECISIONS Revision 42) | the maintainers, once the slice is on the development machine |
| Is the maximum group (section 4.10.10) under the caps? | milestone 5 (work item 5-B) |

Product questions are in `PRD.md` section 7.

## 9. What this does not give you

- No availability beyond one machine; an outage lasts until restore.
- No protection of chat content against a malicious server that ships hostile client code.
- No metadata privacy for chat (section 4.10.1).
- No exactly-once delivery; duplicates are expected and deduplicated at named keys.
- No ordering across conversations, and none across jobs.
- No completeness for the event log, which may lose up to one second on a crash.
- Rate limits reset on restart.
- Media links are capabilities: anyone holding one can fetch the file until it is deleted.
- A device that does not fetch for 30 days misses messages and needs a rejoin. History before its rejoin comes only from another device's history transfer.
- No sandbox on Windows development machines.
- No independent security audit of this system; OpenMLS's audit covers OpenMLS only.
