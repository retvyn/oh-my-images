#![no_main]

use libfuzzer_sys::fuzz_target;
use omi_net::ssrf::{
    extract_host_port, is_metadata_hostname, split_host_port, validate_storage_host_literal,
    validate_target_url,
};
use url::Url;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    let _hp = split_host_port(s);
    let _ehp = extract_host_port(s);
    let _meta = is_metadata_hostname(s);
    let _host = validate_storage_host_literal(s);

    if let Ok(parsed) = Url::parse(s) {
        if validate_target_url(&parsed, true, &[]).is_ok() {
            assert!(matches!(parsed.scheme(), "http" | "https"));
            if let Some(host) = parsed.host_str() {
                assert!(!is_metadata_hostname(host));
            }
        }
        let _allow = validate_target_url(&parsed, false, &[String::from("example.com:443")]);
    }
});
