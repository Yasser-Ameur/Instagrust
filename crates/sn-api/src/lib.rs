//! The application: the shared state, the routers of every crate under `/api/v1` behind the
//! middleware, the platform routes, the ports one crate offers another, and the background
//! tasks of `snd serve` (DESIGN 4.2.17, 4.4).

mod adapter;
mod layers;
mod platform;
mod sockets;
mod suspended;

use std::convert::Infallible;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRef, Request};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::Response;
use sn_accounts::Accounts;
use sn_chat::Chat;
use sn_core::{Bus, Config, IdGen, Metrics, RateLimiter};
use sn_devices::Devices;
use sn_events::EventLog;
use sn_feed::{Feed, PgFeedStore};
use sn_graph::Graph;
use sn_hub::{Hub, HubConfig};
use sn_jobs::{JobQueue, Periodic};
use sn_media::Media;
use sn_privacy::Privacy;
use sn_safety::Safety;
use sn_social::Social;
use sn_store::{FsStore, KeyDeriver};
use tower::util::BoxCloneSyncService;

pub use adapter::{ChatEvidenceAdapter, ChatOff, MediaAdapter};
pub use layers::origin_layer;

/// The state every route reads through `FromRef`. Fields arrive with their crates: these are
/// the ones the routes need.
#[derive(Clone)]
pub struct AppState {
    pub accounts: Accounts,
    pub media: Media,
    pub graph: Graph,
    pub social: Social,
    pub events: EventLog,
    pub feed: Feed,
    pub safety: Safety,
    pub devices: Devices,
    pub chat: Chat,
    pub privacy: Privacy,
    pub hub: Hub,
    pub limiter: RateLimiter,
    pub metrics: Metrics,
    pub cfg: Arc<Config>,
    pub pool: sqlx::PgPool,
}

macro_rules! from_state {
    ($($field:ident: $ty:ty),* $(,)?) => {
        $(impl FromRef<AppState> for $ty {
            fn from_ref(state: &AppState) -> $ty {
                state.$field.clone()
            }
        })*
    };
}

from_state! {
    accounts: Accounts,
    media: Media,
    graph: Graph,
    social: Social,
    events: EventLog,
    feed: Feed,
    safety: Safety,
    devices: Devices,
    chat: Chat,
    privacy: Privacy,
    hub: Hub,
    limiter: RateLimiter,
    metrics: Metrics,
    cfg: Arc<Config>,
    pool: sqlx::PgPool,
}

/// What `snd serve` runs: the state, the application on `http.listen`, the metrics page on
/// `http.metrics_listen`, the background tasks, and the switch that stops them.
pub struct Built {
    pub state: AppState,
    pub app: App,
    pub metrics_app: AppService,
    pub background: Vec<tokio::task::JoinHandle<()>>,
    pub shutdown: tokio::sync::watch::Sender<bool>,
    /// The id generator every service mints with, so `snd serve` can halt it.
    pub ids: Arc<IdGen>,
}

/// The capacity of the social event bus in production (DESIGN 4.2.1).
const BUS_CAPACITY: usize = 65_536;
/// How often idle rate limiter keys are dropped (DESIGN 4.12, design choice).
const LIMITER_SWEEP_EVERY: Duration = Duration::from_secs(60);
/// Whether this build runs `media.process_video`: `Media::handlers` registers it, so video is on
/// wherever the configuration and `Media::video_available` allow it. Were it false, video would
/// be turned off here, the one place both `/meta` and `POST /uploads` read it from, so no video
/// upload is accepted that no job would process.
const VIDEO_SERVED: bool = true;
/// The name of the blob key secret under `storage.root` (DESIGN 4.6).
const BLOB_KEY_FILE: &str = "blob_key.secret";

/// The periods of DESIGN 4.11 for the jobs whose crates name no periodic list of their own;
/// `Social::periodic` adds its own.
const PERIODS: &[(&str, Duration)] = &[
    ("events.partitions", Duration::from_secs(24 * 3600)),
    ("upload.gc", Duration::from_secs(3600)),
    ("blob.gc", Duration::from_secs(3600)),
    ("sessions.prune", Duration::from_secs(24 * 3600)),
    ("users.adult_date", Duration::from_secs(24 * 3600)),
    ("notifications.prune", Duration::from_secs(24 * 3600)),
    ("reports.prune", Duration::from_secs(24 * 3600)),
    ("devices.gc", Duration::from_secs(3600)),
    ("audit.verify", Duration::from_secs(24 * 3600)),
    ("audit.prune", Duration::from_secs(24 * 3600)),
    ("user.purge", Duration::from_secs(3600)),
    ("exports.expire", Duration::from_secs(3600)),
];

