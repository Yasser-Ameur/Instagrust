//! The platform routes owned by sn-api: health, readiness, meta, the metrics page and, in
//! development, the media host (DESIGN 4.4.3, 4.6, 4.14).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use sn_core::{ApiError, Config, ErrorCode, Metrics, SignupMode};
use sn_media::Media;
use sn_store::BlobName;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::AppState;

/// How long `/readyz` waits for `SELECT 1` (DESIGN 4.4.3).
pub(crate) const READY_WAIT: Duration = Duration::from_millis(500);

/// Chat (sn-chat, behind `chat.enabled`) and the ranked feed (sn-feed, behind
/// `feed.ranked_enabled`) are served. Until a mode is served, `/meta` reports it off whatever
/// the configuration says, so no client offers what answers 404 or 422.
const CHAT_SERVED: bool = true;
const RANKED_SERVED: bool = true;

/// The days the database keeps the audit log whatever the file says (`audit_prune`, three
/// years, counted as 365 days each).
const AUDIT_FLOOR_DAYS: u32 = 1095;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/meta", get(meta))
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(State(pool): State<sqlx::PgPool>) -> Response {
    let probe = async {
        let mut conn = pool.acquire().await?;
        sqlx::query("SELECT 1").execute(&mut *conn).await
    };
    match tokio::time::timeout(READY_WAIT, probe).await {
        Ok(Ok(_)) => "ok".into_response(),
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "readiness: the database did not answer");
            not_ready()
        }
        Err(_) => {
            tracing::warn!("readiness: the database did not answer within 500 ms");
            not_ready()
        }
    }
}

fn not_ready() -> Response {
    ApiError::new(ErrorCode::Unavailable, "the database is not answering").into_response()
}

async fn meta(
    State(cfg): State<Arc<Config>>,
    State(media): State<Media>,
    State(feed): State<sn_feed::Feed>,
) -> Response {
    let signup_mode = match cfg.auth.signup_mode {
        SignupMode::Open => "open",
        SignupMode::Invite => "invite",
        SignupMode::Closed => "closed",
    };
    // The operator's details are public by nature; a detail not given is null.
    let given = |value: &str| {
        value
            .chars()
            .any(char::is_alphanumeric)
            .then(|| value.to_owned())
    };
    let op = &cfg.operator;
    // Learned ranking is configured only where Ranked is offered, and the days its files are kept
    // are published with that. `rank_stage2` says whether a model orders the feeds right now: it
    // is read when asked, so it turns false when the files pass those days or never loaded.
    let rank_configured = RANKED_SERVED && cfg.feed.ranked_enabled && cfg.rank.enabled;
    let rank_stage2 = rank_configured && feed.stage2_in_use();
    let mut body = serde_json::json!({
        "product_name": sn_core::PRODUCT_NAME,
        "source_url": cfg.http.source_url,
        "licence": "AGPL-3.0",
        "terms_version": cfg.auth.terms_version,
        "min_age": cfg.auth.min_age_years,
        "signup_mode": signup_mode,
        "chat_enabled": CHAT_SERVED && cfg.chat.enabled,
        // Decided once at start (`build`), so this read never runs ffprobe.
        "video_enabled": media.video_available(),
        "ranked_enabled": RANKED_SERVED && cfg.feed.ranked_enabled,
        // How long a note is read (DESIGN 4.3.12); a figure of the code, not a setting.
        "note_hours": sn_social::NOTE_TTL_HOURS,
        // How long an author keeps their sent instants in their private archive.
        "instants_archive_days": cfg.instants.archive_days,
        // Where the client fetches a sealed attachment from (DECISIONS Revision 64, V7).
        "public_media_prefix": cfg.storage.public_media_prefix,
        // The wait before an account is erased; the delete screen turns it into a date.
        "deletion_grace_days": cfg.safety.deletion_grace_days,
        // Every figure the privacy notice and the screens state, as configured, so the text
        // follows the file. The audit log is never kept less than the three years the database
        // enforces, and not less than an evidence hold.
        "retention": {
            "export_link_days": cfg.safety.export_ttl_days,
            "audit_log_days": cfg
                .safety
                .audit_retention_days
                .max(cfg.safety.evidence_hold_days)
                .max(AUDIT_FLOOR_DAYS),
            "report_days": cfg.safety.report_retention_days,
            "notification_days": cfg.safety.notification_retention_days,
            "evidence_days": cfg.safety.evidence_hold_days,
            "chat_message_days": cfg.chat.message_retention_days,
            "session_days": cfg.auth.session_absolute_days,
            "session_idle_days": cfg.auth.session_idle_days,
        },
        "operator": {
            "published": op.is_complete(),
            "name": given(&op.name),
            "postal_address": given(&op.postal_address),
            "privacy_contact": given(&op.privacy_contact),
            "supervisory_authority_name": given(&op.supervisory_authority_name),
            "supervisory_authority_url": given(&op.supervisory_authority_url),
            "country": given(&op.country),
            "eu_representative": given(&op.eu_representative),
            "dpo_contact": given(&op.dpo_contact),
            "transfers": given(&op.transfers),
            "contact_languages": given(&op.contact_languages),
            "processors": given(&op.processors),
        },
        // The limits the screens put in words, so a sentence follows the file.
        "limits": {
            "max_video_duration_ms": cfg.media.max_video_duration_ms,
            "signup_resume_minutes": cfg.auth.signup_resume_minutes,
            "identity_reset_session_hours": cfg.auth.identity_reset_session_hours,
        },
        "rank_stage2": rank_stage2,
        "rank_configured": rank_configured,
    });
    if let (true, Some(days), Some(map)) =
        (rank_configured, cfg.rank.records_days, body.as_object_mut())
    {
        map.insert("rank_records_days".to_owned(), days.into());
    }
    sn_core::Json(body).into_response()
}

