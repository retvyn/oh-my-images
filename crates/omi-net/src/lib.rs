pub mod error;
pub mod http;
pub mod schema;
pub mod sigv4;
pub mod ssrf;

pub use error::{NetError, Result};
pub use http::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_MAX_BODY_BYTES, MAX_REDIRECTS, SafeClientConfig,
    SafeHttpClient, build_storage_client, check_content_length_cap, extract_ssrf_error,
    read_bounded_bytes, read_capped_bytes,
};
pub use schema::{
    FieldOption, FieldSchema, ProviderSchema, SECRET_MASK_SENTINEL, is_driver_secret_key,
    mask_options, merge_secrets, parse_field_schemas,
};
pub use ssrf::{
    DnsPolicy, LookupFn, SsrfDnsResolver, allow_storage_loopback_dns_from_env, extract_host_port,
    host_matches_allowlist, is_ip_blocked, is_localhost_name, is_loopback_ip, is_metadata_hostname,
    is_metadata_or_link_local_ip, is_private_or_special_ip, resolve_and_validate_storage_host,
    set_allow_storage_loopback_dns, split_host_port, url_matches_allowlist,
    validate_storage_endpoint_url, validate_storage_host_literal, validate_storage_redirect_url,
    validate_target_url,
};

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::time::Duration;

    use serde_json::{Map, json};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn ssrf_classifies_metadata_private_and_tunnel_ips() {
        assert!(is_metadata_hostname("metadata.google.internal"));
        assert!(is_metadata_hostname("sub.metadata.goog."));
        assert!(!is_metadata_hostname("example.com"));
        assert!(is_metadata_or_link_local_ip(IpAddr::V4(Ipv4Addr::new(
            169, 254, 169, 254
        ))));
        assert!(is_metadata_or_link_local_ip(IpAddr::V6(Ipv6Addr::from([
            0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254
        ]))));
        assert!(is_private_or_special_ip(IpAddr::V4(Ipv4Addr::new(
            10, 0, 0, 1
        ))));
        assert!(!is_metadata_or_link_local_ip(IpAddr::V4(Ipv4Addr::new(
            10, 0, 0, 1
        ))));
        assert!(is_loopback_ip(IpAddr::V6(
            Ipv4Addr::LOCALHOST.to_ipv6_mapped()
        )));
    }

    #[test]
    fn mask_and_merge_secrets_preserve_existing_values() {
        let mut ex = Map::new();
        ex.insert("api_key".into(), json!("old-secret"));
        ex.insert("api_url".into(), json!("https://a.example"));
        let masked = mask_options(&ex, is_driver_secret_key);
        assert_eq!(masked["api_key"], json!(SECRET_MASK_SENTINEL));
        assert_eq!(masked["api_url"], json!("https://a.example"));

        let mut inc = Map::new();
        inc.insert("api_key".into(), json!(SECRET_MASK_SENTINEL));
        inc.insert("api_url".into(), json!("https://b.example"));
        let merged = merge_secrets(&ex, &inc, is_driver_secret_key);
        assert_eq!(merged["api_key"], json!("old-secret"));
        assert_eq!(merged["api_url"], json!("https://b.example"));
    }

    #[tokio::test]
    async fn read_capped_aborts_on_oversized_body() {
        use tokio::io::{AsyncBufReadExt, BufReader};

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            if let Ok((s, _)) = listener.accept().await {
                let mut rd = BufReader::new(s);
                let mut line = String::new();
                while rd.read_line(&mut line).await.unwrap_or(0) > 0 && !line.trim().is_empty() {
                    line.clear();
                }
                let mut s = rd.into_inner();
                let body = vec![b'X'; 8192];
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                s.write_all(hdr.as_bytes()).await.ok();
                s.write_all(&body).await.ok();
                s.shutdown().await.ok();
            }
        });
        let url = format!("http://{addr}/blob");
        let client = SafeHttpClient::for_endpoint(Duration::from_secs(5), &url).expect("client");

        let r1 = client
            .request(reqwest::Method::GET, &url)
            .send()
            .await
            .expect("send1");
        let capped = read_capped_bytes(r1, 256).await.expect("capped");
        assert_eq!(capped.len(), 256);
    }
}
