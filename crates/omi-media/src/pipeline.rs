use std::borrow::Cow;
use std::num::NonZeroU32;

use fast_image_resize::FilterType;
use serde_json::{Map, Value};

use crate::protocol::{
    DetectedFormat, OutputFormat, ProbeError, TransformOptions, probe_and_guard_with_scan,
};
use crate::{codecs, exif, hashes, watermark};

crate::pub_dto!(
    #[derive(Debug)] struct PipelineOutput;
        output_bytes: Option<Vec<u8>>, thumb_bytes: Vec<u8>, width: u32, height: u32,
        mime: String, ext: String, thumb_hash: Vec<u8>, p_hash: i64, exif: Map<String, Value>;
);

crate::err_enum!(
    #[derive(Clone, PartialEq, Eq)] enum PipelineError;
        #[error("image dimensions {width}x{height} exceed max_pixels limit ({max_pixels})")]
        PixelLimitExceeded { width: u32, height: u32, max_pixels: u64 },
        #[error("invalid image: {0}")] InvalidImage(String),
        #[error("invalid transform options: {0}")] InvalidOptions(String),
        #[error("media processing failed: {0}")] ProcessingFailed(String);
);
crate::from_err!(ProbeError => PipelineError; InvalidImage);

pub fn process(
    input: &[u8],
    opts: &TransformOptions,
    max_px: u64,
) -> Result<PipelineOutput, PipelineError> {
    run_pipeline(input, opts, max_px, true, opts.thumbnail_max_dim.is_some())
}

pub(crate) fn process_validated<'a>(
    input: &'a [u8],
    opts: &TransformOptions,
    max_px: u64,
    pre: Option<(DetectedFormat, exif::ContainerScan<'a>)>,
) -> Result<PipelineOutput, PipelineError> {
    run_pipeline_inner(
        input,
        opts,
        max_px,
        true,
        opts.thumbnail_max_dim.is_some(),
        pre,
    )
}

pub fn run_pipeline(
    input: &[u8],
    opts: &TransformOptions,
    max_pixels: u64,
    allow_rewrite: bool,
    make_thumb: bool,
) -> Result<PipelineOutput, PipelineError> {
    opts.validate().map_err(PipelineError::InvalidOptions)?;
    run_pipeline_inner(input, opts, max_pixels, allow_rewrite, make_thumb, None)
}