/// The metrics listener's one route.
pub(crate) fn metrics_routes(state: AppState) -> Router {
    Router::new()
        .route("/metrics", get(render_metrics))
        .with_state(state)
}

async fn render_metrics(
    State(metrics): State<Metrics>,
    State(pool): State<sqlx::PgPool>,
) -> Response {
    let in_use = u64::from(pool.size()).saturating_sub(pool.num_idle() as u64);
    metrics
        .gauge("sn_db_pool_in_use", &[])
        .set(i64::try_from(in_use).unwrap_or(i64::MAX));
    if let Some(bytes) = resident_bytes() {
        metrics
            .gauge("sn_process_resident_bytes", &[])
            .set(i64::try_from(bytes).unwrap_or(i64::MAX));
    }
    (
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        metrics.render(),
    )
        .into_response()
}

/// This process's resident memory in bytes, from `/proc/self/status`; None where there is no
/// such file (the Windows development machine), so the gauge exists only where it is true.
fn resident_bytes() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| vm_rss(&status))
}

/// The `VmRSS:` line of `/proc/<pid>/status`, which the kernel writes in kB (KiB).
pub(crate) fn vm_rss(status: &str) -> Option<u64> {
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let mut words = line.split_whitespace();
    let kib: u64 = words.next()?.parse().ok()?;
    (words.next() == Some("kB")).then(|| kib.saturating_mul(1024))
}

/// `GET` and `OPTIONS /m/{rel_path}` from `storage.root/blobs`, with the headers of the media
/// host (DESIGN 4.6). With `http.dev_serve_media` every blob is served; without it the media
/// host serves the files itself and this route answers export archives only, which the media host
/// hands to the server so that a link stops working at its `expires_at` and not at the next run
/// of the hourly job.
pub(crate) fn media(cfg: &Config) -> Router<AppState> {
    let blobs = Arc::new(cfg.storage.root.join("blobs"));
    let origin = Arc::new(cfg.http.public_origin.clone());
    let everything = cfg.http.dev_serve_media;
    let (b, o) = (blobs, origin.clone());
    Router::new().route(
        "/m/{*rel_path}",
        get(
            move |axum::extract::Path(rel): axum::extract::Path<String>,
                  axum::extract::State(pool): axum::extract::State<sqlx::PgPool>,
                  headers: HeaderMap| {
                let (b, o) = (b.clone(), o.clone());
                async move {
                    match export_link_live(&pool, &rel).await {
                        Ok(true) => {}
                        Ok(false) => {
                            return ApiError::new(ErrorCode::NotFound, "not found").into_response();
                        }
                        Err(e) => return e.into_response(),
                    }
                    if !everything && !rel.ends_with(".tar") {
                        return ApiError::new(ErrorCode::NotFound, "not found").into_response();
                    }
                    serve_blob(&b, &o, &rel, &headers).await
                }
            },
        )
        .options(move || {
            let o = origin.clone();
            async move { preflight(&o) }
        }),
    )
}