/// The period of `chat.gc` (DESIGN 4.11). It is scheduled whatever `chat.enabled` says: the
/// ciphertext stored while chat was on leaves after the retention the privacy notice states.
const CHAT_GC: (&str, Duration) = ("chat.gc", Duration::from_secs(30 * 60));

/// The period of the chat jobs that act on MLS state (DESIGN 4.11), scheduled only while
/// `chat.enabled` is true.
const CHAT_PERIODS: &[(&str, Duration)] = &[("chat.reconcile", Duration::from_secs(5 * 60))];

/// Builds every service on `pool`, the routers, and starts the background tasks: the job runner
/// with the handlers and periodic jobs of every crate, and the rate limiter's sweep. It reads
/// no row: a database that is down shows in `/readyz`, not here. It decides once whether video
/// can be processed (`Media::video_available`), so the first ffprobe check never runs inside a
/// request.
pub async fn build(cfg: Config, pool: sqlx::PgPool) -> Result<Built, String> {
    build_with_sweep(cfg, pool, LIMITER_SWEEP_EVERY).await
}

/// `build` with the rate limiter's idle keys swept every `sweep_every` instead of every 60 s,
/// for tests that watch the sweep of the assembled server.
pub async fn build_with_sweep(
    mut cfg: Config,
    pool: sqlx::PgPool,
    sweep_every: Duration,
) -> Result<Built, String> {
    if !VIDEO_SERVED && cfg.media.video_enabled {
        tracing::warn!(
            "media.video_enabled is set, but this build processes no video; video is off"
        );
        cfg.media.video_enabled = false;
    }
    let cfg = Arc::new(cfg);
    let metrics = Metrics::new();
    let ids = Arc::new(IdGen::new(cfg.node_id).map_err(|e| format!("node_id: {e}"))?);
    let limiter = RateLimiter::new(&cfg.limits);
    let prefix = cfg.storage.public_media_prefix.as_str();
    let accounts = Accounts::new(
        pool.clone(),
        ids.clone(),
        &cfg.auth,
        limiter.clone(),
        prefix,
        metrics.clone(),
    )?;
    let root = cfg.storage.root.clone();
    let store = Arc::new(
        FsStore::open(&root)
            .map_err(|e| format!("opening the blob store at {}: {e}", root.display()))?,
    );
    let keys = Arc::new(
        KeyDeriver::load_or_create(&root.join(BLOB_KEY_FILE))
            .map_err(|e| format!("reading the blob key secret: {e}"))?,
    );
    let jobs = JobQueue::new(pool.clone(), ids.clone(), metrics.clone());
    let media = Media::new(
        pool.clone(),
        store.clone(),
        keys.clone(),
        jobs.clone(),
        ids.clone(),
        &cfg.media,
        prefix,
        metrics.clone(),
    );
    let hub_config = HubConfig::new(cfg.hub.max_connections, cfg.hub.unconfirmed_close_minutes)?;
    let bus = Bus::new(BUS_CAPACITY);
    // Subscribed before any service can publish, so the listeners miss nothing.
    let events_rx = bus.subscribe();
    let feed_rx = bus.subscribe();
    let graph = Graph::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        bus.clone(),
        &cfg.safety,
        metrics.clone(),
    );
    let social = Social::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        Arc::new(MediaAdapter(media.clone())),
        jobs.clone(),
        bus.clone(),
        metrics.clone(),
    );
    social.set_instants_archive_days(cfg.instants.archive_days);
    let events = EventLog::new(pool.clone(), &cfg.feed, metrics.clone());
    // A reported view raises the post's view count, and a completed one its completions.
    let counted = social.clone();
    events.set_on_view(Arc::new(move |post, completed| {
        counted.record_view(post, completed);
    }));
    let feed = Feed::new(
        graph.clone(),
        social.clone(),
        events.clone(),
        accounts.clone(),
        &cfg.feed,
        metrics.clone(),
    );
    // Stage 2 ranking (DESIGN 4.8.5) is off unless configured. When it is on and its files do
    // not load, the server still starts and serves the plain feeds, counting each request.
    if cfg.rank.enabled {
        feed.enable_stage2(sn_feed::Stage2::load(&cfg.rank));
    }
    // Without a store the feed serves no post, by design.
    feed.set_store(Arc::new(adapter::FeedReads {
        pg: PgFeedStore::new(pool.clone()),
        social: social.clone(),
    }));
    let hub = Hub::new(
        metrics.clone(),
        &cfg.http.public_origin,
        adapter::session_check(accounts.clone()),
        hub_config,
    );
    let devices = Devices::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        media.clone(),
        hub.clone(),
        &cfg.chat,
        metrics.clone(),
    );
    devices.set_public_media_prefix(&cfg.storage.public_media_prefix);
    let chat = Chat::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        devices.clone(),
        media.clone(),
        hub.clone(),
        &cfg.chat,
        metrics.clone(),
    );
    // Chat reacts to a revoked or newly certified device after the commit (DESIGN 4.10.6). The
    // hook stays set when chat is switched off: it only records pending rows, and a device
    // revoked meanwhile must still be named by a pending removal when chat is switched on.
    let reacting = chat.clone();
    devices.set_on_device_change(Arc::new(move |change| {
        let chat = reacting.clone();
        Box::pin(async move {
            if let Err(e) = chat.on_device_change(change).await {
                tracing::warn!(error = %e, "chat could not record a device change; chat.reconcile will");
            }
        })
    }));
    let safety = Safety::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        social.clone(),
        media.clone(),
        jobs.clone(),
        Arc::new(ChatEvidenceAdapter {
            chat: chat.clone(),
            pool: pool.clone(),
        }),
        &cfg.safety,
        &cfg.http.public_origin,
        metrics.clone(),
    );
    // The audit anchor lives beside the blob key secret, outside the database.
    safety.set_state_dir(&root);
    // A suspension closes the user's sockets after its job runs (DECISIONS Revision 48).
    let closing = hub.clone();
    safety.set_on_suspend(Arc::new(move |user| {
        closing.close_user(user);
    }));
    // The archives of an export live in the blob store beside the media; the event log is
    // step 7 of the purge and is not an argument of `new` (DECISIONS Revision 60, P1).
    let privacy = Privacy::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        social.clone(),
        media.clone(),
        devices.clone(),
        chat.clone(),
        safety.clone(),
        store,
        keys,
        jobs.clone(),
        &cfg.safety,
        prefix,
    );
    privacy.set_events(events.clone());
    // Runs ffmpeg, ffprobe and the sandbox probe; on a blocking thread, since it may take
    // seconds.
    let probe = media.clone();
    let video = tokio::task::spawn_blocking(move || probe.video_available())
        .await
        .map_err(|e| format!("checking video support: {e}"))?;
    tracing::info!(video_enabled = video, "media checked");

    let state = AppState {
        accounts: accounts.clone(),
        media: media.clone(),
        graph: graph.clone(),
        social: social.clone(),
        events: events.clone(),
        feed: feed.clone(),
        safety,
        devices,
        chat,
        privacy,
        hub,
        limiter: limiter.clone(),
        metrics,
        cfg,
        pool,
    };
    let (shutdown, stopped) = tokio::sync::watch::channel(false);
    let (handlers, periodic) = jobs_of(&state);
    let counter_every = Duration::from_millis(state.cfg.feed.counter_flush_ms);
    let event_every = Duration::from_millis(state.cfg.feed.event_flush_ms);
    // At the stop every task ends on `stopped`, all at once and in no order: the listeners are
    // aborted, and each flusher writes what it holds as it ends, so what a listener records in
    // that moment may miss the last flush. A listener that ends before the stop is restarted.
    let (listening, feed_state) = (events.clone(), feed.clone());
    let background = vec![
        supervise(
            "events",
            bus.clone(),
            events_rx,
            move |rx| listening.spawn_listener(rx),
            || {},
            &state.metrics,
            stopped.clone(),
        ),
        supervise(
            "feed",
            bus,
            feed_rx,
            move |rx| feed.spawn_listener(rx),
            move || feed_state.clear(),
            &state.metrics,
            stopped.clone(),
        ),
        events.spawn_flusher(event_every, stopped.clone()),
        social.spawn_counter_flusher(counter_every, stopped.clone()),
        sn_jobs::spawn_runner(jobs, handlers, periodic, stopped.clone()),
        spawn_limiter_sweep(limiter, sweep_every, &state.metrics, stopped),
    ];
    Ok(Built {
        app: test_app(state.clone()),
        metrics_app: AppService::new(platform::metrics_routes(state.clone())),
        state,
        background,
        shutdown,
        ids,
    })
}

