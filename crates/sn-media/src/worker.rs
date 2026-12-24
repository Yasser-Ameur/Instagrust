//! The image worker: the request and reply protocol, the in-process pipeline the child runs, and
//! the parent side that spawns the child in the sandbox and checks what it returns (DESIGN 4.9.3).

use std::borrow::Cow;
use std::fs::File;
use std::io::{BufWriter, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use fast_image_resize as fr;
use image::codecs::jpeg::{JpegDecoder, JpegEncoder};
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::Orientation;
use image::{
    ColorType, DynamicImage, ExtendedColorType, ImageDecoder, ImageError, ImageFormat, Limits,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::sandbox::{self, SandboxSpec};

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct ImageRequest {
    pub input: PathBuf,
    pub out_dir: PathBuf,
    pub max_pixels: u64,
    pub max_input_bytes: u64,
    pub widths: Vec<u32>,
    pub jpeg_quality: u8,
    /// `media.worker_memory_limit_bytes`: the worker refuses an image whose decoding would need
    /// more than 80 percent of it (DESIGN 4.9.3).
    pub max_memory_bytes: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct ImageOutput {
    pub name: String,
    pub file: String,
    pub width: u32,
    pub height: u32,
    pub byte_size: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct ImageResult {
    pub width: u32,
    pub height: u32,
    pub thumbhash: Vec<u8>,
    pub outputs: Vec<ImageOutput>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FailCode {
    UnsupportedFormat,
    BadContainer,
    TooManyPixels,
    TooLarge,
    Corrupt,
    TooLong,
    NotVertical,
    NoVideoStream,
    Timeout,
    Killed,
    Internal,
    TooSmall,
    FrameRateTooHigh,
}

impl FailCode {
    /// All except Timeout, Killed, Internal.
    pub fn is_deterministic(self) -> bool {
        !matches!(
            self,
            FailCode::Timeout | FailCode::Killed | FailCode::Internal
        )
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum WorkerResponse {
    Ok { result: ImageResult },
    Err { code: FailCode, detail: String },
}

pub(crate) type Fail = (FailCode, String);

/// The largest request the child reads; a real one is a few hundred bytes.
const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// The largest reply the parent reads; a real one is under a kilobyte.
const MAX_REPLY_BYTES: usize = 64 * 1024;
/// How much of a child's stderr the parent keeps for the failure detail; the rest is drained.
const STDERR_CAPTURE_BYTES: usize = 64 * 1024;
/// Failure details are cut to this many bytes so a reply stays small.
const MAX_DETAIL_BYTES: usize = 400;
/// Bounds on what a request may ask for, so a request cannot make the child write without limit.
const MAX_WIDTHS: usize = 8;
const MAX_OUTPUT_WIDTH: u32 = 8192;
/// The side of the image the ThumbHash is computed from (DESIGN 4.9.3; the library's own maximum).
const THUMB_SIDE: u32 = 100;
/// A ThumbHash is at most 25 bytes; anything longer in a reply is refused.
const MAX_THUMBHASH_BYTES: usize = 32;
/// `RLIMIT_FSIZE`, `RLIMIT_NOFILE` and the wall timeout of the image worker (DESIGN 4.9.3).
const IMAGE_FILE_BYTES: u64 = 64 * 1024 * 1024;
const IMAGE_OPEN_FILES: u64 = 32;
const IMAGE_WALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The worker's CPU limit stays above its wall timeout, so a spinning child ends as `timeout`.
const IMAGE_CPU_ABOVE_WALL_SECONDS: u64 = 5;
/// The share of the memory limit decoding may plan to use, leaving 20 percent of headroom.
const MEMORY_BUDGET_PERCENT: u64 = 80;
/// Address space the worker uses before it decodes (its code, libraries, stack and allocator),
/// which also covers the small buffers no phase counts: the resizer's coefficients, the JPEG
/// encoder's blocks and the decoders' row buffers.
const MEMORY_BASE_BYTES: u64 = 32 << 20;
/// The per job output quota of the image worker: files and total bytes in `out`.
pub(crate) const IMAGE_QUOTA: Quota = Quota {
    max_files: 16,
    max_bytes: 256 << 20,
    dirs: &[],
};
/// How often the parent looks at a running child's output folder.
const QUOTA_POLL: Duration = Duration::from_millis(200);
/// A limit on what a child may leave in its output folder: entries, bytes, and the names of the
/// only subfolders it may make (the rung folders, for FFmpeg).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Quota {
    pub(crate) max_files: u64,
    pub(crate) max_bytes: u64,
    pub(crate) dirs: &'static [&'static str],
}

/// Pure, in-process. Called by the child and by unit tests, never by snd serve.
///
/// One full size buffer exists after decoding: the decoder's. It is packed to 8 bit samples in
/// place (`pack`), every rendition is resized straight from it, and the Exif orientation is
/// applied to each rendition, never to the full picture (DESIGN 4.9.3).
pub fn process_image(req: &ImageRequest) -> Result<ImageResult, (FailCode, String)> {
    check_request(req)?;
    let bytes = read_input(&req.input, req.max_input_bytes)?;
    let format = image::guess_format(&bytes).map_err(|_| {
        (
            FailCode::UnsupportedFormat,
            "not a JPEG, PNG or WebP file".to_string(),
        )
    })?;
    let budget = memory_budget(req.max_memory_bytes);
    let (mut image, orientation) = decode(&bytes, format, req.max_pixels, budget, &req.widths)?;
    drop(bytes);
    let channels = pack(&mut image)?;
    let stored = (image.width(), image.height());
    let len = usize::try_from(u64::from(stored.0) * u64::from(stored.1) * u64::from(channels))
        .map_err(|e| internal(format!("picture size: {e}")))?;
    let samples = image
        .as_bytes()
        .get(..len)
        .ok_or_else(|| internal("packed picture shorter than its size".to_string()))?;
    let source = Source {
        samples,
        dims: stored,
        channels,
        orientation,
    };
    let (width, height) = display_dims(stored, orientation);

    std::fs::create_dir_all(&req.out_dir).map_err(|e| internal(format!("create out dir: {e}")))?;
    let mut outputs = Vec::with_capacity(req.widths.len());
    for &requested in &req.widths {
        let (w, h) = rendition_dims((width, height), requested);
        let name = format!("img_{requested}");
        let file = format!("{name}.jpg");
        let path = req.out_dir.join(&file);
        let rgb = rendition(&source, (w, h))?;
        write_jpeg(&path, &rgb, w, h, req.jpeg_quality)?;
        drop(rgb);
        let byte_size = std::fs::metadata(&path)
            .map_err(|e| internal(format!("stat output: {e}")))?
            .len();
        outputs.push(ImageOutput {
            name,
            file,
            width: w,
            height: h,
            byte_size,
        });
    }

    let (tw, th) = thumb_dims((width, height));
    let small = rendition(&source, (tw, th))?;
    let rgba: Vec<u8> = small
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|&[r, g, b]| [r, g, b, 255])
        .collect();
    let thumbhash = thumbhash::rgba_to_thumb_hash(tw as usize, th as usize, &rgba);

    Ok(ImageResult {
        width,
        height,
        thumbhash,
        outputs,
    })
}

/// The packed picture every rendition is made from: `channels` (1 or 3) 8 bit samples per pixel,
/// `dims` in the stored orientation, `orientation` still to apply.
struct Source<'a> {
    samples: &'a [u8],
    dims: (u32, u32),
    channels: u32,
    orientation: Orientation,
}

/// Width and height after `orientation`, which swaps them for the quarter turns. The swap is its
/// own inverse, so it also takes display dimensions back to stored ones.
fn display_dims((w, h): (u32, u32), orientation: Orientation) -> (u32, u32) {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (h, w),
        _ => (w, h),
    }
}

/// A rendition `requested` pixels wide, never wider than the picture.
fn rendition_dims((width, height): (u32, u32), requested: u32) -> (u32, u32) {
    let w = requested.min(width);
    (w, scaled(height, w, width))
}

/// The ThumbHash input: the long side at most `THUMB_SIDE`.
fn thumb_dims((width, height): (u32, u32)) -> (u32, u32) {
    if width >= height {
        let tw = THUMB_SIDE.min(width);
        (tw, scaled(height, tw, width))
    } else {
        let th = THUMB_SIDE.min(height);
        (scaled(width, th, height), th)
    }
}

fn pixel_type(channels: u32) -> fr::PixelType {
    if channels == 1 {
        fr::PixelType::U8
    } else {
        fr::PixelType::U8x3
    }
}

/// One picture of `w` x `h` display pixels as 8 bit RGB. It is resized in the stored orientation,
/// then turned and expanded to RGB in one pass into the output buffer (`orient_rgb`). The source
/// itself is the answer, borrowed, when it already has that size, colour and orientation.
fn rendition<'a>(source: &Source<'a>, (w, h): (u32, u32)) -> Result<Cow<'a, [u8]>, Fail> {
    let target = display_dims((w, h), source.orientation);
    let resized: Cow<'a, [u8]> = if target == source.dims {
        Cow::Borrowed(source.samples)
    } else {
        Cow::Owned(resize(source, target)?)
    };
    if source.channels == 3 && source.orientation == Orientation::NoTransforms {
        return Ok(resized);
    }
    Ok(Cow::Owned(orient_rgb(
        &resized,
        source.channels,
        target,
        source.orientation,
    )))
}