/// Whether a request for `rel` may be answered: any blob that is not an export archive, and an
/// archive only while its export is ready and its `expires_at` has not passed. An archive no
/// export names is a missing one, the same answer as for a link past its days.
async fn export_link_live(pool: &sqlx::PgPool, rel: &str) -> Result<bool, ApiError> {
    let Some((_, name)) = blob_path(Path::new(""), rel) else {
        return Ok(true);
    };
    if name.ext != sn_store::Ext::Tar {
        return Ok(true);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM exports WHERE blob_key = $1 AND state = 1 \
         AND expires_at IS NOT NULL AND expires_at > clock_timestamp())",
    )
    .bind(name.key.0.to_vec())
    .fetch_one(pool)
    .await
    .map_err(|e| ApiError::internal("reading an export link", &e))
}

/// Whether `path` is exactly the layout of an export archive in the blob store, `/m/ab/cd/` and
/// 64 lowercase hex digits and `.tar`, which is the one path the media host hands to the server.
fn is_archive_layout(path: &str) -> bool {
    let hex = |s: &str, n: usize| {
        s.len() == n && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    let Some(rest) = path.strip_prefix("/m/") else {
        return false;
    };
    matches!(
        rest.split('/').collect::<Vec<_>>().as_slice(),
        [a, b, c] if hex(a, 2) && hex(b, 2) && c.strip_suffix(".tar").is_some_and(|h| hex(h, 64))
    )
}

/// `raw` with its percent escapes decoded once, the way the media host's matcher reads a path;
/// None when an escape is not two hex digits or the bytes are not UTF-8.
fn decoded_once(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        if byte == b'%' {
            let pair = raw.get(at + 1..at + 3)?;
            if !pair.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(pair, 16).ok()?);
            at += 3;
        } else {
            out.push(byte);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The archive path a request names when it spells it with dot segments, empty segments or
/// escapes: the media host matches the path after those are resolved and hands the server the
/// path as it came, so `/m/ab//cd/..`, `/x/../m/ab/cd/..` and `/m/ab%2Fcd/..` all reach it.
/// None when the path is already the layout, or does not clean to it. A trailing slash, raw or
/// left by an escape or a last dot segment, is not cleaned away: the media host refuses that one
/// before it reaches the server.
fn cleaned_archive_path(raw: &str) -> Option<String> {
    if is_archive_layout(raw) || raw.ends_with('/') {
        return None;
    }
    let decoded = decoded_once(raw)?;
    // The slash the media host refuses is the one left after decoding and resolving, so an escaped
    // slash or a last dot segment (`.tar%2F`, `.tar/.`, `.tar/x/..`) is not an archive either.
    if matches!(decoded.rsplit('/').next(), Some("" | "." | "..")) {
        return None;
    }
    let mut kept: Vec<&str> = Vec::new();
    for segment in decoded.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                kept.pop();
            }
            other => kept.push(other),
        }
    }
    let clean = format!("/{}", kept.join("/"));
    is_archive_layout(&clean).then_some(clean)
}

/// Rewrites a request whose path cleans to an export archive into the clean path, before routing,
/// so every spelling of an archive is answered as the clean one is: the archive while its export
/// is ready and unexpired, the answer for a missing archive for every other. The query stays.
pub(crate) fn archive_spelling(mut req: Request) -> Request {
    if let Some(clean) = cleaned_archive_path(req.uri().path()) {
        let target = match req.uri().query() {
            Some(query) => format!("{clean}?{query}"),
            None => clean,
        };
        if let Ok(uri) = target.parse::<Uri>() {
            *req.uri_mut() = uri;
        }
    }
    req
}

