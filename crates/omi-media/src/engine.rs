use std::fs;
use std::future::Future;
use std::io::{ErrorKind, Read};
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use serde_json::{Map, Value};
use tokio::sync::Semaphore;
use tracing::debug;

use crate::pipeline::{self, PipelineError};
use crate::protocol::{
    DEFAULT_MAX_PIXELS, DetectedFormat, HealthResponse, ProbeError, TransformOptions,
};
use crate::{codecs, exif, watermark};

const INLINE_MAX_BYTES: usize = 512 << 10;
const INLINE_MAX_STEPS: usize = 1_024;
const INLINE_MAX_JPEG_HDR_BYTES: usize = 256 << 10;
const MAX_LOCAL_FILE_BYTES: u64 = 128 << 20;

type BoxFut<'a> = Pin<Box<dyn Future<Output = Result<ProcessOutput, MediaError>> + Send + 'a>>;

macro_rules! media_errors {
    ($( $v:ident($t:ty) => ($msg:literal, $code:literal) ),+ $(,)?) => {
        #[derive(Debug, thiserror::Error)]
        pub enum MediaError {
            #[error("image dimensions {width}x{height} exceed max_pixels limit ({max_pixels})")]
            PixelLimitExceeded { width: u32, height: u32, max_pixels: u64 },
            $( #[error($msg)] $v($t), )+
            #[error("media I/O error: {0}")]
            Io(#[from] std::io::Error),
        }
        impl MediaError {
            pub fn code(&self) -> &'static str {
                match self { Self::PixelLimitExceeded { .. } => "pixel_limit_exceeded", $( Self::$v(_) => $code, )+ Self::Io(_) => "io_error" }
            }
            pub fn is_pixel_limit_exceeded(&self) -> bool { matches!(self, Self::PixelLimitExceeded { .. }) }
        }
    };
}
media_errors!(
    InvalidImage(String) => ("invalid image: {0}", "invalid_image"),
    InvalidOptions(String) => ("invalid transform options: {0}", "invalid_options"),
    ForbiddenPath(String) => ("forbidden path: {0}", "forbidden_path"),
    SourceNotFound(String) => ("source file not found: {0}", "source_not_found"),
    ProcessingFailed(String) => ("media processing failed: {0}", "processing_failed"),
    Unavailable(String) => ("media engine unavailable: {0}", "unavailable"),
);
crate::from_err!(ProbeError => MediaError; InvalidImage);
crate::from_err!(PipelineError => MediaError; InvalidImage, InvalidOptions, ProcessingFailed);

crate::pub_dto!(
    #[derive(Debug, Clone)] struct ProcessOutput;
        output_bytes: Bytes, thumb_bytes: Bytes,
        output_size: u64, thumb_size: u64, output_rewritten: bool, width: u32, height: u32,
        mime: String, ext: String, thumb_hash: Vec<u8>, p_hash: i64, exif: Map<String, Value>;
    #[derive(Debug, Clone)] struct MediaEngineConfig;
        max_pixels: u64, concurrency: usize, allowed_dirs: Vec<PathBuf>, watermark_allowed_dirs: Vec<PathBuf>;
);

impl Default for MediaEngineConfig {
    fn default() -> Self {
        let concurrency = std::thread::available_parallelism().map_or(4, NonZeroUsize::get);
        Self {
            max_pixels: DEFAULT_MAX_PIXELS,
            concurrency,
            allowed_dirs: Vec::new(),
            watermark_allowed_dirs: Vec::new(),
        }
    }
}

#[derive(Debug)]
struct Inner(u64, usize, Arc<Semaphore>, Vec<PathBuf>, Vec<PathBuf>);

pub trait MediaProcessor: Send + Sync {
    fn process_bytes(&self, input: Bytes, opts: TransformOptions) -> BoxFut<'_>;
    fn process_local_file(&self, src_path: &Path, opts: TransformOptions) -> BoxFut<'_>;
    fn health(&self) -> HealthResponse;
}

#[derive(Debug, Clone)]
pub struct MediaEngine {
    inner: Arc<Inner>,
}

impl Default for MediaEngine {
    fn default() -> Self {
        Self::new(MediaEngineConfig::default())
    }
}

impl MediaEngine {
    pub fn new(cfg: MediaEngineConfig) -> Self {
        let def = MediaEngineConfig::default();
        let max_px = if cfg.max_pixels != 0 {
            cfg.max_pixels
        } else {
            def.max_pixels
        };
        let conc = if cfg.concurrency != 0 {
            cfg.concurrency
        } else {
            def.concurrency
        };
        let norm_dirs = |raw: Vec<PathBuf>| -> Vec<PathBuf> {
            raw.into_iter()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| {
                    let abs = if p.is_absolute() {
                        p
                    } else {
                        std::env::current_dir().map_or(p.clone(), |c| c.join(&p))
                    };
                    resolve_path(&abs).unwrap_or(abs)
                })
                .collect()
        };
        let dirs = norm_dirs(cfg.allowed_dirs);
        let wm_dirs = norm_dirs(cfg.watermark_allowed_dirs);
        Self {
            inner: Arc::new(Inner(
                max_px,
                conc,
                Arc::new(Semaphore::new(conc)),
                dirs,
                wm_dirs,
            )),
        }
    }

    pub fn concurrency(&self) -> usize {
        self.inner.1
    }
    pub fn available_permits(&self) -> usize {
        self.inner.2.available_permits()
    }
    pub fn health(&self) -> HealthResponse {
        HealthResponse {
            status: "ok".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            max_pixels: self.inner.0,
        }
    }

    async fn run_blocking(
        &self,
        f: impl FnOnce(&Inner) -> Result<ProcessOutput, MediaError> + Send + 'static,
    ) -> Result<ProcessOutput, MediaError> {
        let sem = Arc::clone(&self.inner.2);
        let permit = sem
            .acquire_owned()
            .await
            .map_err(|_| MediaError::Unavailable("closed".into()))?;
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let _p = permit;
            codecs::with_par_budget(inner.2.available_permits() > 0, || f(&inner))
        })
        .await
        .map_err(|e| MediaError::ProcessingFailed(format!("worker panicked: {e}")))?
    }

    pub async fn process_bytes(
        &self,
        input: Bytes,
        opts: TransformOptions,
    ) -> Result<ProcessOutput, MediaError> {
        opts.validate().map_err(MediaError::InvalidOptions)?;
        if (input.len() <= INLINE_MAX_BYTES || !opts.strip_exif)
            && !is_heavy(&opts)
            && let Ok(permit) = self.inner.2.try_acquire()
        {
            let res = catch_unwind(AssertUnwindSafe(|| {
                let Some(pre) = inline_scan(&opts, &input) else {
                    return Ok(None);
                };
                pipeline::process_validated(&input, &opts, self.inner.0, Some(pre))
                    .map(Some)
                    .map_err(MediaError::from)
            }));
            drop(permit);
            match res {
                Ok(Ok(Some(p))) => return Ok(finish_output(input, p)),
                Ok(Ok(None)) => {}
                Ok(Err(e)) => return Err(e),
                Err(_) => return Err(MediaError::ProcessingFailed("worker panicked".into())),
            }
        }
        self.run_blocking(move |inner| run_local(inner, input, &opts))
            .await
    }

    pub async fn process_local_file(
        &self,
        src_path: &Path,
        opts: TransformOptions,
    ) -> Result<ProcessOutput, MediaError> {
        opts.validate().map_err(MediaError::InvalidOptions)?;
        let src = src_path.to_path_buf();
        self.run_blocking(move |inner| {
            validate_path(&src, &inner.3)?;
            let file = fs::File::open(&src).map_err(|e| match e.kind() {
                ErrorKind::NotFound => MediaError::SourceNotFound(src.display().to_string()),
                _ => MediaError::Io(e),
            })?;
            let meta = file.metadata()?;
            if !meta.is_file() || meta.len() == 0 {
                let m = if !meta.is_file() {
                    "src_path must be a regular file"
                } else {
                    "input image is empty"
                };
                return Err(MediaError::InvalidImage(m.into()));
            }
            if meta.len() > MAX_LOCAL_FILE_BYTES {
                return Err(MediaError::InvalidImage(
                    "input image exceeds size limit".into(),
                ));
            }
            let mut buf = Vec::with_capacity(meta.len() as usize);
            file.take(MAX_LOCAL_FILE_BYTES + 1).read_to_end(&mut buf)?;
            if buf.len() as u64 > MAX_LOCAL_FILE_BYTES {
                return Err(MediaError::InvalidImage(
                    "input image exceeds size limit".into(),
                ));
            }
            run_local(inner, Bytes::from(buf), &opts)
        })
        .await
    }
}