impl AppState {
    /// Steps 1 and 2 of `user.purge` (DESIGN 6.2), in that order: chat first, because deleting
    /// the devices cascades away `conversation_devices`, after which no pending removal could
    /// name the purged user's leaves and the other members would keep them in the MLS tree.
    /// `Chat::purge_user` cannot tell the wrong order from a user who never had a device, so
    /// the order is held here, and `user.purge` calls this and no other pair.
    /// Chat is purged whether or not `chat.enabled` is set: the rows are the user's.
    pub async fn purge_chat_then_devices(&self, user_id: sn_core::Id) -> Result<(), sqlx::Error> {
        self.chat.purge_user(user_id).await?;
        self.devices.purge_user(user_id).await
    }
}

/// The job handlers of every crate and the periodic jobs `build` runs.
fn jobs_of(state: &AppState) -> (Vec<Arc<dyn sn_jobs::JobHandler>>, Vec<Periodic>) {
    let mut handlers = state.accounts.handlers();
    handlers.extend(state.media.handlers());
    handlers.extend(state.graph.handlers());
    handlers.extend(state.social.handlers());
    handlers.extend(state.events.handlers());
    handlers.extend(state.safety.handlers());
    handlers.extend(state.devices.handlers());
    handlers.extend(state.privacy.handlers());
    if state.cfg.chat.enabled {
        handlers.extend(state.chat.handlers());
    } else {
        handlers.push(state.chat.collector());
    }
    let mut periodic = Social::periodic();
    periodic.extend(
        PERIODS
            .iter()
            .map(|&(kind, every)| Periodic { kind, every }),
    );
    periodic.push(Periodic {
        kind: CHAT_GC.0,
        every: CHAT_GC.1,
    });
    if state.cfg.chat.enabled {
        periodic.extend(
            CHAT_PERIODS
                .iter()
                .map(|&(kind, every)| Periodic { kind, every }),
        );
    }
    (handlers, periodic)
}