fn preflight(origin: &str) -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    let h = resp.headers_mut();
    insert(h, "access-control-allow-origin", origin);
    insert(h, "access-control-allow-methods", "GET, HEAD");
    insert(h, "access-control-allow-headers", "Range");
    insert(h, "access-control-max-age", "86400");
    resp
}

fn insert(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        headers.insert(name, v);
    }
}

/// The blob a request path names: exactly `ab/cd/<64 hex>.<ext>` as the store lays it out.
fn blob_path(blobs: &Path, rel: &str) -> Option<(PathBuf, BlobName)> {
    let file = rel.rsplit('/').next()?;
    let name = BlobName::parse(file)?;
    (name.rel_path() == rel).then(|| (blobs.join(rel), name))
}

async fn serve_blob(blobs: &Path, origin: &str, rel: &str, req: &HeaderMap) -> Response {
    let not_found = || ApiError::new(ErrorCode::NotFound, "not found").into_response();
    let Some((path, name)) = blob_path(blobs, rel) else {
        return not_found();
    };
    // The photo of an Instant is never served by address, to anyone, even one who has the name.
    if name.ext == sn_store::Ext::Private {
        return not_found();
    }
    let Ok(mut file) = tokio::fs::File::open(&path).await else {
        return not_found();
    };
    let size = match file.metadata().await {
        Ok(m) if m.is_file() => m.len(),
        _ => return not_found(),
    };
    let range = match req.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        Some(spec) => match parse_range(spec, size) {
            Ranged::Whole => None,
            Ranged::Part(start, end) => Some((start, end)),
            Ranged::Unsatisfiable => {
                let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
                media_headers(resp.headers_mut(), origin, name);
                insert(
                    resp.headers_mut(),
                    "content-range",
                    &format!("bytes */{size}"),
                );
                return resp;
            }
        },
        None => None,
    };
    let (start, end) = range.unwrap_or((0, size.saturating_sub(1)));
    let len = if size == 0 { 0 } else { end - start + 1 };
    if let Err(e) = file.seek(std::io::SeekFrom::Start(start)).await {
        return ApiError::internal("reading a media file", &e).into_response();
    }
    let status = if range.is_some() {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    let mut resp = (status, Body::from_stream(file_chunks(file.take(len)))).into_response();
    let h = resp.headers_mut();
    media_headers(h, origin, name);
    insert(h, "content-type", name.ext.content_type());
    insert(h, "content-length", &len.to_string());
    if range.is_some() {
        insert(h, "content-range", &format!("bytes {start}-{end}/{size}"));
    }
    resp
}

/// How much of a media file one piece of a response body holds.
const MEDIA_CHUNK: usize = 64 * 1024;

/// The bytes of `file` in pieces of at most `MEDIA_CHUNK`, read only as the body is sent: a
/// response holds one piece at a time, and a HEAD, whose body is never sent, reads nothing.
fn file_chunks(
    file: tokio::io::Take<tokio::fs::File>,
) -> impl futures_util::Stream<Item = std::io::Result<axum::body::Bytes>> {
    futures_util::stream::try_unfold(file, |mut file| async move {
        let mut piece = vec![0u8; MEDIA_CHUNK];
        let read = file.read(&mut piece).await?;
        if read == 0 {
            return Ok(None);
        }
        piece.truncate(read);
        Ok(Some((axum::body::Bytes::from(piece), file)))
    })
}