/// Lanczos3 from the source to `w` x `h` (stored orientation) with a fresh resizer, so its scratch
/// image (the source width times `h`, for 8 bit pixels) is freed when this returns.
fn resize(source: &Source<'_>, (w, h): (u32, u32)) -> Result<Vec<u8>, Fail> {
    let pixel = pixel_type(source.channels);
    let view = fr::images::ImageRef::new(source.dims.0, source.dims.1, source.samples, pixel)
        .map_err(|e| internal(format!("resize source: {e}")))?;
    let mut target = fr::images::Image::new(w, h, pixel);
    let options =
        fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Lanczos3));
    fr::Resizer::new()
        .resize(&view, &mut target, &options)
        .map_err(|e| internal(format!("resize: {e}")))?;
    Ok(target.into_vec())
}

/// `src`, `iw` x `ih` pixels of `channels` samples in the stored orientation, as RGB in display
/// orientation: each output pixel is read from the stored pixel `orientation` maps it to, with the
/// mappings of `image`'s `rotate90`, `rotate180`, `rotate270`, `fliph` and `flipv`.
fn orient_rgb(
    src: &[u8],
    channels: u32,
    (iw, ih): (u32, u32),
    orientation: Orientation,
) -> Vec<u8> {
    let (w, h) = display_dims((iw, ih), orientation);
    let (iw, ih, c) = (iw as usize, ih as usize, channels as usize);
    let mut out = Vec::with_capacity(w as usize * h as usize * 3);
    for dy in 0..h as usize {
        for dx in 0..w as usize {
            let (x, y) = match orientation {
                Orientation::Rotate90 => (dy, ih - 1 - dx),
                Orientation::Rotate180 => (iw - 1 - dx, ih - 1 - dy),
                Orientation::Rotate270 => (iw - 1 - dy, dx),
                Orientation::FlipHorizontal => (iw - 1 - dx, dy),
                Orientation::FlipVertical => (dx, ih - 1 - dy),
                Orientation::Rotate90FlipH => (dy, dx),
                Orientation::Rotate270FlipH => (iw - 1 - dy, ih - 1 - dx),
                _ => (dx, dy),
            };
            let at = (y * iw + x) * c;
            match src.get(at..at + c) {
                Some(&[l]) => out.extend([l, l, l]),
                Some(&[r, g, b]) => out.extend([r, g, b]),
                _ => out.extend([0, 0, 0]),
            }
        }
    }
    out
}

/// Child entry for `snd media-worker`. Returns the process exit code.
///
/// Reads one JSON request from stdin and writes one JSON reply line to stdout. Exit code 0 means
/// an `ok` reply, 1 an `err` reply from processing, 2 a request that could not be read (also
/// answered with an `internal` reply), and 3 a reply that could not be written.
pub fn child_main(stdin: impl std::io::Read, mut stdout: impl std::io::Write) -> i32 {
    let (response, code) = match read_request(stdin) {
        Err(detail) => (
            WorkerResponse::Err {
                code: FailCode::Internal,
                detail: bounded(detail),
            },
            2,
        ),
        Ok(req) => match process_image(&req) {
            Ok(result) => (WorkerResponse::Ok { result }, 0),
            Err((code, detail)) => (
                WorkerResponse::Err {
                    code,
                    detail: bounded(detail),
                },
                1,
            ),
        },
    };
    write_reply(&mut stdout, &response).map_or(3, |()| code)
}

/// Entry of `snd media-worker <confinement arguments>`: the process confines itself from its
/// arguments before it reads a byte of the request, refuses to go on below the level they allow,
/// then serves one request with `child_main`.
pub fn media_worker_main(
    args: &[std::ffi::OsString],
    stdin: impl std::io::Read,
    mut stdout: impl std::io::Write,
) -> i32 {
    match sandbox::confine_from_args(args) {
        Ok(_) => child_main(stdin, stdout),
        Err(detail) => {
            let response = WorkerResponse::Err {
                code: FailCode::Internal,
                detail: bounded(detail),
            };
            write_reply(&mut stdout, &response).map_or(3, |()| 2)
        }
    }
}

/// Writes one reply line and flushes it.
pub fn write_reply(
    stdout: &mut impl std::io::Write,
    response: &WorkerResponse,
) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(response).map_err(std::io::Error::other)?;
    line.push(b'\n');
    stdout.write_all(&line)?;
    stdout.flush()
}

/// Parent side: spawns `sandbox::launcher_program` (the current executable; env SN_MEDIA_WORKER_BIN only
/// when the weak sandbox is allowed) as
/// `<program> media-worker <confinement arguments>` (sandbox::self_confined_command); the child confines itself before
/// reading; writes the request, reads the reply, kills on timeout.
/// Tests locate the program with Cargo's CARGO_BIN_EXE_<name>, which exists only for binaries of the test's own package:
/// sn-media tests use CARGO_BIN_EXE_media-worker-test (its harness binary ignores the argument), and tests in sn-server use
/// CARGO_BIN_EXE_snd. No test reaches into another package's target directory.
pub async fn run_image(
    cfg: &sn_core::MediaConfig,
    req: &ImageRequest,
) -> Result<ImageResult, (FailCode, String)> {
    check_job_paths(&req.input, &req.out_dir).map_err(internal)?;
    if req.max_memory_bytes != cfg.worker_memory_limit_bytes {
        return Err(internal(format!(
            "request memory limit {} differs from media.worker_memory_limit_bytes {}",
            req.max_memory_bytes, cfg.worker_memory_limit_bytes
        )));
    }
    let program = sandbox::launcher_program(cfg.allow_weak_sandbox).map_err(internal)?;
    let spec = image_spec(cfg, req, &program)?;
    let prepared = sandbox::prepare(&spec).map_err(internal)?;
    let cmd = sandbox::self_confined_command(&prepared, &program, "media-worker");
    let request = serde_json::to_vec(req).map_err(|e| internal(format!("encode request: {e}")))?;
    let deadline = tokio::time::Instant::now() + IMAGE_WALL_TIMEOUT;
    let output = run_child(
        cmd,
        &request,
        IMAGE_WALL_TIMEOUT,
        MAX_REPLY_BYTES,
        FailCode::Internal,
        Some((req.out_dir.clone(), IMAGE_QUOTA)),
    )
    .await?;
    match serde_json::from_slice::<WorkerResponse>(&output.stdout) {
        Ok(WorkerResponse::Ok { result }) => {
            let (out_dir, widths, max_pixels) =
                (req.out_dir.clone(), req.widths.clone(), req.max_pixels);
            blocking(deadline, move || {
                check_result(&out_dir, &widths, max_pixels, result)
            })
            .await
        }
        Ok(WorkerResponse::Err { code, detail }) => Err((code, bounded(detail))),
        Err(_) => Err(no_reply("worker", &output)),
    }
}

/// The sandbox of the image worker (DESIGN 4.9.3): read `in`, write `out`, the configured memory
/// and CPU limits, 64 MiB per file, 32 open files and no new processes.
pub(crate) fn image_spec(
    cfg: &sn_core::MediaConfig,
    req: &ImageRequest,
    program: &Path,
) -> Result<SandboxSpec, Fail> {
    let input_dir = req
        .input
        .parent()
        .ok_or_else(|| internal("input has no directory".to_string()))?;
    Ok(SandboxSpec {
        read_dirs: vec![input_dir.to_path_buf()],
        write_dir: req.out_dir.clone(),
        exec: program.to_path_buf(),
        memory_bytes: cfg.worker_memory_limit_bytes,
        cpu_seconds: cfg
            .worker_cpu_seconds
            .max(IMAGE_WALL_TIMEOUT.as_secs() + IMAGE_CPU_ABOVE_WALL_SECONDS),
        file_bytes: IMAGE_FILE_BYTES,
        open_files: IMAGE_OPEN_FILES,
        no_new_processes: true,
        allow_weak: cfg.allow_weak_sandbox,
        log_denied: sandbox::log_denied_wanted(
            cfg.allow_weak_sandbox,
            std::env::var_os(sandbox::LOG_DENIED_ENV).as_deref(),
        ),
    })
}

/// The request's paths: both absolute and normal (no `.` or `..`, no UNC, device or verbatim
/// prefix on Windows), the input directly inside a folder `in` and `out_dir` named `out`, both
/// under the same job folder (DESIGN 4.6 `work/{job_id}/in`, `work/{job_id}/out`).
pub(crate) fn check_job_paths(input: &Path, out_dir: &Path) -> Result<(), String> {
    use std::path::{Component, Prefix};
    for path in [input, out_dir] {
        if !path.is_absolute() {
            return Err(format!("{} is not absolute", path.display()));
        }
        for component in path.components() {
            match component {
                Component::Normal(_) | Component::RootDir => {}
                Component::Prefix(prefix) => match prefix.kind() {
                    Prefix::Disk(_) => {}
                    _ => {
                        return Err(format!(
                            "{} has a UNC, device or verbatim prefix",
                            path.display()
                        ));
                    }
                },
                Component::CurDir | Component::ParentDir => {
                    return Err(format!("{} is not a normal path", path.display()));
                }
            }
        }
    }
    let input_dir = input
        .parent()
        .filter(|d| d.file_name() == Some(std::ffi::OsStr::new("in")));
    let job_of_input = input_dir.and_then(Path::parent);
    let job_of_out = Some(out_dir)
        .filter(|d| d.file_name() == Some(std::ffi::OsStr::new("out")))
        .and_then(Path::parent);
    match (job_of_input, job_of_out) {
        (Some(a), Some(b)) if a == b && input.file_name().is_some() => Ok(()),
        _ => Err(format!(
            "{} and {} are not work/<job>/in/<file> and work/<job>/out",
            input.display(),
            out_dir.display()
        )),
    }
}

