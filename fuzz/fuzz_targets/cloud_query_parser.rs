#![no_main]

use libfuzzer_sys::fuzz_target;
use omi_media::{default_cloud_process_config, parse_cloud_query_str};

fuzz_target!(|data: &[u8]| {
    if let Ok(query) = std::str::from_utf8(data) {
        let cfg = default_cloud_process_config();
        let _res = parse_cloud_query_str(query, &cfg);
    }
});
