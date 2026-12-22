//! `media.process_video` (DESIGN 4.9.4, 4.11): probe and check the upload, transcode the ladder
//! and the poster in one FFmpeg run cut at the duration limit, take the poster's ThumbHash
//! through the image worker, then copy every output the parent accepts into staging while hashing
//! it, with the media playlists rewritten to blob URLs and the master written by the parent, and
//! store them in one transaction that moves the asset to ready, with the duration the playlists
//! play, and enqueues its settling.

use std::path::Path;
use std::time::{Duration, Instant};

use sn_core::BoxFut;
use sn_jobs::{ClaimedJob, JobError, JobHandler};
use sn_store::{BlobName, Ext};
use sqlx::PgConnection;

use crate::hls::{self, MediaPlaylist, Variant};
use crate::jobs::{
    self, Ready, Staged, Started, VIDEO_KIND, copy_to_staging, exit_label, fail_attempt,
    fail_dead_asset, prepare_work, remove_dir, retryable,
};
use crate::video::{self, Rung};
use crate::worker::{self, Fail, FailCode, ImageRequest, internal};
use crate::{Media, UploadPurpose, sandbox};

/// The lease of DESIGN 4.11: longer than the 15 minutes FFmpeg may run.
const LEASE: Duration = Duration::from_secs(20 * 60);
/// FFmpeg's wall time (DESIGN 4.9.4 step 4).
const WALL: Duration = Duration::from_secs(15 * 60);
/// A playlist the parent reads back; a 60 s clip's is under a kilobyte.
const MAX_PLAYLIST_BYTES: u64 = 1 << 20;
/// The width the image worker renders the poster at to compute its ThumbHash; the rendition is
/// not kept.
const THUMB_WIDTH: u32 = 320;
/// Running video jobs one user may have at once.
const VIDEO_JOBS_PER_USER: i64 = 1;
/// The largest init segment read; FFmpeg's are about a kilobyte.
const MAX_INIT_BYTES: u64 = 1 << 20;
/// The least wait before a failed video job runs again.
const VIDEO_RETRY_FLOOR: Duration = Duration::from_secs(30);
/// The order of the variants in the master playlist, 480 first for Safari, which plays the first
/// variant listed. hls.js chooses its own first level, so the web player sets its start level.
const MASTER_ORDER: [&str; 4] = ["480", "720", "360", "src"];

pub(crate) struct VideoJob {
    media: Media,
}

/// What a successful run leaves for the store step.
struct Transcoded {
    probe: video::Probe,
    ladder: Vec<Rung>,
    thumbhash: Vec<u8>,
    poster: (u32, u32),
}

impl VideoJob {
    pub(crate) fn new(media: Media) -> VideoJob {
        VideoJob { media }
    }

    /// The wall time FFmpeg gets: 15 minutes, or what a test set.
    fn wall(&self) -> Duration {
        #[cfg(feature = "test-seams")]
        if let Some(wall) = self.media.inner.seams.video_timeout() {
            return wall;
        }
        WALL
    }

    async fn process(&self, job: &ClaimedJob) -> Result<(), JobError> {
        let Some(started) = jobs::start(&self.media, job).await? else {
            return Ok(());
        };
        let mut guard = Abandoned {
            media: self.media.clone(),
            job: Some(job.clone()),
            work: started.work.clone(),
        };
        let outcome = self.attempt(job, &started).await;
        guard.job = None;
        remove_dir(&started.work).await;
        outcome
    }