impl MediaProcessor for MediaEngine {
    fn process_bytes(&self, input: Bytes, opts: TransformOptions) -> BoxFut<'_> {
        Box::pin(MediaEngine::process_bytes(self, input, opts))
    }
    fn process_local_file(&self, src_path: &Path, opts: TransformOptions) -> BoxFut<'_> {
        let p = src_path.to_path_buf();
        Box::pin(async move { MediaEngine::process_local_file(self, &p, opts).await })
    }
    fn health(&self) -> HealthResponse {
        MediaEngine::health(self)
    }
}

fn run_local(
    inner: &Inner,
    input: Bytes,
    opts: &TransformOptions,
) -> Result<ProcessOutput, MediaError> {
    if let Some(wp) = opts.watermark.image_path() {
        validate_path(Path::new(wp), &inner.4)?;
    }
    let p = pipeline::process_validated(&input, opts, inner.0, None)?;
    debug!(width = p.width, height = p.height, ext = %p.ext, "omi-media processed bytes");
    Ok(finish_output(input, p))
}

fn is_heavy(opts: &TransformOptions) -> bool {
    opts.width.is_some()
        || opts.height.is_some()
        || opts.format.is_some()
        || opts.compute_hashes
        || opts.thumbnail_max_dim.is_some()
        || watermark::is_active(&opts.watermark)
        || opts.watermark.image_path().is_some()
}