/// The bytes decoding may plan to use for a worker with this memory limit.
pub(crate) fn memory_budget(max_memory_bytes: u64) -> u64 {
    max_memory_bytes / 100 * MEMORY_BUDGET_PERCENT
}

/// What the header tells about a picture: all `memory_estimate` needs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Header {
    pub(crate) input_len: u64,
    /// Width and height as stored, before the orientation.
    pub(crate) dims: (u32, u32),
    /// The decoder's output buffer, its `total_bytes()`.
    pub(crate) decoded_bytes: u64,
    /// Samples per pixel after packing: 1 for grey, 3 for colour.
    pub(crate) channels: u32,
    /// The decoder's own working memory per pixel.
    pub(crate) overhead_per_pixel: u64,
    pub(crate) orientation: Orientation,
}

/// What decoding and resizing a picture will need at its peak, from its header and the requested
/// widths only. Every buffer of a full or rendition size is counted, from the code of
/// `process_image`; the small ones are in `MEMORY_BASE_BYTES`. Two phases, the input freed between:
/// - decode: the input twice (the worker's copy and the JPEG decoder's, or PNG's essential
///   chunks), the decoded buffer and the decoder's own working memory;
/// - renditions: the decoded buffer, packed in place and alive to the end, plus the largest one
///   rendition needs (`rendition_bytes`), the thumbnail's RGBA copy included.
pub(crate) fn memory_estimate(header: &Header, widths: &[u32]) -> u64 {
    let (w, h) = header.dims;
    let pixels = u64::from(w) * u64::from(h);
    let decode = header
        .input_len
        .saturating_mul(2)
        .saturating_add(header.decoded_bytes)
        .saturating_add(pixels.saturating_mul(header.overhead_per_pixel));
    let display = display_dims(header.dims, header.orientation);
    let thumb = thumb_dims(display);
    let thumb_bytes = rendition_bytes(header, thumb).saturating_add(area(thumb, 4));
    let largest = widths
        .iter()
        .map(|&r| rendition_bytes(header, rendition_dims(display, r)))
        .fold(thumb_bytes, u64::max);
    decode
        .max(header.decoded_bytes.saturating_add(largest))
        .saturating_add(MEMORY_BASE_BYTES)
}

/// The buffers one rendition of `w` x `h` display pixels holds at once (`rendition`): the resized
/// picture (`c` bytes per pixel) when the size changes, with either the resizer's scratch image
/// (the source width times the target height, only when both sides change, plus one pixel of
/// alignment slack) or the RGB output of `orient_rgb` (when the picture is grey or turned).
fn rendition_bytes(header: &Header, (w, h): (u32, u32)) -> u64 {
    let c = u64::from(header.channels);
    let (tw, th) = display_dims((w, h), header.orientation);
    let (sw, sh) = header.dims;
    let resized = (tw, th) != (sw, sh);
    let target = if resized { area((tw, th), c) } else { 0 };
    let scratch = if resized && tw != sw && th != sh {
        area((sw, th), c).saturating_add(c)
    } else {
        0
    };
    let output = if c == 3 && header.orientation == Orientation::NoTransforms {
        0
    } else {
        area((w, h), 3)
    };
    target.saturating_add(scratch.max(output))
}

/// The bytes of a `w` x `h` buffer of `bytes_per_pixel`, saturating.
fn area((w, h): (u32, u32), bytes_per_pixel: u64) -> u64 {
    u64::from(w)
        .saturating_mul(u64::from(h))
        .saturating_mul(bytes_per_pixel)
}

pub(crate) fn internal(detail: String) -> Fail {
    (FailCode::Internal, detail)
}

fn bounded(mut detail: String) -> String {
    if detail.len() > MAX_DETAIL_BYTES {
        let mut cut = MAX_DETAIL_BYTES;
        while !detail.is_char_boundary(cut) {
            cut -= 1;
        }
        detail.truncate(cut);
    }
    detail
}

fn read_request(stdin: impl Read) -> Result<ImageRequest, String> {
    let mut bytes = Vec::new();
    stdin
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read request: {e}"))?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(format!("request exceeds {MAX_REQUEST_BYTES} bytes"));
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("malformed request: {e}"))
}

fn check_request(req: &ImageRequest) -> Result<(), Fail> {
    if req.widths.is_empty() || req.widths.len() > MAX_WIDTHS {
        return Err(internal(format!(
            "request asks for {} widths",
            req.widths.len()
        )));
    }
    for (i, w) in req.widths.iter().enumerate() {
        if *w == 0
            || *w > MAX_OUTPUT_WIDTH
            || req.widths.get(..i).is_some_and(|before| before.contains(w))
        {
            return Err(internal(format!(
                "request width {w} is out of range or repeated"
            )));
        }
    }
    if !(1..=100).contains(&req.jpeg_quality) {
        return Err(internal(format!(
            "request JPEG quality {} is out of range",
            req.jpeg_quality
        )));
    }
    Ok(())
}

fn read_input(path: &Path, max: u64) -> Result<Vec<u8>, Fail> {
    let file = File::open(path).map_err(|e| internal(format!("read input: {e}")))?;
    let len = file
        .metadata()
        .map_err(|e| internal(format!("read input: {e}")))?
        .len();
    if len > max {
        return Err((
            FailCode::TooLarge,
            format!("input of {len} bytes exceeds {max}"),
        ));
    }
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| internal(format!("read input: {e}")))?;
    if bytes.len() as u64 > max {
        return Err((FailCode::TooLarge, format!("input exceeds {max} bytes")));
    }
    Ok(bytes)
}

/// Decodes after checking the header: the pixel cap and the memory budget are enforced on the
/// dimensions the header declares, before the decoder allocates pixels (THREAT-MODEL T14).
/// Per pixel working memory of the decoders, measured on this machine and from their sources:
/// a progressive JPEG keeps 16 bit coefficients of each of its three components (6 bytes), a
/// baseline JPEG only rows (1 byte rounded up), WebP keeps an ARGB or YUV picture of its own
/// (4 bytes), PNG only rows (0).
fn decode(
    bytes: &[u8],
    format: ImageFormat,
    max_pixels: u64,
    budget: u64,
    widths: &[u32],
) -> Result<(DynamicImage, Orientation), Fail> {
    let input_len = bytes.len() as u64;
    match format {
        ImageFormat::Jpeg => {
            let mut decoder = JpegDecoder::new(Cursor::new(bytes)).map_err(decode_error)?;
            check_pixels(decoder.dimensions(), max_pixels)?;
            let overhead = if jpeg_is_progressive(bytes) { 6 } else { 1 };
            let orientation = check_memory(&mut decoder, input_len, overhead, budget, widths)?;
            // The JPEG decoder is lenient and fills missing data, so a file cut short is
            // recognised by its missing end of image marker.
            if !jpeg_is_complete(bytes) {
                return Err((
                    FailCode::Corrupt,
                    "JPEG ends before its end of image marker".to_string(),
                ));
            }
            Ok((finish(decoder, budget)?, orientation))
        }
        ImageFormat::Png => {
            // Only the chunks that make the picture reach the decoder, so no compressed ICC
            // profile or text chunk is ever inflated (ICC is dropped anyway).
            let essential = png_essential_chunks(bytes)?;
            let mut decoder =
                PngDecoder::with_limits(Cursor::new(essential.as_slice()), limits(budget))
                    .map_err(decode_error)?;
            check_pixels(decoder.dimensions(), max_pixels)?;
            let orientation = check_memory(&mut decoder, input_len, 0, budget, widths)?;
            Ok((finish(decoder, budget)?, orientation))
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(decode_error)?;
            check_pixels(decoder.dimensions(), max_pixels)?;
            if decoder.has_animation() {
                return Err((FailCode::UnsupportedFormat, "animated WebP".to_string()));
            }
            let orientation = check_memory(&mut decoder, input_len, 4, budget, widths)?;
            Ok((finish(decoder, budget)?, orientation))
        }
        other => Err((
            FailCode::UnsupportedFormat,
            format!("{other:?} is not JPEG, PNG or WebP"),
        )),
    }
}

fn limits(budget: u64) -> Limits {
    let mut limits = Limits::default();
    limits.max_alloc = Some(budget);
    limits
}

/// Refuses a picture whose `memory_estimate` passes the budget, with `too_many_pixels`, and
/// returns its Exif orientation (a malformed Exif block counts as none).
fn check_memory(
    decoder: &mut impl ImageDecoder,
    input_len: u64,
    overhead: u64,
    budget: u64,
    widths: &[u32],
) -> Result<Orientation, Fail> {
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let header = Header {
        input_len,
        dims: decoder.dimensions(),
        decoded_bytes: decoder.total_bytes(),
        channels: packed_channels(decoder.color_type()),
        overhead_per_pixel: overhead,
        orientation,
    };
    let need = memory_estimate(&header, widths);
    if need > budget {
        let (w, h) = header.dims;
        return Err((
            FailCode::TooManyPixels,
            format!(
                "decoding {w}x{h} needs about {} MiB, over the budget of {} MiB",
                need >> 20,
                budget >> 20
            ),
        ));
    }
    Ok(orientation)
}

/// Samples per pixel once packed: grey, with or without alpha, keeps one, colour three.
fn packed_channels(color: ColorType) -> u32 {
    if color.has_color() { 3 } else { 1 }
}

