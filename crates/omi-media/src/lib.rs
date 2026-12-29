macro_rules! pub_dto {
    ($( $(#[$m:meta])* struct $n:ident; $( $(#[$fm:meta])* $f:ident : $t:ty ),* $(,)? );+ $(;)?) => {
        $( $(#[$m])* pub struct $n { $( $(#[$fm])* pub $f: $t, )* } )+
    };
}
macro_rules! err_enum {
    ($( $(#[$m:meta])* enum $n:ident; $( $(#[$vm:meta])* $v:ident $( ( $(#[$fm:meta])* $t:ty ) )? $( { $( $fn:ident : $ft:ty ),+ } )? ),+ $(,)? );+ $(;)?) => {
        $( $(#[$m])* #[derive(Debug, thiserror::Error)] pub enum $n {
            $( $(#[$vm])* $v $( ( $(#[$fm])* $t ) )? $( { $( $fn: $ft ),+ } )?, )+
        } )+
    };
}
macro_rules! from_err {
    ($src:ident => $dst:ident; $( $v:ident ),+ $(,)?) => {
        impl From<$src> for $dst {
            fn from(e: $src) -> Self {
                match e {
                    $src::PixelLimitExceeded { width, height, max_pixels } => Self::PixelLimitExceeded { width, height, max_pixels },
                    $( $src::$v(m) => Self::$v(m), )+
                }
            }
        }
    };
}
pub(crate) use {err_enum, from_err, pub_dto};

pub mod analysis;
pub mod captcha;
pub mod cloud_cache;
pub mod cloud_query;
pub mod codecs;
pub mod engine;
pub mod exif;
pub mod hashes;
pub mod pipeline;
pub mod protocol;
pub mod visuals;
pub mod watermark;

pub use captcha::{
    CaptchaCharset, CaptchaConfig, GeneratedCaptcha, generate_captcha, generate_captcha_with_config,
};
pub use cloud_cache::{CloudCache, CloudCacheEntry, CloudCacheError};
pub use cloud_query::{
    CloudProcessConfig, CloudQueryError, CloudQuerySpec, default_cloud_process_config,
    parse_cloud_query, parse_cloud_query_str,
};
pub use engine::{MediaEngine, MediaEngineConfig, MediaError, MediaProcessor, ProcessOutput};
pub use protocol::{
    DEFAULT_MAX_PIXELS, DEFAULT_QUALITY, DetectedFormat, FitMode, HealthResponse, ImageProbe,
    OutputFormat, ProbeError, TransformOptions, WatermarkConfig, WatermarkPosition,
    sniff_image_format,
};
