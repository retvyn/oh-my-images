pub mod ai;
pub mod error;
pub mod http;
pub mod mail;
pub mod oauth;
pub mod payment;
pub mod registry;
pub mod scan;
pub mod sms;
pub mod util;

pub use error::{DriverError, Result};
pub use util::{
    DriverOptions, SECRET_MASK_SENTINEL, is_driver_secret_key, mask_driver_options,
    merge_driver_secrets,
};

pub fn validate_driver_config(category: &str, provider: &str, opts: &DriverOptions) -> Result<()> {
    let chk = |val: &str, ok: &[&str], lbl: &str| {
        util::ensure!(
            val.is_empty() || ok.contains(&val),
            util::inv_cfg(format!("unsupported {lbl} {val:?}"))
        );
        Ok(())
    };
    match category.trim().to_ascii_lowercase().as_str() {
        "mail" => mail::build(provider, opts).map(|_| ()),
        "sms" => sms::build(provider, opts).map(|_| ()),
        "scan" => scan::build(provider, opts).map(|_| ()),
        "ai" => ai::build(provider, opts).map(|_| ()),
        "oauth" => oauth::build(provider, opts).map(|_| ()),
        "payment" => payment::build(provider, opts).map(|_| ()),
        "handle" => {
            let f = util::opt_string(opts, "target_format", "").to_ascii_lowercase();
            chk(
                &f,
                &["webp", "avif", "jpeg", "jpg", "png"],
                "handle target_format",
            )?;
            if let Some(q) = opts.get("quality").and_then(serde_json::Value::as_f64) {
                util::ensure!(
                    (1.0..=100.0).contains(&q),
                    util::inv_cfg("handle quality must be between 1 and 100")
                );
            }
            let w = util::opt_string(opts, "watermark_type", "").to_ascii_lowercase();
            chk(&w, &["none", "text", "image"], "watermark_type")
        }
        "process" => util::opt_string_slice(opts, "allowed_params", &[])
            .iter()
            .try_for_each(|x| {
                chk(
                    &x.trim().to_ascii_lowercase(),
                    &["w", "h", "fit", "fmt", "q"],
                    "cloud process param",
                )
            }),
        other => Err(util::inv_cfg(format!(
            "unsupported driver category {other:?}"
        ))),
    }
}