fn run_pipeline_inner<'a>(
    input: &'a [u8],
    opts: &TransformOptions,
    max_pixels: u64,
    allow_rewrite: bool,
    make_thumb: bool,
    pre: Option<(DetectedFormat, exif::ContainerScan<'a>)>,
) -> Result<PipelineOutput, PipelineError> {
    let (probe, mut scan) = probe_and_guard_with_scan(input, max_pixels, pre)?;
    let fmt = probe.format;
    let tfmt = opts
        .format
        .unwrap_or_else(|| OutputFormat::from_detected(fmt));
    let nz = |o: Option<NonZeroU32>| o.map_or(0, NonZeroU32::get);
    let (rw, rh, tdim) = (nz(opts.width), nz(opts.height), nz(opts.thumbnail_max_dim));
    let q = opts.effective_quality();

    let exif = match fmt {
        f if f.is_fast() => scan.raw_exif.map(exif::extract_exif_from_raw),
        DetectedFormat::Avif | DetectedFormat::Tiff => scan.parsed_exif.take(),
        _ => None,
    }
    .unwrap_or_default();
    let orient = exif::orientation_from_exif(&exif);
    let swap_axes = matches!(orient, 5..=8);
    let (pw, ph) = (probe.width, probe.height);
    let (vw, vh) = if swap_axes { (ph, pw) } else { (pw, ph) };

    let plan = codecs::compute_resize_plan(vw, vh, rw, rh, opts.fit);
    let resize = (plan.width, plan.height) != (vw, vh);
    let (has_wm, exp_fmt) = (watermark::is_active(&opts.watermark), opts.format.is_some());
    let has_priv = opts.strip_exif && scan.has_privacy;
    let non_lossless = has_priv && !fmt.is_fast();
    let pe = PipelineError::ProcessingFailed;
    if allow_rewrite && non_lossless && fmt == DetectedFormat::Avif {
        return Err(pe("cannot strip EXIF/XMP from AVIF".into()));
    }

    let reencode = allow_rewrite
        && (resize
            || (exp_fmt && tfmt.detected_format() != fmt)
            || has_wm
            || (exp_fmt && q < 100 && tfmt != OutputFormat::Png)
            || (opts.strip_exif && orient != 1 && fmt != DetectedFormat::Avif)
            || non_lossless);
    let need_thumb = make_thumb && tdim > 0;
    let need_icc = scan.has_icc && (reencode || need_thumb);

    let mut out = PipelineOutput {
        output_bytes: None,
        thumb_bytes: Vec::new(),
        width: vw,
        height: vh,
        mime: fmt.mime().into(),
        ext: fmt.ext().into(),
        thumb_hash: Vec::new(),
        p_hash: 0,
        exif,
    };

    if reencode || ((opts.compute_hashes || need_thumb) && fmt != DetectedFormat::Avif) {
        let want_dec_icc = need_icc && fmt == DetectedFormat::Png;
        let (dec, known_op, dec_icc) =
            codecs::decode_with_meta(input, fmt, max_pixels, want_dec_icc)
                .map_err(PipelineError::InvalidImage)?;
        let icc = if need_icc {
            match fmt {
                DetectedFormat::Jpeg | DetectedFormat::WebP => exif::assemble_icc(&scan),
                DetectedFormat::Png => dec_icc.or_else(|| exif::extract_icc_direct(input, fmt)),
                _ => exif::extract_icc_direct(input, fmt),
            }
        } else {
            None
        };
        let src_op = known_op.then_some(true);

        if reencode {
            let mut rgba = if resize {
                let (w, h) = (plan.width, plan.height);
                let out_px = u64::from(w).saturating_mul(u64::from(h));
                if out_px > max_pixels {
                    return Err(PipelineError::PixelLimitExceeded {
                        width: w,
                        height: h,
                        max_pixels,
                    });
                }
                let in_px = u64::from(pw).saturating_mul(u64::from(ph));
                if orient != 1 && out_px <= in_px {
                    let (raw_w, raw_h) = if swap_axes { (h, w) } else { (w, h) };
                    let resized = codecs::resize_rgba_simd(
                        &dec,
                        (raw_w, raw_h),
                        plan.cover_crop,
                        src_op,
                        FilterType::Lanczos3,
                    )
                    .map_err(pe)?;
                    codecs::apply_exif_orientation(resized, orient)
                } else {
                    let oriented = codecs::apply_exif_orientation(dec, orient);
                    codecs::resize_rgba_simd(
                        &oriented,
                        (w, h),
                        plan.cover_crop,
                        src_op,
                        FilterType::Lanczos3,
                    )
                    .map_err(pe)?
                }
            } else {
                codecs::apply_exif_orientation(dec, orient)
            };
            if has_wm {
                watermark::apply_watermark_hint(&mut rgba, &opts.watermark, max_pixels, src_op)
                    .map_err(PipelineError::InvalidOptions)?;
            }
            let mut raw_ex = (!opts.strip_exif)
                .then(|| scan.raw_exif.map(<[u8]>::to_vec))
                .flatten();
            if orient != 1
                && let Some(raw) = raw_ex.as_deref_mut()
            {
                exif::reset_raw_exif_orientation(raw);
            }
            let enc =
                codecs::encode_rgba_hint(&rgba, tfmt, q, icc.as_deref(), raw_ex.as_deref(), src_op)
                    .map_err(pe)?;
            // Preserve China GB 45438-2025 implicit AIGC provenance tags even when privacy EXIF is stripped.
            let enc = if opts.strip_exif
                && let Some(aigc) = crate::analysis::extract_aigc_metadata(input, fmt)
            {
                crate::analysis::embed_aigc_metadata(enc, tfmt.detected_format(), &aigc)
            } else {
                enc
            };
            out.output_bytes = Some(enc);
            (out.width, out.height) = rgba.dimensions();
            (out.mime, out.ext) = (tfmt.mime().into(), tfmt.ext().into());

            let fin_op = src_op.unwrap_or_else(|| !codecs::has_transparency(&rgba));
            if need_thumb {
                let thumb = codecs::scale_thumb(&rgba, tdim, Some(fin_op)).map_err(pe)?;
                if opts.compute_hashes {
                    let s = if thumb.width().max(thumb.height()) >= 100 {
                        &*thumb
                    } else {
                        &rgba
                    };
                    (out.thumb_hash, out.p_hash) =
                        hashes::compute_visual_hashes_hint(s, Some(fin_op));
                }
                out.thumb_bytes =
                    codecs::encode_thumb(&thumb, fin_op, q, icc.as_deref()).map_err(pe)?;
            } else if opts.compute_hashes {
                (out.thumb_hash, out.p_hash) =
                    hashes::compute_visual_hashes_hint(&rgba, Some(fin_op));
            }
        } else {
            let fin_op = src_op.unwrap_or_else(|| !codecs::has_transparency(&dec));
            if need_thumb {
                let raw_thumb = codecs::scale_thumb(&dec, tdim, Some(fin_op)).map_err(pe)?;
                let thumb = if orient == 1 {
                    raw_thumb
                } else {
                    Cow::Owned(codecs::apply_exif_orientation(
                        raw_thumb.into_owned(),
                        orient,
                    ))
                };
                if opts.compute_hashes {
                    if thumb.width().max(thumb.height()) >= 100 {
                        (out.thumb_hash, out.p_hash) =
                            hashes::compute_visual_hashes_hint(&thumb, Some(fin_op));
                    } else {
                        (out.thumb_hash, out.p_hash) =
                            hashes::compute_visual_hashes_oriented(&dec, orient, Some(fin_op));
                    }
                }
                out.thumb_bytes =
                    codecs::encode_thumb(&thumb, fin_op, q, icc.as_deref()).map_err(pe)?;
            } else if opts.compute_hashes {
                (out.thumb_hash, out.p_hash) =
                    hashes::compute_visual_hashes_oriented(&dec, orient, Some(fin_op));
            }
        }
    }

    if !reencode && has_priv && allow_rewrite {
        out.output_bytes =
            exif::strip_from_scan(input, fmt, &scan).map_err(PipelineError::InvalidImage)?;
    }
    let fin_fmt = if reencode {
        tfmt.detected_format()
    } else {
        fmt
    };
    let fin_b = out.output_bytes.as_deref().unwrap_or(input);
    if opts.strip_exif
        && allow_rewrite
        && (out.output_bytes.is_some() || has_priv)
        && exif::has_privacy_metadata(fin_b, fin_fmt)
    {
        return Err(pe("fail-closed: privacy metadata persisted".into()));
    }
    Ok(out)
}