fn inline_scan<'a>(
    opts: &TransformOptions,
    input: &'a [u8],
) -> Option<(DetectedFormat, exif::ContainerScan<'a>)> {
    let fmt = exif::sniff_fast(input)?;
    if input.len() > INLINE_MAX_BYTES {
        let dims_ok = match fmt {
            DetectedFormat::Png => crate::protocol::peek_png_ihdr(input).is_some(),
            DetectedFormat::WebP => crate::protocol::peek_webp_dims(input).is_some(),
            DetectedFormat::Jpeg => true,
            _ => false,
        };
        if !dims_ok {
            return None;
        }
        return exif::scan_passthrough_bounded(
            input,
            fmt,
            INLINE_MAX_STEPS,
            INLINE_MAX_JPEG_HDR_BYTES,
        )
        .map(|scan| (fmt, scan));
    }
    let scan = exif::scan_container(input, fmt);
    if opts.strip_exif
        && scan
            .raw_exif
            .is_some_and(|r| exif::quick_orientation_from_raw(r) != 1)
    {
        return None;
    }
    Some((fmt, scan))
}

fn finish_output(input: Bytes, p: pipeline::PipelineOutput) -> ProcessOutput {
    let (output_bytes, output_rewritten) = p
        .output_bytes
        .map_or((input, false), |m| (Bytes::from(m), true));
    let thumb_bytes = Bytes::from(p.thumb_bytes);
    ProcessOutput {
        output_size: output_bytes.len() as u64,
        thumb_size: thumb_bytes.len() as u64,
        output_bytes,
        thumb_bytes,
        output_rewritten,
        width: p.width,
        height: p.height,
        mime: p.mime,
        ext: p.ext,
        thumb_hash: p.thumb_hash,
        p_hash: p.p_hash,
        exif: p.exif,
    }
}

fn validate_path(cand: &Path, allowed: &[PathBuf]) -> Result<(), MediaError> {
    let fb = |m: &str| MediaError::ForbiddenPath(m.into());
    if allowed.is_empty() {
        return Err(fb("no allowed dirs configured"));
    }
    if cand
        .to_str()
        .is_some_and(|s| s.bytes().any(|b| b < 0x20 || b == 0x7f))
    {
        return Err(fb("path contains control bytes"));
    }
    if !cand.is_absolute() || cand.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(fb("path must be absolute without parent traversal"));
    }
    let resolved = resolve_path(cand)?;
    allowed
        .iter()
        .any(|r| resolved.starts_with(r))
        .then_some(())
        .ok_or_else(|| fb("path outside allowed dirs"))
}

fn resolve_path(cand: &Path) -> Result<PathBuf, MediaError> {
    let fb = |m: &str| MediaError::ForbiddenPath(m.into());
    match fs::canonicalize(cand) {
        Ok(p) => return Ok(p),
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(fb("failed to resolve path")),
        Err(_) => {}
    }
    let (mut tail, mut cur) = (Vec::new(), cand);
    loop {
        if let Ok(m) = fs::symlink_metadata(cur) {
            if m.file_type().is_symlink() && !cur.exists() {
                return Err(fb("dangling symlink forbidden"));
            }
            let mut base = fs::canonicalize(cur).map_err(|_| fb("canonicalize failed"))?;
            tail.into_iter().rev().for_each(|s| base.push(s));
            return Ok(base);
        }
        let (Some(name), Some(parent)) = (cur.file_name(), cur.parent()) else {
            return Err(fb("no existing ancestor"));
        };
        tail.push(name.to_os_string());
        cur = parent;
    }
}