/// The headers of the media host for every answer of a blob (DESIGN 4.6).
fn media_headers(h: &mut HeaderMap, origin: &str, name: BlobName) {
    insert(h, "access-control-allow-origin", origin);
    insert(
        h,
        "access-control-expose-headers",
        "Content-Range, Content-Length, Accept-Ranges",
    );
    insert(h, "cross-origin-resource-policy", "cross-origin");
    // An export archive is one user's data behind a link that expires: no shared cache keeps it.
    // The other blobs never change under their name.
    if name.ext == sn_store::Ext::Tar {
        insert(h, "cache-control", "private, no-store");
    } else {
        insert(h, "cache-control", "public, max-age=31536000, immutable");
    }
    insert(h, "x-content-type-options", "nosniff");
    insert(h, "accept-ranges", "bytes");
    if matches!(name.ext, sn_store::Ext::Bin | sn_store::Ext::Tar) {
        insert(h, "content-disposition", "attachment");
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Ranged {
    Whole,
    /// First and last byte, inclusive.
    Part(u64, u64),
    Unsatisfiable,
}

/// One `bytes=` range of RFC 9110 section 14.1.2 against a file of `size` bytes. A header this
/// does not understand, or several ranges, serves the whole file, which the RFC allows.
fn parse_range(spec: &str, size: u64) -> Ranged {
    let Some(set) = spec.trim().strip_prefix("bytes=") else {
        return Ranged::Whole;
    };
    if set.contains(',') {
        return Ranged::Whole;
    }
    let Some((first, last)) = set.split_once('-') else {
        return Ranged::Whole;
    };
    let (first, last) = (first.trim(), last.trim());
    let number = |s: &str| -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    if first.is_empty() {
        // bytes=-N: the last N bytes.
        let Some(suffix) = number(last) else {
            return Ranged::Whole;
        };
        if suffix == 0 || size == 0 {
            return Ranged::Unsatisfiable;
        }
        return Ranged::Part(size.saturating_sub(suffix), size - 1);
    }
    // bytes=A- and bytes=A-B, B clamped to the end.
    let Some(start) = number(first) else {
        return Ranged::Whole;
    };
    let end = if last.is_empty() {
        None
    } else {
        match number(last) {
            Some(end) if end >= start => Some(end),
            _ => return Ranged::Whole,
        }
    };
    if start >= size {
        return Ranged::Unsatisfiable;
    }
    Ranged::Part(start, end.map_or(size - 1, |e| e.min(size - 1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ab/cd/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.tar";

    #[test]
    fn every_spelling_of_an_archive_path_cleans_to_the_layout() {
        let clean = format!("/m/{KEY}");
        for raw in [
            format!("/m//{KEY}"),
            format!("/m/ab//cd/{}", &KEY[6..]),
            format!("/m/./{KEY}"),
            format!("/m/ab/../{KEY}"),
            format!("/x/../m/{KEY}"),
            format!("//m/{KEY}"),
            format!("/m/ab%2Fcd/{}", &KEY[6..]),
            format!("/m/ab%2fcd/{}", &KEY[6..]),
            format!("/m/%2e%2e/m/{KEY}"),
            format!("/m/{}%66.tar", &KEY[..KEY.len() - 5]),
        ] {
            assert_eq!(
                cleaned_archive_path(&raw).as_deref(),
                Some(clean.as_str()),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_path_that_is_already_the_layout_or_does_not_clean_to_it_is_left_alone() {
        for raw in [
            format!("/m/{KEY}"),
            format!("/m/{KEY}/"),
            format!("/m/ab/cd/{}", KEY[6..].to_uppercase()),
            format!("/m/ab%252Fcd/{}", &KEY[6..]),
            format!("/m/%2e%2e/{KEY}"),
            format!("/m/ab/cd/{}.jpg", &KEY[6..KEY.len() - 4]),
            format!("/m/ab/cd/{}%00.tar", &KEY[6..KEY.len() - 4]),
            format!("/m/ab/cd/{}%zz", &KEY[6..]),
            format!("/api/v1/x/../../m/{KEY}"),
            "/m/ab/x.tar".to_owned(),
            "/healthz".to_owned(),
        ] {
            assert_eq!(cleaned_archive_path(&raw), None, "{raw}");
        }
    }

    #[test]
    fn a_trailing_slash_is_judged_on_the_decoded_path() {
        // The media host refuses a path that ends in a slash after it is decoded and resolved, so
        // none of these may be rewritten to the archive: an escaped slash, a trailing dot segment.
        for raw in [
            format!("/m/{KEY}%2F"),
            format!("/m/{KEY}%2f"),
            format!("/m/{KEY}/."),
            format!("/m/{KEY}/x/.."),
            format!("/m/{KEY}/%2e"),
            format!("/m/{KEY}/%2e%2e/"),
        ] {
            assert_eq!(cleaned_archive_path(&raw), None, "{raw}");
        }
    }

    #[test]
    fn an_escape_must_be_two_hex_digits_and_nothing_else() {
        // from_str_radix reads a sign as part of the number, so `%+f` would pass for `%0f`.
        let stem = &KEY[..KEY.len() - 6];
        for raw in [format!("/m/{stem}%+f.tar"), format!("/m/{stem}%-f.tar")] {
            assert_eq!(decoded_once(&raw), None, "{raw}");
            assert_eq!(cleaned_archive_path(&raw), None, "{raw}");
        }
        assert_eq!(decoded_once("/a%2Fb").as_deref(), Some("/a/b"));
    }

    #[test]
    fn the_rewrite_keeps_the_query_and_the_method() {
        let req = Request::builder()
            .method("HEAD")
            .uri(format!("/m//{KEY}?x=1"))
            .body(Body::empty())
            .unwrap();
        let out = archive_spelling(req);
        assert_eq!(out.uri().to_string(), format!("/m/{KEY}?x=1"));
        assert_eq!(out.method(), "HEAD");
        let plain = Request::builder()
            .uri("/healthz")
            .body(Body::empty())
            .unwrap();
        assert_eq!(archive_spelling(plain).uri().to_string(), "/healthz");
    }

    #[test]
    fn vm_rss_reads_kib() {
        let status = "Name:\tsnd\nVmPeak:\t  999 kB\nVmRSS:\t   2048 kB\nThreads:\t9\n";
        assert_eq!(vm_rss(status), Some(2048 * 1024));
        assert_eq!(vm_rss("VmRSS:\t12 MB\n"), None);
        assert_eq!(vm_rss("Name:\tsnd\n"), None);
        assert_eq!(vm_rss("VmRSS:\tlots kB\n"), None);
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-0", 10), Ranged::Part(0, 0));
        assert_eq!(parse_range("bytes=2-5", 10), Ranged::Part(2, 5));
        assert_eq!(parse_range("bytes=2-", 10), Ranged::Part(2, 9));
        assert_eq!(parse_range("bytes=2-50", 10), Ranged::Part(2, 9));
        assert_eq!(parse_range("bytes=-3", 10), Ranged::Part(7, 9));
        assert_eq!(parse_range("bytes=-30", 10), Ranged::Part(0, 9));
        assert_eq!(parse_range("bytes=10-", 10), Ranged::Unsatisfiable);
        assert_eq!(parse_range("bytes=-0", 10), Ranged::Unsatisfiable);
        assert_eq!(parse_range("bytes=0-", 0), Ranged::Unsatisfiable);
        assert_eq!(parse_range("bytes=5-2", 10), Ranged::Whole);
        assert_eq!(parse_range("bytes=0-1,4-5", 10), Ranged::Whole);
        assert_eq!(parse_range("items=0-1", 10), Ranged::Whole);
        assert_eq!(parse_range("bytes=x-1", 10), Ranged::Whole);
        assert_eq!(parse_range("bytes=1", 10), Ranged::Whole);
        assert_eq!(parse_range("bytes=+1-2", 10), Ranged::Whole);
    }

    #[test]
    fn only_a_blob_path_maps_to_a_file() {
        let hex = "ab".repeat(32);
        let blobs = Path::new("/srv/blobs");
        let ok = blob_path(blobs, &format!("ab/ab/{hex}.jpg"));
        assert_eq!(
            ok.map(|(p, _)| p),
            Some(blobs.join(format!("ab/ab/{hex}.jpg")))
        );
        for rel in [
            format!("ab/cd/{hex}.jpg"),
            format!("ab/ab/{hex}.jpg/"),
            format!("x/ab/ab/{hex}.jpg"),
            format!("ab/ab/../{hex}.jpg"),
            "blob_key.secret".to_owned(),
            String::new(),
        ] {
            assert!(blob_path(blobs, &rel).is_none(), "{rel}");
        }
    }
}