/// The PNG with only its signature and the chunks `IHDR`, `PLTE`, `tRNS`, `IDAT`, `eXIf` and
/// `IEND`, copied with their CRCs, so a bad CRC is still the decoder's to find. A chunk that runs
/// past the end, or a missing `IEND`, is `corrupt`. Never reads out of bounds.
pub(crate) fn png_essential_chunks(bytes: &[u8]) -> Result<Vec<u8>, Fail> {
    const KEEP: [&[u8; 4]; 6] = [b"IHDR", b"PLTE", b"tRNS", b"IDAT", b"eXIf", b"IEND"];
    let corrupt = |what: &str| (FailCode::Corrupt, format!("PNG {what}"));
    let signature = bytes
        .get(..8)
        .ok_or_else(|| corrupt("shorter than its signature"))?;
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(signature);
    let mut pos = 8usize;
    loop {
        let head = bytes
            .get(pos..pos + 8)
            .ok_or_else(|| corrupt("ends inside a chunk header"))?;
        let (len, kind) = head.split_at(4);
        let len: [u8; 4] = len.try_into().map_err(|_| corrupt("chunk length"))?;
        let len = usize::try_from(u32::from_be_bytes(len)).map_err(|_| corrupt("chunk length"))?;
        let end = pos
            .checked_add(12)
            .and_then(|e| e.checked_add(len))
            .ok_or_else(|| corrupt("chunk length"))?;
        let chunk = bytes
            .get(pos..end)
            .ok_or_else(|| corrupt("chunk runs past the end"))?;
        if KEEP.iter().any(|k| k.as_slice() == kind) {
            out.extend_from_slice(chunk);
        }
        if kind == b"IEND" {
            return Ok(out);
        }
        pos = end;
    }
}

/// True when the JPEG's frame header is progressive (`SOF2`), found by walking the marker
/// segments up to the first start of scan. Never reads out of bounds.
pub(crate) fn jpeg_is_progressive(bytes: &[u8]) -> bool {
    let mut pos = 2usize;
    while let (Some(&0xFF), Some(&marker)) = (bytes.get(pos), bytes.get(pos + 1)) {
        match marker {
            0xC2 | 0xC6 | 0xCA | 0xCE => return true,
            0xDA | 0xD9 => return false,
            0x01 | 0xD0..=0xD7 | 0xFF => pos += if marker == 0xFF { 1 } else { 2 },
            _ => {
                let (Some(&hi), Some(&lo)) = (bytes.get(pos + 2), bytes.get(pos + 3)) else {
                    return false;
                };
                pos += 2 + usize::from(u16::from_be_bytes([hi, lo]));
            }
        }
    }
    false
}

fn check_pixels((width, height): (u32, u32), max_pixels: u64) -> Result<(), Fail> {
    if width == 0 || height == 0 {
        return Err((
            FailCode::Corrupt,
            format!("header declares {width}x{height} pixels"),
        ));
    }
    if u64::from(width) * u64::from(height) > max_pixels {
        return Err((
            FailCode::TooManyPixels,
            format!("header declares {width}x{height} pixels, over {max_pixels}"),
        ));
    }
    Ok(())
}

/// Packs the decoded picture to 8 bit samples in place, at the front of its own buffer, so no
/// second full size buffer is ever made: grey, with or without alpha, becomes one byte per pixel
/// and colour three. JPEG has no alpha, so alpha is composited onto white. The writes never pass
/// the reads, since no pixel grows: a pixel's packed bytes end before the next pixel's samples
/// begin. Returns the samples per pixel kept. ICC profiles are not applied (the workspace has no
/// colour management crate for arbitrary profiles), so a wide gamut picture's colours shift
/// slightly in the renditions.
fn pack(image: &mut DynamicImage) -> Result<u32, Fail> {
    match image {
        DynamicImage::ImageLuma8(_) => {}
        DynamicImage::ImageRgb8(_) => return Ok(3),
        DynamicImage::ImageLumaA8(b) => pack_u8(b, 2, |&[l, a, ..]| [over_white(l, a, 255)]),
        DynamicImage::ImageRgba8(b) => pack_u8(b, 4, |&[r, g, bl, a]| {
            [r, g, bl].map(|c| over_white(c, a, 255))
        }),
        DynamicImage::ImageLuma16(b) => pack_u16(b, 1, |&[l, ..]| [to_8_bits(l)]),
        DynamicImage::ImageLumaA16(b) => pack_u16(b, 2, |&[l, a, ..]| [over_white(l, a, 65535)]),
        DynamicImage::ImageRgb16(b) => pack_u16(b, 3, |&[r, g, bl, _]| [r, g, bl].map(to_8_bits)),
        DynamicImage::ImageRgba16(b) => pack_u16(b, 4, |&[r, g, bl, a]| {
            [r, g, bl].map(|c| over_white(c, a, 65535))
        }),
        other => {
            return Err(internal(format!(
                "decoder returned {:?} samples",
                other.color()
            )));
        }
    }
    Ok(packed_channels(image.color()))
}

/// A 16 bit sample to 8 bits, rounded to nearest.
fn to_8_bits(v: u32) -> u8 {
    u8::try_from((v * 255 + 32767) / 65535).unwrap_or(u8::MAX)
}

/// A sample `c` of alpha `a`, both out of `max`, composited onto white and scaled to 8 bits.
fn over_white(c: u32, a: u32, max: u32) -> u8 {
    let blended = (c * a + max * (max - a)) / max;
    u8::try_from(blended * 255 / max).unwrap_or(u8::MAX)
}

/// Rewrites each pixel of `from` 8 bit samples as `N` bytes at the front of `buf`.
fn pack_u8<const N: usize>(buf: &mut [u8], from: usize, f: impl Fn(&[u32; 4]) -> [u8; N]) {
    let mut px = [0u32; 4];
    for i in 0..buf.len() / from {
        for (c, s) in px.iter_mut().take(from).enumerate() {
            *s = buf.get(i * from + c).map_or(0, |v| u32::from(*v));
        }
        for (c, v) in f(&px).into_iter().enumerate() {
            if let Some(slot) = buf.get_mut(i * N + c) {
                *slot = v;
            }
        }
    }
}

/// Rewrites each pixel of `from` 16 bit samples as `N` bytes at the front of `buf`, seen as native
/// endian bytes (the view `DynamicImage::as_bytes` gives): byte `k` is half `k % 2` of sample
/// `k / 2`.
fn pack_u16<const N: usize>(buf: &mut [u16], from: usize, f: impl Fn(&[u32; 4]) -> [u8; N]) {
    let mut px = [0u32; 4];
    for i in 0..buf.len() / from {
        for (c, s) in px.iter_mut().take(from).enumerate() {
            *s = buf.get(i * from + c).map_or(0, |v| u32::from(*v));
        }
        for (c, v) in f(&px).into_iter().enumerate() {
            let k = i * N + c;
            if let Some(slot) = buf.get_mut(k / 2) {
                let mut halves = slot.to_ne_bytes();
                if let Some(half) = halves.get_mut(k % 2) {
                    *half = v;
                }
                *slot = u16::from_ne_bytes(halves);
            }
        }
    }
}

/// Decodes the pixels with the budget as the library's allocation limit. The Exif orientation,
/// which `image` reads but does not apply, is applied to each rendition (`rendition`).
fn finish(mut decoder: impl ImageDecoder, budget: u64) -> Result<DynamicImage, Fail> {
    decoder.set_limits(limits(budget)).map_err(decode_error)?;
    DynamicImage::from_decoder(decoder).map_err(decode_error)
}

fn decode_error(e: ImageError) -> Fail {
    let code = match &e {
        ImageError::Limits(_) => FailCode::TooManyPixels,
        ImageError::Unsupported(_) => FailCode::UnsupportedFormat,
        ImageError::Decoding(_) | ImageError::IoError(_) => FailCode::Corrupt,
        ImageError::Parameter(_) | ImageError::Encoding(_) => FailCode::Internal,
    };
    (code, format!("decode: {e}"))
}

/// True when a JPEG reaches its end of image marker. Walks the marker segments by their lengths up
/// to each start of scan, then the entropy coded data, where a 0xFF byte is followed by 0x00
/// (stuffing) or a restart marker unless a real marker begins. Never reads out of bounds.
fn jpeg_is_complete(bytes: &[u8]) -> bool {
    let mut pos = 2usize;
    loop {
        if bytes.get(pos) != Some(&0xFF) {
            return false;
        }
        while bytes.get(pos) == Some(&0xFF) {
            pos += 1;
        }
        let Some(&marker) = bytes.get(pos) else {
            return false;
        };
        pos += 1;
        match marker {
            0xD9 => return true,
            0x01 | 0xD0..=0xD7 => continue,
            _ => {}
        }
        let (Some(&hi), Some(&lo)) = (bytes.get(pos), bytes.get(pos + 1)) else {
            return false;
        };
        let length = usize::from(u16::from_be_bytes([hi, lo]));
        if length < 2 {
            return false;
        }
        pos += length;
        if pos > bytes.len() {
            return false;
        }
        if marker == 0xDA {
            loop {
                let Some(offset) = bytes
                    .get(pos..)
                    .and_then(|rest| rest.iter().position(|b| *b == 0xFF))
                else {
                    return false;
                };
                pos += offset;
                match bytes.get(pos + 1) {
                    None => return false,
                    Some(0x00 | 0xD0..=0xD7) => pos += 2,
                    Some(_) => break,
                }
            }
        }
    }
}

/// `value * num / den`, rounded to nearest, at least 1. Callers pass `num <= den`.
fn scaled(value: u32, num: u32, den: u32) -> u32 {
    let den = u128::from(den.max(1));
    let n = (u128::from(value) * u128::from(num) * 2 + den) / (den * 2);
    u32::try_from(n).unwrap_or(u32::MAX).max(1)
}