/// What a listener serves: a finished application as a tower service. Only sn-api builds one,
/// from an `App` or as the metrics page, and its field is private, so a server can neither serve
/// a router of its own nor wrap one around the application.
#[derive(Clone)]
pub struct AppService(BoxCloneSyncService<Request, Response, Infallible>);

impl AppService {
    fn new<S>(service: S) -> AppService
    where
        S: tower::Service<Request, Response = Response, Error = Infallible>
            + Clone
            + Send
            + Sync
            + 'static,
        S::Future: Send + 'static,
    {
        AppService(BoxCloneSyncService::new(service))
    }
}

impl tower::Service<Request> for AppService {
    type Response = Response;
    type Error = Infallible;
    type Future =
        <BoxCloneSyncService<Request, Response, Infallible> as tower::Service<Request>>::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        self.0.call(req)
    }
}

/// The assembled application, every route behind every layer. `App::new` is its one
/// constructor and the one place that layers; an `App` turns only into an `AppService`.
#[derive(Clone)]
pub struct App(AppService);

impl App {
    /// Layers the finished routes: `api` under `/api/v1` behind the session layer, the body read
    /// deadline and the body limit, `root` at the root beside it. The request id, the request
    /// metrics and `origin_layer` then wrap the whole router as a service, so every route of
    /// it, wherever it was added, is behind them, an unknown path included.
    ///
    /// The order, from the outside in: the request id, the request metrics, `origin_layer`, then
    /// for `/api/v1` the session layer, the body read deadline, the body limit, the layer
    /// that closes the sockets of the sessions a request ended and the layer that adds a
    /// suspended user's statement to the refusal of a sign in, then the route. The request id and metrics are outermost so every answer carries an id and is
    /// counted, a refused origin, a failed session lookup, a 404 and `/m/` included; an unknown
    /// path counts under `unmatched`. The origin check comes before the session layer so a
    /// write with a foreign Origin is refused before any session lookup, rotation or handler.
    fn new(state: AppState, api: Router<AppState>, root: Router<AppState>) -> App {
        let cfg = state.cfg.clone();
        let api = api
            .layer(from_fn_with_state(
                state.clone(),
                suspended::carry_statement,
            ))
            .layer(from_fn_with_state(state.clone(), sockets::close_ended))
            .layer(DefaultBodyLimit::max(cfg.http.max_json_body_bytes))
            .layer(from_fn_with_state(
                layers::BodyDeadline {
                    timeout: Duration::from_millis(cfg.http.body_read_timeout_ms),
                    max_bytes: cfg.http.max_json_body_bytes,
                    message_max_bytes: cfg.chat.message_body_limit_bytes,
                },
                layers::body_deadline,
            ))
            .layer(from_fn_with_state(
                state.accounts.clone(),
                sn_accounts::session_layer,
            ));
        let metrics = layers::RequestMetrics::new(state.metrics.clone());
        let router = Router::new()
            .nest("/api/v1", api)
            .merge(root)
            .layer(from_fn(layers::mark_route))
            .with_state(state);
        let service = tower::ServiceBuilder::new()
            .layer(from_fn(layers::request_id))
            .layer(from_fn_with_state(metrics, layers::record))
            .layer(from_fn_with_state(cfg, origin_layer))
            .map_request(platform::archive_spelling)
            .service(router);
        App(AppService::new(service))
    }