    async fn attempt(&self, job: &ClaimedJob, started: &Started) -> Result<(), JobError> {
        let inner = &self.media.inner;
        let (media_id, staging, work) = (started.media_id, &started.staging, &started.work);
        prepare_work(staging, work)
            .await
            .map_err(|e| retryable("copying the upload into the job", e))?;
        let began = Instant::now();
        let result = if started.purpose.is_video() {
            self.run(started.purpose, work).await
        } else {
            Err(internal(format!(
                "{:?} is no video purpose",
                started.purpose
            )))
        };
        inner
            .metrics
            .histogram("sn_media_processing_duration_us", &[("kind", "video")])
            .observe_us(u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX));
        inner
            .metrics
            .counter(
                "sn_media_worker_exit_total",
                &[("code", exit_label(result.as_ref().err().map(|e| e.0)))],
            )
            .inc();
        let done = match result {
            Ok(done) => done,
            Err((code, detail)) => {
                return fail_attempt(&self.media, job, media_id, staging, code, &detail).await;
            }
        };
        let (staged, played_ms) = match stage_outputs(&self.media, &work.join("out"), &done).await {
            Ok(made) => made,
            Err(((code, detail), missing)) => {
                let failed = fail_attempt(&self.media, job, media_id, staging, code, &detail).await;
                // An output FFmpeg wrote and the parent then found gone is retried once only.
                return match failed {
                    Err(JobError::Retryable(message)) if missing => {
                        Err(JobError::RetryOnce(message))
                    }
                    other => other,
                };
            }
        };
        let (width, height) = video::displayed(&done.probe);
        let ready = Ready {
            width: i32::try_from(width).unwrap_or(i32::MAX),
            height: i32::try_from(height).unwrap_or(i32::MAX),
            thumbhash: done.thumbhash,
            duration_ms: Some(stored_duration_ms(
                played_ms,
                inner.cfg.max_video_duration_ms,
            )),
        };
        jobs::store_ready(
            &self.media,
            job,
            media_id,
            started.owner,
            staging,
            staged,
            ready,
        )
        .await
    }

    /// Probe, check, transcode, and the poster's ThumbHash. Every failure carries its code.
    async fn run(&self, purpose: UploadPurpose, work: &Path) -> Result<Transcoded, Fail> {
        let cfg = &self.media.inner.cfg;
        let input = work.join("in").join("input");
        let out = work.join("out");
        let probe = video::probe(cfg, &input).await?;
        video::check(&probe, purpose, cfg.max_video_duration_ms)?;
        let ladder = video::ladder(&probe);
        video::transcode_within(cfg, &input, &out, &probe, &ladder, self.wall()).await?;
        let (thumbhash, poster) = self.poster_thumbhash(work, &out).await?;
        Ok(Transcoded {
            probe,
            ladder,
            thumbhash,
            poster,
        })
    }

    /// The poster's ThumbHash and size from the image worker, run on a copy of the poster in a
    /// job folder of its own (`work/<lease>/poster/{in,out}`), so the worker sees nothing of the
    /// HLS outputs. The poster is FFmpeg's own output, already checked: a failure here is the
    /// server's (`internal`), except a timeout or kill, which keeps its code.
    async fn poster_thumbhash(
        &self,
        work: &Path,
        out: &Path,
    ) -> Result<(Vec<u8>, (u32, u32)), Fail> {
        let cfg = &self.media.inner.cfg;
        let job = work.join("poster");
        let input = job.join("in").join("input");
        let (from, to, poster_out) = (out.to_path_buf(), input.clone(), job.join("out"));
        jobs::blocking(move || {
            std::fs::create_dir_all(to.parent().unwrap_or(&poster_out))?;
            std::fs::create_dir_all(&poster_out)?;
            let mut source = sandbox::open_child_output(&from, Path::new("poster.jpg"))?;
            let mut copy = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&to)?;
            std::io::copy(&mut source, &mut copy)?;
            copy.sync_all()
        })
        .await
        .map_err(|e| internal(format!("copying the poster: {e}")))?;
        let req = ImageRequest {
            input,
            out_dir: job.join("out"),
            max_pixels: cfg.max_image_pixels,
            max_input_bytes: cfg.max_image_bytes,
            widths: vec![THUMB_WIDTH],
            jpeg_quality: cfg.jpeg_quality,
            max_memory_bytes: cfg.worker_memory_limit_bytes,
        };
        match worker::run_image(cfg, &req).await {
            Ok(result) => Ok((result.thumbhash, (result.width, result.height))),
            Err((code @ (FailCode::Timeout | FailCode::Killed), detail)) => Err((code, detail)),
            Err((code, detail)) => Err(internal(format!(
                "the poster's thumbhash: {}: {detail}",
                exit_label(Some(code))
            ))),
        }
    }
}

/// The duration stored for an asset: what its first rung's playlist plays, at most the limit
/// every run cuts at, since the playlists' rounded `#EXTINF` lengths can sum a few milliseconds
/// past it.
fn stored_duration_ms(played_ms: u32, limit_ms: u32) -> i32 {
    i32::try_from(played_ms.min(limit_ms)).unwrap_or(i32::MAX)
}

