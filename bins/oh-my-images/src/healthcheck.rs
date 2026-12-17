use std::time::Duration;

/// Executes the CLI `oh-my-images healthcheck` HTTP probe against `/healthz`.
/// Isolated in its own tiny module so `rules/no-raw-reqwest-client.yml` does not
/// need to ignore the rest of `bins/oh-my-images/src/lib.rs`.
pub(crate) async fn probe_health_endpoint(
    probe_url: &str,
    timeout: Duration,
) -> Result<(), String> {
    omi_core::crypto::install_default_tls_provider();
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| format!("build http client: {e}"))?;
    let mut resp = client
        .get(probe_url)
        .send()
        .await
        .map_err(|e| format!("healthcheck request {probe_url}: {e}"))?;
    let status = resp.status();
    const MAX_BODY_BYTES: usize = 64 * 1024;
    let mut read = 0usize;
    while read < MAX_BODY_BYTES {
        match resp.chunk().await {
            Ok(Some(c)) => read = read.saturating_add(c.len()),
            _ => break,
        }
    }
    if status != reqwest::StatusCode::OK {
        return Err(format!(
            "healthcheck {probe_url} returned HTTP {}",
            status.as_u16()
        ));
    }
    Ok(())
}