    /// The application as the service a listener serves.
    pub fn into_service(self) -> AppService {
        self.0
    }
}

/// The routes and middleware of `build`, with no background tasks, for integration tests:
/// every crate's router under `/api/v1`, the media routes at the root (every blob with
/// `http.dev_serve_media`, else the export archives), layered by `App::new`.
pub fn test_app(state: AppState) -> App {
    let api = sn_accounts::router::<AppState>()
        .merge(sn_media::router::<AppState>())
        .merge(sn_graph::router::<AppState>())
        .merge(sn_social::router::<AppState>())
        .merge(sn_events::router::<AppState>())
        .merge(sn_feed::router::<AppState>())
        // The extractors of the safety routes read what `body_deadline` let through, which is
        // 64 KiB everywhere but `POST /reports` (`layers::body_limit`).
        .merge(
            sn_safety::router::<AppState>().layer(DefaultBodyLimit::max(layers::REPORT_BODY_MAX)),
        )
        .merge(sn_devices::router::<AppState>())
        .merge(sn_privacy::router::<AppState>());
    // With chat off no chat route is mounted, so each answers as an unknown path, and the socket
    // has no chat handler. The extractors of the messages route read what `body_deadline` let
    // through, which is `chat.message_body_limit_bytes` on that route and 64 KiB on the others.
    let chat_on = state.cfg.chat.enabled;
    let handler: Arc<dyn sn_hub::InboundHandler> = if chat_on {
        Arc::new(state.chat.clone())
    } else {
        Arc::new(ChatOff)
    };
    let api = if chat_on {
        api.merge(sn_chat::router::<AppState>().layer(DefaultBodyLimit::max(
            state.cfg.chat.message_body_limit_bytes,
        )))
    } else {
        api
    };
    let api = api
        .merge(sn_hub::router::<AppState>(handler))
        .merge(platform::routes());
    let root = platform::media(&state.cfg);
    App::new(state, api, root)
}

/// The pause before a bus listener that ended is started again, so a bus that closed does not
/// spin.
const LISTENER_RESTART_PAUSE: Duration = Duration::from_secs(1);

/// Runs a bus listener until `stop` turns true. A listener that ends or panics before is a fault:
/// it is logged, counted in `sn_bus_listener_restarts_total`, the state it kept is dropped with
/// `reset` and it starts again on a fresh subscription, taken before the reset so no event falls
/// between the two. `first` is the subscription taken before any service could publish.
fn supervise<S>(
    name: &'static str,
    bus: Bus,
    first: tokio::sync::broadcast::Receiver<sn_core::SocialEvent>,
    spawn: S,
    reset: impl Fn() + Send + 'static,
    metrics: &Metrics,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()>
where
    S: Fn(tokio::sync::broadcast::Receiver<sn_core::SocialEvent>) -> tokio::task::JoinHandle<()>
        + Send
        + 'static,
{
    let restarts = metrics.counter("sn_bus_listener_restarts_total", &[("listener", name)]);
    let mut rx = Some(first);
    tokio::spawn(async move {
        loop {
            let mut task = spawn(rx.take().unwrap_or_else(|| bus.subscribe()));
            let ended = tokio::select! {
                () = stopped(&mut stop) => {
                    task.abort();
                    let _ = task.await;
                    return;
                }
                ended = &mut task => ended,
            };
            tracing::error!(
                listener = name,
                panicked = ended.as_ref().is_err_and(tokio::task::JoinError::is_panic),
                "a bus listener ended; its state is dropped and it starts again"
            );
            restarts.inc();
            tokio::select! {
                () = stopped(&mut stop) => return,
                () = tokio::time::sleep(LISTENER_RESTART_PAUSE) => {}
            }
            rx = Some(bus.subscribe());
            reset();
        }
    })
}

/// Waits for `stop` to turn true, or for its sender to go.
async fn stopped(stop: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopped| *stopped).await.is_ok();
}