/// A started attempt whose future is dropped before it ends (its task aborted, or its lease
/// lost): FFmpeg dies with its handle (`kill_on_drop`), the work folder is removed, and only once
/// it is gone is the job given back to ready (`JobQueue::release`, its attempt not spent), which
/// frees the user's running slot before the lease ends while never letting a new attempt start
/// beside an old one still holding its files. A folder that will not go keeps the lease until it
/// passes. The release is fenced by the lease token, so after a lost lease it changes nothing; at
/// a shutdown the runner's own release after `stopped` usually comes first.
struct Abandoned {
    media: Media,
    job: Option<ClaimedJob>,
    work: std::path::PathBuf,
}

impl Drop for Abandoned {
    fn drop(&mut self) {
        let Some(job) = self.job.take() else {
            return;
        };
        let work = self.work.clone();
        let removed = remove_now(&work);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let media = self.media.clone();
        runtime.spawn(async move {
            // On Windows a killed FFmpeg holds its files open until it has exited.
            let mut removed = removed;
            for _ in 0..REMOVE_TRIES {
                if removed {
                    break;
                }
                tokio::time::sleep(REMOVE_PAUSE).await;
                let again = work.clone();
                removed = tokio::task::spawn_blocking(move || remove_now(&again))
                    .await
                    .unwrap_or(false);
            }
            if !removed {
                tracing::warn!(path = %work.display(), "a stopped job's work folder stayed; its lease passes and upload.gc removes it");
                return;
            }
            if let Err(e) = media.inner.jobs.release(&job, "the attempt was stopped").await {
                tracing::warn!(id = %job.id, error = %e, "releasing a stopped video job");
            }
        });
    }
}