/// A fresh baseline JPEG: the encoder writes only its own JFIF header, so no metadata of the
/// upload reaches an output.
fn write_jpeg(path: &Path, rgb: &[u8], w: u32, h: u32, quality: u8) -> Result<(), Fail> {
    let file = File::create(path).map_err(|e| internal(format!("create output: {e}")))?;
    let mut writer = BufWriter::new(file);
    JpegEncoder::new_with_quality(&mut writer, quality)
        .encode(rgb, w, h, ExtendedColorType::Rgb8)
        .map_err(|e| internal(format!("encode: {e}")))?;
    writer
        .flush()
        .map_err(|e| internal(format!("write output: {e}")))
}

/// A name that is exactly one plain path component: no separator, no drive or root, not `.` or
/// `..`, so `out_dir.join(name)` stays directly inside `out_dir`.
pub(crate) fn is_plain_file_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    !name.is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\\', ':', '\0'])
        && matches!(components.next(), Some(std::path::Component::Normal(c)) if c == name)
        && components.next().is_none()
}

/// The parent's checks on a reply (THREAT-MODEL T17, DESIGN 4.6): the dimensions are possible,
/// each output is the one requested, under a plain file name, a regular file with one name that
/// the server can write, of the size reported, and a JPEG of the dimensions reported. Every file
/// is opened through `sandbox::open_child_output_capped`, never by following a name the child
/// could have planted. Windows cannot count hard links from std without unsafe code, so there an
/// output hard linked to a file elsewhere is not detected; Windows is a development target only.
fn check_result(
    out_dir: &Path,
    widths: &[u32],
    max_pixels: u64,
    result: ImageResult,
) -> Result<ImageResult, Fail> {
    let refuse = |what: String| internal(format!("reply refused: {what}"));
    if result.width == 0
        || result.height == 0
        || u64::from(result.width) * u64::from(result.height) > max_pixels
    {
        return Err(refuse(format!(
            "source of {}x{} pixels",
            result.width, result.height
        )));
    }
    if result.thumbhash.is_empty() || result.thumbhash.len() > MAX_THUMBHASH_BYTES {
        return Err(refuse(format!(
            "thumbhash of {} bytes",
            result.thumbhash.len()
        )));
    }
    if result.outputs.len() != widths.len() {
        return Err(refuse(format!(
            "{} outputs for {} widths",
            result.outputs.len(),
            widths.len()
        )));
    }
    for (o, &requested) in result.outputs.iter().zip(widths) {
        if !is_plain_file_name(&o.file) {
            return Err(refuse(format!("{:?} is not a plain file name", o.file)));
        }
        if o.name != format!("img_{requested}") || o.file != format!("img_{requested}.jpg") {
            return Err(refuse(format!("unrequested output {:?}", o.name)));
        }
        if o.width != requested.min(result.width) || o.height == 0 || o.height > result.height {
            return Err(refuse(format!(
                "{} has dimensions {}x{}",
                o.name, o.width, o.height
            )));
        }
        let (file, len) =
            sandbox::open_child_output_capped(out_dir, Path::new(&o.file), IMAGE_FILE_BYTES)
                .map_err(|e| refuse(format!("{}: {e}", o.file)))?;
        if len != o.byte_size {
            return Err(refuse(format!(
                "{} has size {len} for {} reported",
                o.file, o.byte_size
            )));
        }
        let dims =
            image::ImageReader::with_format(std::io::BufReader::new(file), ImageFormat::Jpeg)
                .into_dimensions()
                .map_err(|e| refuse(format!("{}: {e}", o.file)))?;
        if dims != (o.width, o.height) {
            return Err(refuse(format!(
                "{} is {}x{}, reported {}x{}",
                o.file, dims.0, dims.1, o.width, o.height
            )));
        }
    }
    Ok(result)
}

/// Reads a whole file of a child written tree through `sandbox::open_child_output_capped`,
/// bounded. A file that is not there keeps its `NotFound`, so a caller can tell a missing output.
pub(crate) fn read_child_file(
    root: &Path,
    relative: &str,
    max_bytes: u64,
) -> std::io::Result<Vec<u8>> {
    let (file, len) = sandbox::open_child_output_capped(root, Path::new(relative), max_bytes)?;
    let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(std::io::Error::other(format!(
            "grew past {max_bytes} bytes"
        )));
    }
    Ok(bytes)
}

/// Runs blocking file work on the blocking pool, bounded by the job's deadline.
pub(crate) async fn blocking<T: Send + 'static>(
    deadline: tokio::time::Instant,
    work: impl FnOnce() -> Result<T, Fail> + Send + 'static,
) -> Result<T, Fail> {
    match tokio::time::timeout_at(deadline, tokio::task::spawn_blocking(work)).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => Err(internal(format!("blocking task: {e}"))),
        Err(_) => Err((
            FailCode::Timeout,
            "the deadline passed while reading the outputs".to_string(),
        )),
    }
}

/// Counts what is in a child's output folder, failing closed: every entry by its path with
/// `symlink_metadata` (so a file still being written is seen at its current size, and a link is
/// never followed); a link, junction or reparse point, a subfolder not named in `dirs`, or one
/// below the top level is an error, and so is any error reading the folder (a subfolder the child
/// made unreadable). While the child runs (`running`), an entry listed a moment ago that is no
/// longer there (the child renamed or removed it), or that is denied as a file pending deletion
/// is on Windows (`look_again`), is skipped, not counted; after it has exited,
/// nothing moves and every error stands. Stops past `max_files` entries, which also bounds the
/// scan's own cost.
pub(crate) fn scan_output(
    dir: &Path,
    max_files: u64,
    dirs: &[&str],
    running: bool,
) -> std::io::Result<(u64, u64)> {
    let refuse = |what: String| std::io::Error::new(std::io::ErrorKind::InvalidData, what);
    let moved = |e: &std::io::Error| running && e.kind() == std::io::ErrorKind::NotFound;
    let (mut files, mut bytes) = (0u64, 0u64);
    let mut pending = vec![(dir.to_path_buf(), 0u8)];
    while let Some((next, depth)) = pending.pop() {
        let listing = match std::fs::read_dir(&next) {
            Ok(listing) => listing,
            Err(e) if depth > 0 && moved(&e) => continue,
            Err(e) => return Err(e),
        };
        for entry in listing {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(e) if moved(&e) => continue,
                Err(e) => return Err(e),
            };
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if moved(&e) => continue,
                Err(e) if running && e.kind() == std::io::ErrorKind::PermissionDenied => {
                    match look_again(e, &next, &path)? {
                        Some(meta) => meta,
                        None => continue,
                    }
                }
                Err(e) => return Err(e),
            };
            files += 1;
            if files > max_files {
                return Ok((files, bytes));
            }
            if meta.file_type().is_symlink() || sandbox::is_reparse_point(&meta) {
                return Err(refuse(format!("{} is a link", path.display())));
            }
            if meta.file_type().is_dir() {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                if depth > 0 || !dirs.contains(&name) {
                    return Err(refuse(format!("unexpected folder {}", path.display())));
                }
                pending.push((path, depth + 1));
            } else {
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    Ok((files, bytes))
}

/// A second look at an entry whose metadata call was denied, the way Windows denies a file whose
/// deletion is pending. The entry may be there again, under the same name: its metadata is
/// returned and it is counted. Gone or still denied while its folder `parent` stays listable is
/// None, skipped. A folder the scan itself cannot list stays the first error, `denied`.
fn look_again(
    denied: std::io::Error,
    parent: &Path,
    path: &Path,
) -> std::io::Result<Option<std::fs::Metadata>> {
    use std::io::ErrorKind::{NotFound, PermissionDenied};
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e)
            if matches!(e.kind(), NotFound | PermissionDenied)
                && std::fs::read_dir(parent).is_ok() =>
        {
            Ok(None)
        }
        Err(_) => Err(denied),
    }
}

/// The failure of an output folder over its quota, or None: `too_large`, permanent, only when the
/// entries or bytes really pass the quota; `internal`, retried, when the folder cannot be counted
/// (a link, an unexpected folder, a read error), so a scan that fails never passes and never fails
/// a job for good.
async fn over_quota(dir: &Path, quota: Quota, running: bool) -> Option<Fail> {
    let owned = dir.to_path_buf();
    let scanned = tokio::task::spawn_blocking(move || {
        scan_output(&owned, quota.max_files, quota.dirs, running)
    })
    .await;
    match scanned {
        Ok(Ok((files, bytes))) if files <= quota.max_files && bytes <= quota.max_bytes => None,
        Ok(Ok((files, bytes))) => Some((
            FailCode::TooLarge,
            format!(
                "output quota: {files} entries and {bytes} bytes, over {} and {}",
                quota.max_files, quota.max_bytes
            ),
        )),
        Ok(Err(e)) => Some(internal(format!(
            "output quota: the folder cannot be counted: {e}"
        ))),
        Err(e) => Some(internal(format!("output quota: the scan failed: {e}"))),
    }
}