/// Calls `RateLimiter::sweep` every `every` until `stop` turns true, so idle keys leave memory
/// even when no new keys arrive (DESIGN 4.12), and exports how many keys remain as the gauge
/// `sn_rate_limiter_keys` after each sweep.
fn spawn_limiter_sweep(
    limiter: RateLimiter,
    every: Duration,
    metrics: &Metrics,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    let keys = metrics.gauge("sn_rate_limiter_keys", &[]);
    let set_keys = move |limiter: &RateLimiter| {
        keys.set(i64::try_from(limiter.tracked_keys()).unwrap_or(i64::MAX));
    };
    set_keys(&limiter);
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(every);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The first tick completes at once; the first sweep comes one period after the start.
        ticks.tick().await;
        loop {
            tokio::select! {
                _ = ticks.tick() => {
                    limiter.sweep();
                    set_keys(&limiter);
                }
                changed = stop.wait_for(|stopped| *stopped) => {
                    let _ = changed;
                    return;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sn_core::{RateAction, RateKey, RateKeyKind, RateRule};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn a_listener_that_panics_is_reset_and_started_again() {
        let bus = Bus::new(16);
        let metrics = Metrics::new();
        let started = Arc::new(AtomicUsize::new(0));
        let resets = Arc::new(AtomicUsize::new(0));
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let count = started.clone();
        let reset = resets.clone();
        let task = supervise(
            "test",
            bus.clone(),
            bus.subscribe(),
            move |mut rx| {
                // The first listener panics on its first event; the next one runs on.
                let first = count.fetch_add(1, Ordering::SeqCst) == 0;
                tokio::spawn(async move {
                    while rx.recv().await.is_ok() {
                        assert!(!first, "an injected listener panic");
                    }
                })
            },
            move || {
                reset.fetch_add(1, Ordering::SeqCst);
            },
            &metrics,
            stopped,
        );
        let ev = || sn_core::SocialEvent::Engaged {
            viewer_id: sn_core::Id::from_i64(1),
            post_id: None,
            author_id: sn_core::Id::from_i64(2),
            kind: sn_core::EngagementKind::Like,
            request_id: None,
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        bus.publish(ev());
        let restarted = tokio::time::timeout(Duration::from_secs(5), async {
            while started.load(Ordering::SeqCst) < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(restarted.is_ok(), "the listener was not started again");
        assert_eq!(resets.load(Ordering::SeqCst), 1);
        assert!(
            metrics
                .render()
                .contains("sn_bus_listener_restarts_total{listener=\"test\"} 1"),
            "{}",
            metrics.render()
        );
        // The new listener has a subscription of its own: later events reach it without a panic.
        bus.publish(ev());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(started.load(Ordering::SeqCst), 2);
        let _ = stop.send(true);
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the supervisor ends on stop")
            .unwrap();
    }

    #[tokio::test]
    async fn limiter_sweep_drops_idle_keys_and_stops() {
        // One admission every millisecond with a burst of one: a key is idle a millisecond
        // after its request.
        let limiter = RateLimiter::new(&[RateRule {
            action: RateAction::Search,
            key: RateKeyKind::User,
            per_hour: 3_600_000,
            burst: 1,
        }]);
        for n in 0..50 {
            let key = RateKey::User(sn_core::Id::from_i64(n));
            assert!(limiter.check(RateAction::Search, &key).is_ok());
        }
        assert_eq!(limiter.tracked_keys(), 50);
        let metrics = Metrics::new();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let task = spawn_limiter_sweep(
            limiter.clone(),
            Duration::from_millis(20),
            &metrics,
            stopped,
        );
        let started = std::time::Instant::now();
        // The gauge reports the keys before the first sweep, then falls with them.
        let mut seen = Vec::new();
        loop {
            let gauge = metrics
                .render()
                .lines()
                .find_map(|l| l.strip_prefix("sn_rate_limiter_keys ").map(str::to_owned));
            if let Some(value) = gauge
                && seen.last() != Some(&value)
            {
                seen.push(value);
            }
            if limiter.tracked_keys() == 0 && seen.last().is_some_and(|v| v == "0") {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the sweep left {} keys; the gauge read {seen:?}",
                limiter.tracked_keys()
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(seen, ["50", "0"], "the gauge did not follow the keys");
        let _ = stop.send(true);
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the sweep stops on shutdown")
            .expect("the sweep task does not panic");
    }

    /// Every periodic job `build` schedules has a handler `build` registers.
    #[tokio::test]
    async fn periods_name_handled_kinds() {
        let mut cfg = Config::for_tests();
        let root = std::env::temp_dir().join(format!("sn-api-periods-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("a scratch folder");
        cfg.storage.root = root.clone();
        cfg.media.video_enabled = false;
        cfg.media.allow_weak_sandbox = true;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/none")
            .expect("a lazy pool");
        let built = build(cfg, pool).await.expect("build");
        let (handlers, periodic) = jobs_of(&built.state);
        let handled: Vec<&str> = handlers.iter().map(|h| h.kind()).collect();
        let unhandled: Vec<&str> = periodic
            .iter()
            .map(|p| p.kind)
            .filter(|kind| !handled.contains(kind))
            .collect();
        let _ = built.shutdown.send(true);
        for task in built.background {
            let _ = task.await;
        }
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            unhandled.is_empty(),
            "periodic jobs without a handler: {unhandled:?}"
        );
        // Each kind has one handler and is scheduled once, and the jobs of the media, privacy and chat routes are
        // there: a second handler would never run, a second schedule would enqueue twice.
        let mut kinds = handled.clone();
        kinds.sort_unstable();
        let handler_dups: Vec<_> = kinds.windows(2).filter(|w| w[0] == w[1]).collect();
        assert!(
            handler_dups.is_empty(),
            "kinds with two handlers: {handler_dups:?}"
        );
        let mut scheduled: Vec<&str> = periodic.iter().map(|p| p.kind).collect();
        scheduled.sort_unstable();
        let schedule_dups: Vec<_> = scheduled.windows(2).filter(|w| w[0] == w[1]).collect();
        assert!(
            schedule_dups.is_empty(),
            "kinds scheduled twice: {schedule_dups:?}"
        );
        for (kind, every) in [
            ("reports.prune", 24 * 3600),
            ("devices.gc", 3600),
            ("audit.verify", 24 * 3600),
            ("audit.prune", 24 * 3600),
            ("chat.gc", 30 * 60),
            ("chat.reconcile", 5 * 60),
        ] {
            let found: Vec<_> = periodic.iter().filter(|p| p.kind == kind).collect();
            assert_eq!(found.len(), 1, "{kind} is scheduled {} times", found.len());
            assert_eq!(found[0].every, Duration::from_secs(every), "{kind}");
        }
        assert!(
            handled.contains(&"moderation.decided"),
            "moderation.decided has no handler"
        );
    }

    /// `chat.enabled = false` registers no chat handler and schedules no chat job but the
    /// collection of stored ciphertext: what was stored while chat was on still has to leave
    /// after the retention the privacy notice states.
    #[tokio::test]
    async fn chat_jobs_follow_the_switch() {
        let mut cfg = Config::for_tests();
        let root = std::env::temp_dir().join(format!("sn-api-chat-off-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("a scratch folder");
        cfg.storage.root = root.clone();
        cfg.media.video_enabled = false;
        cfg.media.allow_weak_sandbox = true;
        cfg.chat.enabled = false;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/none")
            .expect("a lazy pool");
        let built = build(cfg, pool).await.expect("build");
        let (handlers, periodic) = jobs_of(&built.state);
        let _ = built.shutdown.send(true);
        for task in built.background {
            let _ = task.await;
        }
        let _ = std::fs::remove_dir_all(&root);
        let chat: Vec<&str> = handlers
            .iter()
            .map(|h| h.kind())
            .chain(periodic.iter().map(|p| p.kind))
            .filter(|kind| kind.starts_with("chat."))
            .collect();
        assert_eq!(
            chat,
            ["chat.gc", "chat.gc"],
            "chat jobs with chat off: the collector as a handler and as a schedule, nothing else"
        );
    }
}