/// Tries to remove a work folder once; true when it is gone.
fn remove_now(work: &Path) -> bool {
    match std::fs::remove_dir_all(work) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// A stopped job's folder is tried again this often, this long apart.
const REMOVE_TRIES: u32 = 40;
const REMOVE_PAUSE: Duration = Duration::from_millis(250);

/// Copies what the parent accepts from `out` into staging files of the server's own, hashing each
/// into its blob key (DESIGN 4.9.4 step 5, 4.9.5): the poster; for each rung its media playlist,
/// read bounded and checked line by line, then the init and segments it names, each opened
/// through `sandbox::open_child_output`, then the playlist rewritten to their blob URLs; last the
/// master the parent writes, in `MASTER_ORDER`, each variant's bandwidth measured from its
/// segments (`hls::peak_bandwidth`). Nothing else in `out` is read. Returns the staged files and
/// the length the first rung plays. On a blocking thread; on any error the copies made so far are
/// removed. A playlist that breaks the rules is the output of this upload and fails the same way
/// each time: `corrupt`, final; a failing read or write is `internal`, retried. The flag beside
/// the failure is true when an output of FFmpeg's (the poster, a rung's playlist, or a file it
/// names) is missing on disk: `internal`, retried once only (`JobError::RetryOnce`), since a
/// second run that loses it too will not recover. A staging file the server fails to create is no
/// such output and is retried as any internal error.
async fn stage_outputs(
    media: &Media,
    out: &Path,
    done: &Transcoded,
) -> Result<(Vec<Staged>, u32), (Fail, bool)> {
    let max_duration_ms = media.inner.cfg.max_video_duration_ms;
    let keys = media.inner.keys.clone();
    let store = media.inner.store.clone();
    let prefix = media.inner.prefix.clone();
    let out = out.to_path_buf();
    let ladder = done.ladder.clone();
    let poster = done.poster;
    let made = jobs::blocking(move || {
        let mut staged: Vec<Staged> = Vec::new();
        let url = |name: BlobName| sn_store::media_url(&prefix, name);
        let stage = |staged: &mut Vec<Staged>,
                     file_name: String,
                     source: &mut dyn std::io::Read,
                     ext: Ext,
                     size: (Option<i32>, Option<i32>, Option<i32>)|
         -> std::io::Result<(BlobName, u64)> {
            // A file the server fails to write is no missing output of FFmpeg's.
            let (path, name, bytes) = copy_to_staging(
                &keys,
                store.as_ref(),
                source,
                ext,
                sandbox::MAX_CHILD_FILE_BYTES,
            )
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => std::io::Error::other(e),
                _ => e,
            })?;
            staged.push(Staged {
                file_name,
                name,
                path,
                size: bytes,
                width: size.0,
                height: size.1,
                bitrate: size.2,
            });
            Ok((name, u64::try_from(bytes).unwrap_or(0)))
        };
        let result = (|| {
            let invalid = |e: String| std::io::Error::new(std::io::ErrorKind::InvalidData, e);
            let side = |v: u32| Some(i32::try_from(v).unwrap_or(i32::MAX));
            let mut poster_file = sandbox::open_child_output(&out, Path::new("poster.jpg"))?;
            stage(
                &mut staged,
                "poster".to_owned(),
                &mut poster_file,
                Ext::Jpg,
                (side(poster.0), side(poster.1), None),
            )?;
            let mut variants: Vec<(&'static str, Variant)> = Vec::new();
            let mut played_ms = None;
            for rung in &ladder {
                let dir = out.join(rung.name);
                let text = worker::read_child_file(&dir, "index.m3u8", MAX_PLAYLIST_BYTES)?;
                let text = String::from_utf8(text).map_err(|e| invalid(e.to_string()))?;
                let playlist = MediaPlaylist::parse(&text, video::max_segments(max_duration_ms))
                    .map_err(|e| playlist_error(rung.name, e))?;
                played_ms.get_or_insert(playlist.duration_ms());
                let lengths: Vec<(&str, u32)> = playlist.segments();
                let mut urls: Vec<(String, String)> = Vec::new();
                let mut sizes: Vec<(u32, u64)> = Vec::new();
                let mut codecs = None;
                for file in playlist.names() {
                    let mut source = sandbox::open_child_output(&dir, Path::new(file))?;
                    let (name, bytes) = if file.ends_with(".mp4") {
                        // The init is read whole, bounded, for the codecs the master names.
                        let mut init = Vec::new();
                        std::io::Read::read_to_end(
                            &mut std::io::Read::take(&mut source, MAX_INIT_BYTES + 1),
                            &mut init,
                        )?;
                        if u64::try_from(init.len()).unwrap_or(u64::MAX) > MAX_INIT_BYTES {
                            return Err(invalid(format!("{}/{file} is too large", rung.name)));
                        }
                        codecs = Some(hls::codecs(&init).map_err(|e| {
                            std::io::Error::other(format!("{}/{file}: {e}", rung.name))
                        })?);
                        stage(
                            &mut staged,
                            format!("hls/{}/{file}", rung.name),
                            &mut init.as_slice(),
                            Ext::Mp4,
                            (None, None, None),
                        )?
                    } else {
                        stage(
                            &mut staged,
                            format!("hls/{}/{file}", rung.name),
                            &mut source,
                            Ext::M4s,
                            (None, None, None),
                        )?
                    };
                    if let Some((_, ms)) = lengths.iter().find(|(n, _)| *n == file) {
                        sizes.push((*ms, bytes));
                    }
                    urls.push((file.to_owned(), url(name)));
                }
                let rewritten = playlist
                    .render(|n| urls.iter().find(|u| u.0 == n).map(|u| u.1.clone()))
                    .map_err(invalid)?;
                let kbps = i32::try_from(rung.video_kbps + rung.audio_kbps).unwrap_or(i32::MAX);
                let (name, _) = stage(
                    &mut staged,
                    format!("hls/{}/index.m3u8", rung.name),
                    &mut rewritten.as_bytes(),
                    Ext::M3u8,
                    (side(rung.width), side(rung.height), Some(kbps)),
                )?;
                variants.push((
                    rung.name,
                    Variant {
                        bandwidth: hls::peak_bandwidth(&sizes, playlist.target_ms()),
                        width: rung.width,
                        height: rung.height,
                        codecs: codecs
                            .ok_or_else(|| invalid(format!("{} has no init", rung.name)))?,
                        url: url(name),
                    },
                ));
            }
            variants.sort_by_key(|(rung, _)| MASTER_ORDER.iter().position(|r| r == rung));
            let variants: Vec<Variant> = variants.into_iter().map(|(_, v)| v).collect();
            stage(
                &mut staged,
                "hls/master.m3u8".to_owned(),
                &mut hls::master(&variants).as_bytes(),
                Ext::M3u8,
                (None, None, None),
            )?;
            Ok(played_ms.unwrap_or(0))
        })();
        match result {
            Ok(played_ms) => Ok((staged, played_ms)),
            Err(e) => {
                for s in &staged {
                    let _ = std::fs::remove_file(&s.path);
                }
                Err(e)
            }
        }
    })
    .await;
    made.map_err(|e: std::io::Error| staging_failure(&e))
}