pub(crate) struct ChildOutput {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

enum PipeFail {
    Overflow,
    Io(std::io::Error),
}

/// Runs a prepared command to its end with bounded memory: writes `stdin`, keeps at most
/// `max_stdout` bytes of stdout (more is `overflow`, and the child is killed), keeps the head of
/// stderr and drains the rest, and kills the child at `timeout` of wall time (`timeout`).
pub(crate) async fn run_child(
    mut cmd: tokio::process::Command,
    stdin: &[u8],
    timeout: Duration,
    max_stdout: usize,
    overflow: FailCode,
    quota: Option<(PathBuf, Quota)>,
) -> Result<ChildOutput, Fail> {
    cmd.stdin(if stdin.is_empty() {
        Stdio::null()
    } else {
        Stdio::piped()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| internal(format!("spawn: {e}")))?;
    let deadline = tokio::time::Instant::now() + timeout;
    let input = child.stdin.take();
    let out = child.stdout.take();
    let err = child.stderr.take();
    let pipes = async {
        tokio::try_join!(
            write_input(input, stdin),
            read_capped(out, max_stdout),
            read_head(err, STDERR_CAPTURE_BYTES)
        )
    };
    let watch = async {
        match &quota {
            Some((dir, q)) => loop {
                tokio::time::sleep(QUOTA_POLL).await;
                if let Some(fail) = over_quota(dir, *q, true).await {
                    return fail;
                }
            },
            None => std::future::pending().await,
        }
    };
    let raced = async {
        tokio::select! {
            pipes = pipes => Ok(pipes),
            fail = watch => Err(fail),
        }
    };
    let (_, stdout, stderr) = match tokio::time::timeout_at(deadline, raced).await {
        Ok(Err(fail)) => {
            kill(&mut child).await;
            return Err(fail);
        }
        Ok(Ok(Ok(pipes))) => pipes,
        Ok(Ok(Err(PipeFail::Overflow))) => {
            kill(&mut child).await;
            return Err((overflow, format!("child output exceeds {max_stdout} bytes")));
        }
        Ok(Ok(Err(PipeFail::Io(e)))) => {
            kill(&mut child).await;
            return Err(internal(format!("child pipe: {e}")));
        }
        Err(_) => {
            kill(&mut child).await;
            return Err((
                FailCode::Timeout,
                format!("no exit within {} s", timeout.as_secs()),
            ));
        }
    };
    let status = match tokio::time::timeout_at(deadline, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => return Err(internal(format!("wait: {e}"))),
        Err(_) => {
            kill(&mut child).await;
            return Err((
                FailCode::Timeout,
                format!("no exit within {} s", timeout.as_secs()),
            ));
        }
    };
    if let Some((dir, q)) = &quota
        && let Some(fail) = over_quota(dir, *q, false).await
    {
        return Err(fail);
    }
    Ok(ChildOutput {
        status,
        stdout,
        stderr,
    })
}

/// A child that ended without a usable reply: killed by a signal (a resource limit, on unix) is
/// `killed`, anything else is `internal`, with the head of its stderr.
pub(crate) fn no_reply(what: &str, output: &ChildOutput) -> Fail {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = output.status.signal() {
            return (
                FailCode::Killed,
                format!("{what} killed by signal {signal}"),
            );
        }
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    internal(bounded(format!(
        "{what} exited with {} and no reply: {}",
        output.status,
        stderr.trim()
    )))
}

async fn kill(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// Writes the request and closes stdin. A child that exits without reading is not an error here:
/// its reply, or the lack of one, says what happened.
async fn write_input(
    input: Option<tokio::process::ChildStdin>,
    bytes: &[u8],
) -> Result<(), PipeFail> {
    if let Some(mut input) = input {
        let _ = input.write_all(bytes).await;
        let _ = input.shutdown().await;
    }
    Ok(())
}

async fn read_capped(
    pipe: Option<impl AsyncRead + Unpin>,
    max: usize,
) -> Result<Vec<u8>, PipeFail> {
    let mut bytes = Vec::new();
    if let Some(pipe) = pipe {
        pipe.take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(PipeFail::Io)?;
    }
    if bytes.len() > max {
        return Err(PipeFail::Overflow);
    }
    Ok(bytes)
}

async fn read_head(pipe: Option<impl AsyncRead + Unpin>, keep: usize) -> Result<Vec<u8>, PipeFail> {
    let mut head = Vec::new();
    let Some(mut pipe) = pipe else {
        return Ok(head);
    };
    let mut chunk = [0u8; 8192];
    loop {
        let n = pipe.read(&mut chunk).await.map_err(PipeFail::Io)?;
        if n == 0 {
            return Ok(head);
        }
        let room = keep.saturating_sub(head.len()).min(n);
        head.extend_from_slice(chunk.get(..room).unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn cfg() -> sn_core::MediaConfig {
        sn_core::MediaConfig {
            video_enabled: true,
            ffmpeg: PathBuf::from("ffmpeg"),
            ffprobe: PathBuf::from("ffprobe"),
            max_image_bytes: 31_457_280,
            max_video_bytes: 536_870_912,
            max_attachment_bytes: 104_857_600,
            max_archive_bytes: 1_073_741_824,
            max_video_duration_ms: 60_000,
            max_image_pixels: 50_000_000,
            image_widths: vec![1080, 640, 320],
            jpeg_quality: 82,
            image_workers: 4,
            video_workers: 2,
            worker_memory_limit_bytes: 536_870_912,
            worker_cpu_seconds: 20,
            av1_enabled: false,
            quota_daily_bytes: 0,
            quota_total_bytes: 0,
            max_open_media_per_user: 10,
            max_open_uploads_per_user: 20,
            upload_idle_timeout_ms: 30_000,
            upload_idle_expiry_minutes: 60,
            max_running_media_jobs_per_user: 2,
            allow_weak_sandbox: false,
            min_free_disk_percent: 5,
        }
    }

    #[test]
    fn image_spec_limits() {
        let req = ImageRequest {
            input: PathBuf::from("/srv/work/9/in/input"),
            out_dir: PathBuf::from("/srv/work/9/out"),
            max_pixels: 50_000_000,
            max_input_bytes: 1,
            widths: vec![1080],
            jpeg_quality: 82,
            max_memory_bytes: 512 << 20,
        };
        let spec = image_spec(&cfg(), &req, Path::new("/usr/bin/snd")).unwrap();
        assert_eq!(spec.read_dirs, vec![PathBuf::from("/srv/work/9/in")]);
        assert_eq!(spec.write_dir, PathBuf::from("/srv/work/9/out"));
        assert_eq!(spec.exec, PathBuf::from("/usr/bin/snd"));
        assert_eq!(
            (
                spec.memory_bytes,
                spec.cpu_seconds,
                spec.file_bytes,
                spec.open_files,
                spec.no_new_processes
            ),
            (512 << 20, 35, 64 << 20, 32, true)
        );
        assert!(
            spec.cpu_seconds > IMAGE_WALL_TIMEOUT.as_secs(),
            "a spin ends as timeout, not killed"
        );
        assert_eq!(IMAGE_WALL_TIMEOUT, Duration::from_secs(30));
    }

    #[test]
    fn deterministic_codes() {
        use FailCode::*;
        for c in [
            UnsupportedFormat,
            BadContainer,
            TooManyPixels,
            TooLarge,
            Corrupt,
            TooLong,
            NotVertical,
            NoVideoStream,
        ] {
            assert!(c.is_deterministic(), "{c:?}");
        }
        for c in [Timeout, Killed, Internal] {
            assert!(!c.is_deterministic(), "{c:?}");
        }
    }

    #[test]
    fn plain_file_names() {
        for good in ["img_1080.jpg", "a", "seg_00001.m4s", "..a", "a..b"] {
            assert!(is_plain_file_name(good), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "a/b",
            "a\\b",
            "/etc/passwd",
            "C:\\x",
            "C:x",
            "x\0",
            "./a",
            "a/",
        ] {
            assert!(!is_plain_file_name(bad), "{bad:?}");
        }
        assert!(!is_plain_file_name(&"a".repeat(256)));
    }

    #[test]
    fn scaled_rounds_to_nearest() {
        assert_eq!(scaled(800, 640, 1200), 427);
        assert_eq!(scaled(800, 320, 1200), 213);
        assert_eq!(scaled(1, 1, 10_000), 1);
        assert_eq!(scaled(u32::MAX, u32::MAX, u32::MAX), u32::MAX);
    }

    #[test]
    fn complete_and_cut_jpegs() {
        let minimal = [
            0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x02, 0x12, 0xFF, 0x00, 0xFF, 0xD0, 0x34, 0xFF, 0xD9,
        ];
        assert!(jpeg_is_complete(&minimal));
        for cut in 0..minimal.len() - 1 {
            assert!(!jpeg_is_complete(&minimal[..cut]), "cut at {cut}");
        }
        // An end of image marker inside an application segment does not count.
        let hidden = [
            0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x04, 0xFF, 0xD9, 0xFF, 0xDA, 0x00, 0x02, 0x12,
        ];
        assert!(!jpeg_is_complete(&hidden));
    }

    proptest! {
        #[test]
        fn jpeg_walk_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = jpeg_is_complete(&bytes);
        }

        /// Whatever a reply names, a name the parent accepts joins to a path directly inside `out`.
        #[test]
        fn accepted_names_never_escape(name in "\\PC{0,12}") {
            let out = Path::new("out");
            if is_plain_file_name(&name) {
                let joined = out.join(&name);
                prop_assert_eq!(joined.parent(), Some(out));
                prop_assert_eq!(joined.components().count(), 2);
            }
        }

        #[test]
        fn accepted_names_from_separators_never_escape(parts in proptest::collection::vec(prop_oneof![Just(".."), Just("."), Just("/"), Just("\\"), Just("a"), Just(":"), Just("C:")], 0..6)) {
            let name = parts.concat();
            if is_plain_file_name(&name) {
                let joined = Path::new("out").join(&name);
                prop_assert_eq!(joined.parent(), Some(Path::new("out")));
            }
        }
    }

    #[test]
    fn job_paths_table() {
        let root = if cfg!(windows) {
            "C:\\srv\\work\\9"
        } else {
            "/srv/work/9"
        };
        let p = |rest: &str| PathBuf::from(format!("{root}{}{rest}", std::path::MAIN_SEPARATOR));
        assert!(check_job_paths(&p("in/input"), &p("out")).is_ok());
        let other = if cfg!(windows) {
            PathBuf::from("C:\\srv\\work\\8\\out")
        } else {
            PathBuf::from("/srv/work/8/out")
        };
        let cases: Vec<(PathBuf, PathBuf, &str)> = vec![
            (p("in/input"), other, "another job"),
            (p("in/input"), p("out/../../escape"), "dot dot"),
            (PathBuf::from("in/input"), PathBuf::from("out"), "relative"),
            (p("input"), p("out"), "not in in"),
            (p("in/input"), p("output"), "not out"),
            (p("in/input"), p("out/deeper"), "below out"),
        ];
        for (input, out, why) in cases {
            assert!(
                check_job_paths(&input, &out).is_err(),
                "{why}: {} {}",
                input.display(),
                out.display()
            );
        }
        if cfg!(windows) {
            for (input, out) in [
                (
                    "\\\\server\\share\\work\\9\\in\\input",
                    "\\\\server\\share\\work\\9\\out",
                ),
                ("\\\\?\\C:\\work\\9\\in\\input", "\\\\?\\C:\\work\\9\\out"),
                ("\\\\.\\C:\\work\\9\\in\\input", "\\\\.\\C:\\work\\9\\out"),
            ] {
                assert!(
                    check_job_paths(Path::new(input), Path::new(out)).is_err(),
                    "{input}"
                );
            }
        }
    }

    fn header(dims: (u32, u32), bytes_per_pixel: u64, channels: u32, input_len: u64) -> Header {
        Header {
            input_len,
            dims,
            decoded_bytes: area(dims, bytes_per_pixel),
            channels,
            overhead_per_pixel: 0,
            orientation: Orientation::NoTransforms,
        }
    }

    /// The memory estimate of DESIGN 4.9.3 against the worker's 512 MiB limit (a 409 MiB budget),
    /// each case spelled out buffer by buffer.
    /// A call refused by the filter, reported after 4 KiB of other errors, still
    /// makes the failure `internal`, though a decode error comes first.
    #[test]
    fn stderr_classified_past_its_first_4_kib() {
        let mut stderr = b"Invalid data found when processing input\n".to_vec();
        stderr.extend(std::iter::repeat_n(b'x', 8000));
        stderr.extend_from_slice(b"\npthread_create: Operation not permitted\n");
        let captured = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(read_head(Some(stderr.as_slice()), STDERR_CAPTURE_BYTES))
            .unwrap_or_default();
        assert_eq!(captured.len(), stderr.len());
        assert_eq!(
            crate::video::classify_stderr(&String::from_utf8_lossy(&captured)),
            FailCode::Internal
        );
    }

    #[test]
    fn memory_estimate_table() {
        let budget = memory_budget(512 << 20);
        assert_eq!(budget, 429_496_720);
        let widths = [1080, 640, 320];
        let base = MEMORY_BASE_BYTES;
        // The case: 6618 x 6618 RGB at 16 bits. Decode: the input twice and the decoded
        // buffer. Renditions: the decoded buffer, then for 1080 x 1080 the target and the
        // scratch image (6618 wide, 1080 high, plus one pixel); the larger phase wins.
        let rgb16 = header((6618, 6618), 6, 3, 7_000_000);
        let decoded = 6618 * 6618 * 6;
        let renditions = decoded + 1080 * 1080 * 3 + (6618 * 1080 * 3 + 3);
        assert_eq!(
            memory_estimate(&rgb16, &widths),
            (2 * 7_000_000 + decoded).max(renditions) + base
        );
        assert!(memory_estimate(&rgb16, &widths) < budget);
        // 7071 x 7071 RGBA at 16 bits is refused.
        assert!(memory_estimate(&header((7071, 7071), 8, 3, 594_000), &widths) > budget);
        // Grey keeps one byte per pixel: target and scratch at 1 byte, plus the RGB output.
        let grey = header((4000, 3000), 1, 1, 0);
        let decoded = 4000 * 3000;
        // The scratch image (4000 x 810 + 1) outweighs the RGB output (1080 x 810 x 3).
        let r1080 = 1080 * 810 + (4000 * 810 + 1);
        assert_eq!(memory_estimate(&grey, &widths), decoded + r1080 + base);
        // A quarter turn: the 1080 wide rendition of a 3000 x 4000 stored picture shown 4000 x 3000
        // is resized to 810 x 1080 stored, then turned into a 1080 x 810 RGB output.
        let turned = Header {
            orientation: Orientation::Rotate90,
            ..header((3000, 4000), 3, 3, 0)
        };
        let decoded = 3000 * 4000 * 3;
        // The scratch image (3000 x 1080 x 3 + 3) outweighs the RGB output (1080 x 810 x 3).
        let r1080 = 810 * 1080 * 3 + (3000 * 1080 * 3 + 3);
        assert_eq!(memory_estimate(&turned, &widths), decoded + r1080 + base);
        // A picture narrower than every width is its own rendition: nothing more than the
        // thumbnail (100 x 50 target, scratch 200 x 50, and its RGBA copy).
        let small = header((200, 100), 3, 3, 0);
        let thumb = 100 * 50 * 3 + (200 * 50 * 3 + 3) + 100 * 50 * 4;
        assert_eq!(
            memory_estimate(&small, &widths),
            200 * 100 * 3 + thumb + base
        );
        // 50 megapixels at the cap: a baseline RGB JPEG fits, a progressive one does not.
        let jpeg = |overhead| Header {
            overhead_per_pixel: overhead,
            ..header((8660, 5773), 3, 3, 30_000_000)
        };
        assert!(memory_estimate(&jpeg(1), &widths) <= budget);
        assert!(memory_estimate(&jpeg(6), &widths) > budget);
        // Saturates instead of overflowing.
        let huge = Header {
            input_len: u64::MAX,
            dims: (u32::MAX, u32::MAX),
            decoded_bytes: u64::MAX,
            channels: 3,
            overhead_per_pixel: u64::MAX,
            orientation: Orientation::Rotate90,
        };
        assert_eq!(memory_estimate(&huge, &[8192]), u64::MAX);
    }

    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut c = (data.len() as u32).to_be_bytes().to_vec();
        c.extend_from_slice(kind);
        c.extend_from_slice(data);
        c.extend_from_slice(&[0, 0, 0, 0]);
        c
    }

    #[test]
    fn png_chunks_filtered() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [
            (b"IHDR", &b"0123456789abc"[..]),
            (b"iCCP", b"bomb"),
            (b"tEXt", b"text"),
            (b"PLTE", b"rgb"),
            (b"tRNS", b"a"),
            (b"IDAT", b"pixels"),
            (b"zTXt", b"z"),
            (b"IEND", b""),
        ] {
            png.extend(png_chunk(kind, data));
        }
        let kept = png_essential_chunks(&png).unwrap();
        for kind in [&b"IHDR"[..], b"PLTE", b"tRNS", b"IDAT", b"IEND"] {
            assert!(
                kept.windows(4).any(|w| w == kind),
                "{:?}",
                String::from_utf8_lossy(kind)
            );
        }
        for kind in [&b"iCCP"[..], b"tEXt", b"zTXt"] {
            assert!(
                !kept.windows(4).any(|w| w == kind),
                "{:?}",
                String::from_utf8_lossy(kind)
            );
        }
        assert_eq!(
            png_essential_chunks(&png[..png.len() - 3]).unwrap_err().0,
            FailCode::Corrupt
        );
        assert_eq!(
            png_essential_chunks(b"\x89PNG").unwrap_err().0,
            FailCode::Corrupt
        );
    }

    #[test]
    fn progressive_jpegs_recognised() {
        let baseline = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0, 0, 0xFF, 0xC0, 0x00, 0x03, 0, 0xFF, 0xDA,
        ];
        let progressive = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0, 0, 0xFF, 0xC2, 0x00, 0x03, 0,
        ];
        assert!(!jpeg_is_progressive(&baseline));
        assert!(jpeg_is_progressive(&progressive));
        assert!(!jpeg_is_progressive(&progressive[..8]));
    }

    /// Samples 0, 1, 2, ... wrapping, so neighbouring pixels differ.
    fn ramp<T: TryFrom<usize> + Default>(len: usize, step: usize) -> Vec<T> {
        (0..len)
            .map(|i| T::try_from(i * step % 65_536).unwrap_or_default())
            .collect()
    }

    /// Every decoded colour type is packed to 8 bits in its own buffer (the
    /// byte view's address is unchanged), with the values of `to_8_bits` and `over_white`.
    #[test]
    fn packed_in_place_per_colour_type() {
        let (w, h) = (5u32, 3u32);
        let n = (w * h) as usize;
        let cases: Vec<(DynamicImage, Vec<u8>)> = {
            let l8: Vec<u8> = ramp(n, 37);
            let la8: Vec<u8> = ramp(n * 2, 37);
            let rgba8: Vec<u8> = ramp(n * 4, 29);
            let rgb8: Vec<u8> = ramp(n * 3, 31);
            let l16: Vec<u16> = ramp(n, 4099);
            let la16: Vec<u16> = ramp(n * 2, 4099);
            let rgb16: Vec<u16> = ramp(n * 3, 3001);
            let rgba16: Vec<u16> = ramp(n * 4, 2503);
            let wide = |v: &[u16]| v.iter().map(|&x| u32::from(x)).collect::<Vec<_>>();
            let narrow = |v: &[u8]| v.iter().map(|&x| u32::from(x)).collect::<Vec<_>>();
            vec![
                (
                    DynamicImage::ImageLuma8(
                        image::ImageBuffer::from_raw(w, h, l8.clone()).unwrap(),
                    ),
                    l8.clone(),
                ),
                (
                    DynamicImage::ImageRgb8(
                        image::ImageBuffer::from_raw(w, h, rgb8.clone()).unwrap(),
                    ),
                    rgb8.clone(),
                ),
                (
                    DynamicImage::ImageLumaA8(
                        image::ImageBuffer::from_raw(w, h, la8.clone()).unwrap(),
                    ),
                    narrow(&la8)
                        .chunks(2)
                        .map(|p| over_white(p[0], p[1], 255))
                        .collect(),
                ),
                (
                    DynamicImage::ImageRgba8(
                        image::ImageBuffer::from_raw(w, h, rgba8.clone()).unwrap(),
                    ),
                    narrow(&rgba8)
                        .chunks(4)
                        .flat_map(|p| [0, 1, 2].map(|c| over_white(p[c], p[3], 255)))
                        .collect(),
                ),
                (
                    DynamicImage::ImageLuma16(
                        image::ImageBuffer::from_raw(w, h, l16.clone()).unwrap(),
                    ),
                    wide(&l16).into_iter().map(to_8_bits).collect(),
                ),
                (
                    DynamicImage::ImageLumaA16(
                        image::ImageBuffer::from_raw(w, h, la16.clone()).unwrap(),
                    ),
                    wide(&la16)
                        .chunks(2)
                        .map(|p| over_white(p[0], p[1], 65535))
                        .collect(),
                ),
                (
                    DynamicImage::ImageRgb16(
                        image::ImageBuffer::from_raw(w, h, rgb16.clone()).unwrap(),
                    ),
                    wide(&rgb16).into_iter().map(to_8_bits).collect(),
                ),
                (
                    DynamicImage::ImageRgba16(
                        image::ImageBuffer::from_raw(w, h, rgba16.clone()).unwrap(),
                    ),
                    wide(&rgba16)
                        .chunks(4)
                        .flat_map(|p| [0, 1, 2].map(|c| over_white(p[c], p[3], 65535)))
                        .collect(),
                ),
            ]
        };
        for (mut image, expected) in cases {
            let color = image.color();
            let before = image.as_bytes().as_ptr();
            let channels = pack(&mut image).unwrap();
            assert_eq!(image.as_bytes().as_ptr(), before, "{color:?} moved");
            assert_eq!(channels as usize * n, expected.len(), "{color:?}");
            assert_eq!(
                &image.as_bytes()[..expected.len()],
                expected.as_slice(),
                "{color:?}"
            );
        }
        // The formulas: white where transparent, the colour where opaque, nearest for 16 bits.
        assert_eq!(over_white(0, 0, 65535), 255);
        assert_eq!(over_white(65535, 65535, 65535), 255);
        assert_eq!(over_white(0, 65535, 65535), 0);
        assert_eq!(over_white(0, 128, 255), 127);
        assert_eq!(
            (
                to_8_bits(0),
                to_8_bits(128),
                to_8_bits(129),
                to_8_bits(65535)
            ),
            (0, 0, 1, 255)
        );
        let mut f32_image = DynamicImage::ImageRgb32F(image::ImageBuffer::new(1, 1));
        assert_eq!(pack(&mut f32_image).unwrap_err().0, FailCode::Internal);
    }

    /// Turning a rendition maps pixels as `image`'s `apply_orientation` does,
    /// for all eight orientations, and grey is expanded to RGB on the way.
    #[test]
    fn rendition_orientation_matches_image() {
        let (w, h) = (5u32, 3u32);
        let rgb: Vec<u8> = ramp((w * h * 3) as usize, 7);
        let grey: Vec<u8> = ramp((w * h) as usize, 11);
        for orientation in [
            Orientation::NoTransforms,
            Orientation::Rotate90,
            Orientation::Rotate180,
            Orientation::Rotate270,
            Orientation::FlipHorizontal,
            Orientation::FlipVertical,
            Orientation::Rotate90FlipH,
            Orientation::Rotate270FlipH,
        ] {
            let mut expected =
                DynamicImage::ImageRgb8(image::ImageBuffer::from_raw(w, h, rgb.clone()).unwrap());
            expected.apply_orientation(orientation);
            assert_eq!(
                display_dims((w, h), orientation),
                (expected.width(), expected.height())
            );
            assert_eq!(
                orient_rgb(&rgb, 3, (w, h), orientation),
                expected.to_rgb8().into_raw(),
                "{orientation:?}"
            );
            let mut expected =
                DynamicImage::ImageLuma8(image::ImageBuffer::from_raw(w, h, grey.clone()).unwrap());
            expected.apply_orientation(orientation);
            assert_eq!(
                orient_rgb(&grey, 1, (w, h), orientation),
                expected.to_rgb8().into_raw(),
                "grey {orientation:?}"
            );
        }
    }

    fn scratch_dir(label: &str) -> crate::scratch::TempDir {
        crate::scratch::TempDir::new(&format!("worker-{label}"))
    }

    /// A folder the scan cannot list is an error even while the child runs; only an
    /// entry denied like a file pending deletion is skipped.
    #[test]
    fn denied_folder_stays_an_error_while_running() {
        let dir = scratch_dir("denied");
        let closed = dir.join("sub");
        std::fs::create_dir(&closed).unwrap();
        std::fs::write(closed.join("f"), b"x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o0)).unwrap();
        }
        #[cfg(windows)]
        let denied = std::process::Command::new("icacls")
            .arg(&closed)
            .args(["/deny", "*S-1-1-0:(RD)"])
            .output()
            .unwrap()
            .status
            .success();
        #[cfg(windows)]
        assert!(denied, "icacls /deny failed");
        // An elevated Windows user or root reads the folder whatever its ACL or mode says, so
        // there is nothing denied to scan: the check below needs a folder the caller cannot list.
        let enforced = std::fs::read_dir(&closed).is_err();
        let scanned = scan_output(&dir, 100, &["sub"], true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        let _ = std::process::Command::new("icacls")
            .arg(&closed)
            .args(["/remove:d", "*S-1-1-0"])
            .output();
        if enforced {
            let e = scanned.unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}");
        } else {
            eprintln!(
                "SKIPPED the denied folder check of the output scan: the caller bypasses permissions"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An entry denied a moment ago and there again under the same name is counted, a gone one is
    /// skipped, and one whose folder cannot be listed keeps the first error.
    #[test]
    fn a_denied_entry_is_looked_at_again() {
        let denied = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let dir = scratch_dir("again");
        std::fs::write(dir.join("back"), b"12345").unwrap();
        let back = look_again(denied(), &dir, &dir.join("back")).unwrap();
        assert_eq!(back.map(|meta| meta.len()), Some(5));
        let gone = look_again(denied(), &dir, &dir.join("gone")).unwrap();
        assert!(gone.is_none());
        let lost = dir.join("lost");
        let e = look_again(denied(), &lost, &lost.join("f")).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn output_scan_counts_without_following() {
        let dir = scratch_dir("scan");
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a"), b"12345").unwrap();
        std::fs::write(dir.join("sub").join("b"), b"123").unwrap();
        assert_eq!(scan_output(&dir, 100, &["sub"], false).unwrap(), (3, 8));
        assert_eq!(
            scan_output(&dir, 1, &["sub"], false).unwrap().0,
            2,
            "stops past the cap"
        );
        assert!(
            scan_output(&dir, 100, &[], false).is_err(),
            "an unexpected folder"
        );
        std::fs::create_dir(dir.join("sub").join("deeper")).unwrap();
        assert!(
            scan_output(&dir, 100, &["sub", "deeper"], false).is_err(),
            "a folder below the top"
        );
        std::fs::remove_dir(dir.join("sub").join("deeper")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o0)
                .create(dir.join("closed"))
                .unwrap();
            assert!(
                scan_output(&dir, 100, &["sub", "closed"], false).is_err(),
                "an unreadable folder"
            );
            std::fs::remove_dir(dir.join("closed")).unwrap();
            std::os::unix::fs::symlink("/etc", dir.join("link")).unwrap();
            assert!(
                scan_output(&dir, 100, &["sub", "link"], false).is_err(),
                "a link"
            );
            std::fs::remove_file(dir.join("link")).unwrap();
        }
        // A file still open for writing is counted at its current size, by its path.
        let mut open = std::fs::File::create(dir.join("open")).unwrap();
        open.write_all(&[7u8; 4096]).unwrap();
        open.flush().unwrap();
        assert_eq!(
            scan_output(&dir, 100, &["sub"], false).unwrap(),
            (4, 8 + 4096)
        );
        drop(open);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn child_files_read_safely() {
        let dir = scratch_dir("files");
        std::fs::write(dir.join("f"), b"hello").unwrap();
        assert_eq!(read_child_file(&dir, "f", 10).unwrap(), b"hello");
        assert!(
            read_child_file(&dir, "f", 4)
                .unwrap_err()
                .to_string()
                .contains("over")
        );
        assert_eq!(
            read_child_file(&dir, "missing", 4).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    proptest! {
        #[test]
        fn png_chunk_walk_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = png_essential_chunks(&bytes);
            let mut signed = b"\x89PNG\r\n\x1a\n".to_vec();
            signed.extend(&bytes);
            let _ = png_essential_chunks(&signed);
            let _ = jpeg_is_progressive(&bytes);
        }

        #[test]
        fn job_paths_never_panic(a in "\\PC{0,24}", b in "\\PC{0,24}") {
            let _ = check_job_paths(Path::new(&a), Path::new(&b));
        }
    }
}