/// The failure of staging the outputs: a playlist that breaks the rules is the output of this
/// upload (`corrupt`, final), one that lists more segments than the limit allows is a size
/// (`too_large`, final) and never a corrupt file, a missing output is retried once, and anything
/// else is `internal`.
fn staging_failure(e: &std::io::Error) -> (Fail, bool) {
    let detail = format!("staging the video outputs: {e}");
    match e.kind() {
        std::io::ErrorKind::InvalidData => ((FailCode::Corrupt, detail), false),
        std::io::ErrorKind::QuotaExceeded => ((FailCode::TooLarge, detail), false),
        std::io::ErrorKind::NotFound => (internal(detail), true),
        _ => (internal(detail), false),
    }
}

/// The error of a rung's playlist: invalid data, or a quota where it lists too many segments.
fn playlist_error(rung: &str, e: hls::PlaylistError) -> std::io::Error {
    let kind = match e {
        hls::PlaylistError::TooManySegments(_) => std::io::ErrorKind::QuotaExceeded,
        hls::PlaylistError::Other(_) => std::io::ErrorKind::InvalidData,
    };
    std::io::Error::new(kind, format!("{rung}/index.m3u8: {e}"))
}

impl JobHandler for VideoJob {
    fn kind(&self) -> &'static str {
        VIDEO_KIND
    }

    fn lease(&self) -> Duration {
        LEASE
    }

    fn concurrency(&self) -> usize {
        self.media.inner.cfg.video_workers.max(1)
    }

    /// One video job per user at a time, so at the shipped two workers one user's slow uploads
    /// leave the other worker to everyone else. The queue counts a user's running media jobs of
    /// every kind against this, so a running image also holds a video back until it ends.
    fn per_owner(&self) -> i64 {
        VIDEO_JOBS_PER_USER
    }

    /// A failed video waits at least this long, so other users' waiting videos start first.
    fn min_retry_delay(&self) -> Duration {
        VIDEO_RETRY_FLOOR
    }

    fn run<'a>(&'a self, job: &'a ClaimedJob) -> BoxFut<'a, Result<(), JobError>> {
        Box::pin(self.process(job))
    }

    /// At a shutdown past the drain limit the runner releases the lease, then this removes the
    /// work folder, awaited before the runtime ends: the drop guard's own retries run on that
    /// runtime and may not get to.
    fn stopped<'a>(&'a self, job: &'a ClaimedJob) -> BoxFut<'a, ()> {
        Box::pin(jobs::remove_stopped_work(&self.media, job))
    }

    fn on_dead<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(fail_dead_asset(&self.media, conn, job, last_error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The time limits of DESIGN 4.11 and 4.9.4: FFmpeg gets 15 minutes, the lease 20.
    #[test]
    fn time_limits() {
        assert_eq!(WALL, Duration::from_secs(15 * 60));
        assert_eq!(LEASE, Duration::from_secs(20 * 60));
        assert!(LEASE > WALL);
    }

    /// The stored duration never exceeds the limit: the playlists' rounded `#EXTINF` lengths of
    /// a clip cut at 60 s sum to a few milliseconds more (a measurement saw 60,006).
    #[test]
    fn a_playlist_over_the_segment_limit_is_not_corrupt() {
        use crate::hls::PlaylistError;
        let long = playlist_error("720", PlaylistError::TooManySegments(105));
        assert_eq!(long.kind(), std::io::ErrorKind::QuotaExceeded);
        assert!(long.to_string().contains("720/index.m3u8"), "{long}");
        let bad = playlist_error("720", PlaylistError::Other("a tag".to_owned()));
        assert_eq!(bad.kind(), std::io::ErrorKind::InvalidData);
    }

    /// A refusal for size is a `too_large`, final, and a bad playlist is `corrupt`.
    #[test]
    fn an_output_over_a_limit_fails_as_too_large() {
        let e = std::io::Error::new(std::io::ErrorKind::QuotaExceeded, "x");
        let ((code, _), retry) = staging_failure(&e);
        assert_eq!((code, retry), (FailCode::TooLarge, false));
        let e = std::io::Error::new(std::io::ErrorKind::InvalidData, "x");
        assert_eq!(staging_failure(&e).0.0, FailCode::Corrupt);
    }

    #[test]
    fn stored_duration_capped_at_the_limit() {
        assert_eq!(stored_duration_ms(60_006, 60_000), 60_000);
        assert_eq!(stored_duration_ms(59_990, 60_000), 59_990);
        assert_eq!(stored_duration_ms(u32::MAX, u32::MAX), i32::MAX);
    }
}
