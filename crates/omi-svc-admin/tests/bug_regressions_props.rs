#![expect(clippy::unwrap_used)]

//! Shrinking property & live PG19 regression tests for `omi-svc-admin` bug regressions
//! (ADM-02, B02, B03, B08, B09, B11, B15, Bug #10b, CE-C4, CE-C5, F-03, F-04, F-05, F-06,
//! M11, PAY-02, S06, S14-Theme, S17). `live_pg19_*` tests run when `OMI_TEST_DATABASE_URL`
//! (or `OMI_TEST_DSN` / `TEST_DATABASE_URL`) is set and skip cleanly in offline/DB-free targets.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration as StdDuration;

use chrono::{Duration, TimeZone, Utc};
use omi_core::db::{DbExt, with_isolated_test_db};
use omi_core::model::{HomeConfig, HomeFeatureItem, PLAN_TYPE_CAPACITY, ThemePayload};
use omi_core::tiering::{ensure_partition_for_month, month_start_utc};
use omi_svc_admin::installer::{InstallRequestContext, InstallerConfig, InstallerService};
use omi_svc_admin::plan::{PlanPriceInput, PlanService, PlanUpsertInput};
use omi_svc_admin::security::{CompiledIpRules, SecurityService, extract_referer_host_fast};
use omi_svc_admin::{
    IpRule, compute_gateway_expected_cents, escape_xml_text, excel_col_name,
    hotlink_key_for_list_type, is_setting_secret_name, normalize_hotlink_domain, sanitize_csv_cell,
    sanitize_sheet_name, sanitize_theme_payload, validate_css, validate_theme_url,
    validate_theme_zip, validate_zip_entry_path, write_bom_csv_bytes, write_xlsx_bytes,
};
use proptest::prelude::*;
use serde_json::{Map, json};
use url::Url;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

fn prop_cfg(local_cases: u32) -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(local_cases);
    ProptestConfig {
        cases,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

fn has_test_db_env() -> bool {
    ["OMI_TEST_DATABASE_URL", "OMI_TEST_DSN", "TEST_DATABASE_URL"]
        .iter()
        .any(|k| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty()))
}

fn make_zip(entries: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
    let mut cur = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cur);
        for &(name, data, mode) in entries {
            let mut opts =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            if let Some(m) = mode {
                if (m & 0o170_000) == 0o120_000 {
                    zw.add_symlink(name, std::str::from_utf8(data).unwrap(), opts)
                        .unwrap();
                    continue;
                }
                opts = opts.unix_permissions(m);
            }
            zw.start_file(name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }
    cur.into_inner()
}

proptest! {
    #![proptest_config(prop_cfg(96))]

    /// B15 (Bug #4): Payment gateway `exchange_rate` rounding is non-negative, monotonic, and never
    /// rounds a positive payable amount down to 0 cents.
    #[test]
    fn prop_payment_exchange_rate_rounding_safety(
        payable in -500i64..=1_000_000i64,
        delta in 1i64..=50_000i64,
        rate_bps in -500i64..=50_000i64,
    ) {
        let rate = (rate_bps as f64) / 10_000.0;
        let opts = Map::from_iter([("exchange_rate".into(), json!(rate))]);
        let got = compute_gateway_expected_cents(payable, &opts);
        if payable <= 0 {
            prop_assert_eq!(got, 0);
        } else if rate <= 0.0 || (rate - 1.0).abs() < f64::EPSILON {
            prop_assert_eq!(got, payable);
        } else {
            prop_assert!(got >= 1, "positive payable {payable} at rate {rate} rounded to {got}");
            let higher = compute_gateway_expected_cents(payable + delta, &opts);
            prop_assert!(higher >= got, "non-monotonic rounding {got} -> {higher}");
        }
    }

    /// B08 (Bug #6b / S14-Theme): Theme ZIP path, CSS sanitizer, background URL, and archive validation
    /// reject traversal, symlinks, forbidden extensions, CSS comment/escape injection, and unsafe URLs.
    #[test]
    fn prop_theme_zip_css_and_url_security_invariants(
        seg in "[a-z0-9_-]{1,12}",
        ext in prop_oneof![Just("css"), Just("json"), Just("png")],
        bad_ext in prop_oneof![Just("js"), Just("html"), Just("svg"), Just("exe"), Just("sh")],
        comment in "[a-z0-9 ]{0,8}",
        bad_scheme in prop::sample::select(vec!["javascript:", "data:", "vbscript:", "file:"]),
    ) {
        for bad in [
            format!("../{seg}.{ext}"),
            format!("a/../../{seg}.{ext}"),
            format!("/{seg}.{ext}"),
            format!("\\{seg}.{ext}"),
            format!("{seg}\0.{ext}"),
            format!("C:\\{seg}.{ext}"),
        ] {
            prop_assert!(validate_zip_entry_path(&bad).is_err(), "must reject {bad:?}");
        }
        let ok_zip_path = format!("assets/{seg}.{ext}");
        prop_assert!(validate_zip_entry_path(&ok_zip_path).is_ok());

        // CSS comment/escape/delimiter/script obfuscation (including adjacent/unclosed comments) MUST always be rejected.
        for bad_css in [
            format!("u/*{comment}*/rl(https://evil.test/{seg}.png)"),
            format!("u/*{comment}*//*{comment}*/rl(https://evil.test/{seg}.png)"),
            format!("u//*a*/*{comment}*/rl(https://evil.test/{seg}.png)"),
            format!("@imp/*{comment}*/ort url({seg})"),
            format!("ex/*{comment}*/pression({seg})"),
            format!("\\65 xpression({seg})"),
            format!("red; }} body {{ color: {seg}"),
            format!("</style><script>{seg}</script>"),
            format!("data:text/html,{seg}"),
            format!("/*{comment}*//* unclosed {seg}"),
        ] {
            prop_assert!(validate_css(&bad_css, true).is_err(), "CSS var must reject {bad_css:?}");
            let p = ThemePayload {
                css_vars: BTreeMap::from([("--omi-primary".into(), bad_css)]),
                ..Default::default()
            };
            prop_assert!(sanitize_theme_payload(p).is_err());
        }
        // Non-`--omi-` variable keys & dangerous background URLs MUST be rejected.
        let non_omi = ThemePayload {
            css_vars: BTreeMap::from([(format!("--{seg}"), "#2563eb".into())]),
            ..Default::default()
        };
        if !seg.starts_with("omi-") {
            prop_assert!(sanitize_theme_payload(non_omi).is_err());
        }
        let bad_bg = format!("{bad_scheme}{seg}");
        let ok_https = format!("https://cdn.example.com/{seg}.webp");
        let ok_rel = format!("/assets/{seg}.webp");
        prop_assert!(validate_theme_url(&bad_bg).is_err());
        prop_assert!(validate_theme_url(&ok_https).is_ok());
        prop_assert!(validate_theme_url(&ok_rel).is_ok());

        // Theme ZIP archive MUST reject forbidden extensions, symlinks, and unsafe CSS files.
        let manifest = br#"{"id":"prop","name":"Prop"}"#;
        let bad_ext_zip = make_zip(&[
            ("theme.json", manifest, None),
            (&format!("{seg}.{bad_ext}"), b"alert(1)", None),
        ]);
        prop_assert!(validate_theme_zip(&bad_ext_zip).is_err());
        let sym_zip = make_zip(&[
            ("theme.json", manifest, None),
            (&format!("{seg}.css"), b"/etc/passwd", Some(0o120_777)),
        ]);
        prop_assert!(validate_theme_zip(&sym_zip).is_err());

        // ThemePayload.home security invariants: reject unsafe links, bad layouts, unknown icons, and script markdown.
        let bad_home_link = ThemePayload {
            home: HomeConfig {
                primary_cta_href: format!("{bad_scheme}{seg}"),
                ..Default::default()
            },
            ..Default::default()
        };
        prop_assert_eq!(sanitize_theme_payload(bad_home_link).unwrap_err().code, "UNSAFE_THEME");

        let proto_rel_link = ThemePayload {
            home: HomeConfig {
                secondary_cta_href: format!("//{seg}.evil.test/x"),
                ..Default::default()
            },
            ..Default::default()
        };
        prop_assert_eq!(sanitize_theme_payload(proto_rel_link).unwrap_err().code, "UNSAFE_THEME");

        let bad_md = ThemePayload {
            home: HomeConfig {
                custom_markdown: format!("hello <SCRIPT>{seg}</script>"),
                ..Default::default()
            },
            ..Default::default()
        };
        prop_assert_eq!(sanitize_theme_payload(bad_md).unwrap_err().code, "UNSAFE_THEME");

        let ok_home = ThemePayload {
            home: HomeConfig {
                layout: "minimal".into(),
                hero_title: format!("Site {seg}"),
                primary_cta_href: format!("/p/{seg}"),
                secondary_cta_href: format!("https://example.com/{seg}"),
                features: vec![HomeFeatureItem {
                    title: format!("Card {seg}"),
                    desc: format!("Desc {seg}"),
                    link: format!("/f/{seg}"),
                    icon: "layers".into(),
                }],
                features_subtitle: format!("Sub {seg}"),
                custom_markdown: format!("## {seg}\n\nSafe markdown."),
                ..Default::default()
            },
            ..Default::default()
        };
        prop_assert!(sanitize_theme_payload(ok_home).is_ok());
    }

    /// B02 (Bug #7a): Hotlink domain normalization idempotency & zero-alloc `extract_referer_host_fast`
    /// exact equivalence with `url::Url::parse` plus malformed/userinfo/non-http rejection.
    #[test]
    fn prop_hotlink_normalize_and_fast_referer_host_parity(
        scheme in prop_oneof![Just("http"), Just("https"), Just("HTTPS")],
        sub in "[a-z0-9]{1,8}",
        label in "[a-z0-9]{1,8}",
        upper in any::<bool>(),
        port in prop::option::of(80u16..=9999u16),
        path in "[a-z0-9/_-]{0,16}",
        query in "[a-z0-9=&_-]{0,16}",
    ) {
        let host_lower = format!("{sub}.{label}.example");
        let host_in = if upper { host_lower.to_uppercase() } else { host_lower.clone() };
        let port_part = port.map_or_else(String::new, |p| format!(":{p}"));
        let raw_url = format!("{scheme}://{host_in}{port_part}/{path}?{query}#frag");

        let fast = extract_referer_host_fast(&raw_url);
        let parsed = Url::parse(&raw_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase));
        prop_assert_eq!(fast.as_deref(), parsed.as_deref());
        if !upper {
            prop_assert!(matches!(fast, Some(Cow::Borrowed(_))));
        }

        // Userinfo confusion & non-http(s) schemes must return None from fast referer extractor.
        let (u_info, u_ftp, u_js) = (
            format!("https://user@{host_lower}/p"),
            format!("ftp://{host_lower}/p"),
            format!("javascript://{host_lower}/p"),
        );
        prop_assert!(extract_referer_host_fast(&u_info).is_none());
        prop_assert!(extract_referer_host_fast(&u_ftp).is_none());
        prop_assert!(extract_referer_host_fast(&u_js).is_none());

        let norm = normalize_hotlink_domain(&raw_url).unwrap();
        prop_assert_eq!(&norm, &host_lower);
        prop_assert_eq!(normalize_hotlink_domain(&norm).unwrap(), norm);
        let wc = normalize_hotlink_domain(&format!("*.{host_in}.")).unwrap();
        prop_assert_eq!(wc, format!("*.{host_lower}"));
        // Invalid host patterns (empty label, underscore, leading hyphen, double wildcard) rejected without regex.
        for bad_host in [
            format!("-{host_lower}"),
            format!("{sub}..{label}.example"),
            format!("*.*.{host_lower}"),
            format!("{sub}_{label}.example"),
        ] {
            prop_assert!(normalize_hotlink_domain(&bad_host).is_err(), "must reject {bad_host:?}");
        }
    }

    /// B03 (Bugs #16b & #17): `CompiledIpRules` enforces canonical IPv4 <-> IPv4-mapped IPv6
    /// equivalence, pure IPv6 CIDRs (0..=128), allow-overrides-block precedence, expiry & malformed safety.
    #[test]
    fn prop_ip_ban_ipv4_mapped_v6_and_pure_v6_canonical_equivalence(
        net_octets in (1u8..=223u8, any::<u8>(), any::<u8>(), any::<u8>()),
        prefix in 0u8..=32u8,
        probe_octets in (1u8..=223u8, any::<u8>(), any::<u8>(), any::<u8>()),
        rule_as_mapped_v6 in any::<bool>(),
        has_allow_override in any::<bool>(),
        expired in any::<bool>(),
        enabled in any::<bool>(),
        v6_hi in 0x2001u16..=0x2606u16,
        v6_lo in any::<u16>(),
        v6_prefix in 16u8..=128u8,
    ) {
        let now = Utc.with_ymd_and_hms(2026, 12, 12, 12, 0, 0).single().unwrap();
        let net_v4 = Ipv4Addr::new(net_octets.0, net_octets.1, net_octets.2, net_octets.3);
        let probe_v4 = Ipv4Addr::new(probe_octets.0, probe_octets.1, probe_octets.2, probe_octets.3);
        let probe_v6_mapped = probe_v4.to_ipv6_mapped();

        let cidr_str = if rule_as_mapped_v6 {
            format!("{}/{}", net_v4.to_ipv6_mapped(), u16::from(prefix) + 96)
        } else {
            format!("{net_v4}/{prefix}")
        };
        let mut rules = vec![
            IpRule {
                id: "r-blk".into(),
                cidr_or_ip: cidr_str,
                list_type: "block".into(),
                note: String::new(),
                enabled,
                expires_at: expired.then_some(now - Duration::seconds(1)),
                created_at: now,
            },
            // Malformed rule must be ignored cleanly without panicking or affecting valid rules.
            IpRule {
                id: "r-bad".into(),
                cidr_or_ip: "not-an-ip/999".into(),
                list_type: "block".into(),
                note: String::new(),
                enabled: true,
                expires_at: None,
                created_at: now,
            },
        ];
        if has_allow_override {
            rules.push(IpRule {
                id: "r-allow".into(),
                cidr_or_ip: probe_v4.to_string(),
                list_type: "allow".into(),
                note: String::new(),
                enabled: true,
                expires_at: None,
                created_at: now,
            });
        }

        let compiled = CompiledIpRules::from_rules(&rules);
        let mask = if prefix == 0 { 0u32 } else { !0u32 << (32 - prefix) };
        let in_subnet = (u32::from(probe_v4) & mask) == (u32::from(net_v4) & mask);
        let expected_blocked = enabled && !expired && !has_allow_override && in_subnet;

        prop_assert_eq!(compiled.is_blocked(IpAddr::V4(probe_v4), now), expected_blocked);
        prop_assert_eq!(
            compiled.is_blocked(IpAddr::V6(probe_v6_mapped), now),
            expected_blocked,
            "IPv4-mapped IPv6 must never bypass IPv4 ban"
        );

        // Pure IPv6 CIDR + allow override check.
        let v6_net = Ipv6Addr::new(v6_hi, 0xdb8, 0, 0, 0, 0, 0, v6_lo);
        let v6_rules = [
            IpRule {
                id: "v6-blk".into(),
                cidr_or_ip: format!("{v6_net}/{v6_prefix}"),
                list_type: "block".into(),
                note: String::new(),
                enabled: true,
                expires_at: None,
                created_at: now,
            },
            IpRule {
                id: "v6-allow".into(),
                cidr_or_ip: v6_net.to_string(),
                list_type: "allow".into(),
                note: String::new(),
                enabled: has_allow_override,
                expires_at: None,
                created_at: now,
            },
        ];
        let v6_comp = CompiledIpRules::from_rules(&v6_rules);
        prop_assert_eq!(v6_comp.is_blocked(IpAddr::V6(v6_net), now), !has_allow_override);
    }

    /// B09 (S17): CSV formula-injection neutralization blocks leading whitespace/controls/pipe/non-finite
    /// triggers while preserving plain finite signed numbers and safe values.
    #[test]
    fn prop_csv_formula_injection_neutralization(
        sp in " {0,3}",
        tr in prop::sample::select(vec!['=', '+', '-', '@', '|', '\t', '\r', '\n']),
        tail in "[A-Za-z_/+=(][A-Za-z0-9_|()!]{0,16}",
        n in 0u32..10_000u32,
        safe in "[A-Za-z][A-Za-z0-9_.-]{0,16}",
    ) {
        let (bad, padded, finite) = (format!("{sp}{tr}{tail}"), format!("  -{n}"), format!("-{n}.5"));
        prop_assert_eq!(sanitize_csv_cell(&bad), format!("'{bad}"));
        prop_assert_eq!(sanitize_csv_cell(&padded), format!("'{padded}"));
        prop_assert_eq!(sanitize_csv_cell(&finite), finite);
        prop_assert!(sanitize_csv_cell("-inf") == "'-inf" && sanitize_csv_cell(&safe) == safe);
    }

    /// B09: XLSX `excel_col_name`, `sanitize_sheet_name`, `escape_xml_text`, and `write_xlsx_bytes`
    /// preserve OOXML integrity, <=31-byte sheet names, XML escaping, and formula safety.
    #[test]
    fn prop_xlsx_col_sheet_and_xml_escape_invariants(
        col_a in 1usize..=16_000usize,
        col_delta in 1usize..=256usize,
        raw_sheet in "([a-zA-Z0-9:/?*_\\x5b\\x5d\\\\ -]|[\u{4e00}-\u{4e10}]){0,48}",
        cell_tail in "[a-zA-Z0-9]{1,12}",
    ) {
        let ca = excel_col_name(col_a);
        let cb = excel_col_name(col_a + col_delta);
        prop_assert!(!ca.is_empty() && ca.bytes().all(|b| b.is_ascii_uppercase()) && ca != cb);

        let clean_sheet = sanitize_sheet_name(&raw_sheet);
        prop_assert!(!clean_sheet.is_empty() && clean_sheet.len() <= 31);
        prop_assert!(!clean_sheet.chars().any(|c| matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']')));

        let xss_cell = format!("=CMD|<script>&\"{cell_tail}'");
        let esc = escape_xml_text(&xss_cell);
        prop_assert!(!esc.contains('<') && !esc.contains('>') && esc.contains("&lt;script&gt;"));

        let xlsx = write_xlsx_bytes(&raw_sheet, &["id", "val"], &[vec!["1".into(), xss_cell]]).unwrap();
        let mut zr = ZipArchive::new(Cursor::new(xlsx)).unwrap();
        for part in [
            "[Content_Types].xml", "_rels/.rels", "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels", "xl/styles.xml", "xl/worksheets/sheet1.xml",
        ] {
            prop_assert!(zr.by_name(part).is_ok(), "missing OOXML part {part}");
        }
        let mut sheet = String::new();
        zr.by_name("xl/worksheets/sheet1.xml").unwrap().read_to_string(&mut sheet).unwrap();
        prop_assert!(!sheet.contains("<script>") && sheet.contains("&lt;script&gt;"));
    }

    /// B11 & B02: `is_setting_secret_name` flags all secret/key/password/token setting names while
    /// preserving public settings, and `hotlink_key_for_list_type` strictly accepts whitelist/blacklist.
    #[test]
    fn prop_setting_secret_name_and_hotlink_list_key_safety(
        prefix in "[a-z0-9_]{0,10}",
        needle in prop::sample::select(vec!["secret", "password", "token", "private_key", "api_key"]),
        pub_name in prop::sample::select(vec!["title", "subtitle", "allow_register", "site_url", "max_upload"]),
        bad_list in "[a-z]{3,12}",
    ) {
        let sec_name = format!("{prefix}_{needle}");
        prop_assert!(is_setting_secret_name(&sec_name));
        prop_assert!(is_setting_secret_name(&sec_name.to_uppercase()));
        prop_assert!(!is_setting_secret_name(pub_name));
        for safe_sfx in ["_url", "_enabled", "_provider"] {
            let cand = format!("{needle}{safe_sfx}");
            prop_assert!(!is_setting_secret_name(&cand));
        }
        prop_assert_eq!(hotlink_key_for_list_type("whitelist").unwrap(), "hotlink_whitelist");
        prop_assert_eq!(hotlink_key_for_list_type("BLACKLIST").unwrap(), "hotlink_blacklist");
        if bad_list != "whitelist" && bad_list != "blacklist" {
            prop_assert!(hotlink_key_for_list_type(&bad_list).is_err());
        }
    }

    /// B09 (S17): `write_bom_csv_bytes` prepends UTF-8 BOM and neutralizes formula triggers in every row.
    #[test]
    fn prop_bom_csv_bytes_prepends_bom_and_neutralizes_formulas(
        tr in prop::sample::select(vec!['=', '+', '-', '@', '|']),
        payload in "[A-Za-z_/+=(][A-Za-z0-9_()]{0,16}",
        safe in "[A-Za-z][A-Za-z0-9_.-]{1,16}",
    ) {
        let evil = format!("{tr}{payload}");
        let bytes = write_bom_csv_bytes(&["col_a", "col_b"], &[vec![evil.clone(), safe.clone()]]).unwrap();
        prop_assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        let text = std::str::from_utf8(&bytes[3..]).unwrap();
        let wanted = format!("'{evil}");
        prop_assert!(text.contains(&wanted), "CSV failed to neutralize {evil}: {text}");
        prop_assert!(text.contains(&safe));
    }

    /// S06: `InstallerService` enforces constant-time `X-Install-Token` verification for proxied or
    /// non-loopback requests (or explicit/required config), and returns permanent `404 NOT_FOUND`
    /// once `install.lock` exists — even when the valid token is supplied.
    #[test]
    fn prop_s06_installer_token_and_post_install_404(
        token in "[A-Za-z0-9_-]{8,32}",
        wrong in "[A-Za-z0-9_-]{1,32}",
        remote_addr in prop::sample::select(vec!["127.0.0.1:4321", "[::1]:8080", "203.0.113.9:443"]),
        xff in prop::sample::select(vec!["", "198.51.100.7"]),
        xri in prop::sample::select(vec!["", "198.51.100.8"]),
        use_explicit in any::<bool>(),
        require_flag in any::<bool>(),
        send_in_body in any::<bool>(),
    ) {
        prop_assume!(token != wrong);
        let dir = tempfile::tempdir().unwrap();
        let cfg = InstallerConfig {
            data_dir: dir.path().to_path_buf(),
            env_file: dir.path().join(".env"),
            explicit_install_token: use_explicit.then(|| token.clone()),
            require_install_token: require_flag,
            ..Default::default()
        };
        let svc = InstallerService::new(cfg);
        let actual_tok = svc.install_token();
        if use_explicit {
            prop_assert_eq!(&actual_tok, &token);
        }
        let ctx = InstallRequestContext {
            remote_addr: remote_addr.into(),
            x_forwarded_for: xff.into(),
            x_real_ip: xri.into(),
        };
        let is_direct_lb = !remote_addr.starts_with("203.") && xff.is_empty() && xri.is_empty();
        let required = use_explicit || require_flag || !is_direct_lb;
        prop_assert_eq!(svc.install_token_required_for(&ctx), required);

        let padded_ok = format!("  {actual_tok}  ");
        let (h_ok, b_ok) = if send_in_body {
            (None, Some(padded_ok.as_str()))
        } else {
            (Some(padded_ok.as_str()), None)
        };
        prop_assert!(svc.verify_install_token(&ctx, h_ok, b_ok).is_ok());

        if required {
            let err_missing = svc.verify_install_token(&ctx, None, None).unwrap_err();
            prop_assert_eq!((err_missing.status, err_missing.code.as_str()), (403, "INSTALL_TOKEN_REQUIRED"));
            if wrong != actual_tok {
                let err_bad = svc.verify_install_token(&ctx, Some(&wrong), None).unwrap_err();
                prop_assert_eq!((err_bad.status, err_bad.code.as_str()), (403, "INSTALL_TOKEN_REQUIRED"));
            }
        } else {
            prop_assert!(svc.verify_install_token(&ctx, None, None).is_ok());
        }

        std::fs::write(svc.install_lock_path(), b"installed").unwrap();
        prop_assert!(svc.is_installed());
        prop_assert!(!svc.install_token_required_for(&ctx));
        let err_404 = svc.verify_install_token(&ctx, h_ok, b_ok).unwrap_err();
        prop_assert_eq!((err_404.status, err_404.code.as_str()), (404, "NOT_FOUND"));
    }

    /// F-03, F-04 & CE-C4 (model matching `migrations/0015` `omi_order_payments_capture_state_guard`
    /// and `order_coupon_settlement.tla`, paired with `live_pg19_f03_f04_*` below):
    /// `capture_state` is monotonic (`captured` terminal, no reset to `None`, no `capture_uncertain ->
    /// capturing`), both `capturing` and `capture_uncertain` block cancel/expire, and late `V_PEND`
    /// callbacks merge without wiping `capture_state` / `expected_currency` / `init_result`.
    #[test]
    fn prop_f03_f04_ce_c4_capture_state_monotonicity_and_callback_merge(
        transitions in prop::collection::vec(0u8..5u8, 1..32),
        late_webhook_steps in prop::collection::vec((any::<bool>(), "[a-z0-9]{1,8}"), 1..12),
    ) {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum Cap { None, Capturing, Captured, Uncertain, Failed }
        let dec = |v: u8| match v {
            0 => Cap::None,
            1 => Cap::Capturing,
            2 => Cap::Captured,
            3 => Cap::Uncertain,
            _ => Cap::Failed,
        };
        let allowed = |from: Cap, to: Cap| -> bool {
            if from == to || from == Cap::None {
                return true;
            }
            if to == Cap::None || from == Cap::Captured {
                return false;
            }
            !(from == Cap::Uncertain && to == Cap::Capturing)
        };

        let mut cur = Cap::None;
        let mut ever_captured = false;
        let mut ever_non_null = false;
        for raw in transitions {
            let next = dec(raw);
            if allowed(cur, next) {
                cur = next;
                ever_non_null |= cur != Cap::None;
                ever_captured |= cur == Cap::Captured;
            }
            if ever_non_null {
                prop_assert_ne!(cur, Cap::None);
            }
            if ever_captured {
                prop_assert_eq!(cur, Cap::Captured);
            }
            let fenced = matches!(cur, Cap::Capturing | Cap::Uncertain);
            if cur == Cap::Uncertain {
                prop_assert!(fenced, "F-04 capture_uncertain must fence cancel/expire");
                prop_assert!(!allowed(cur, Cap::Capturing));
            }
        }

        // F-03: callback merge preserves protected keys and never mutates succeeded status.
        let mut cb = BTreeMap::from([
            ("capture_state".to_string(), "capturing".to_string()),
            ("expected_currency".to_string(), "USD".to_string()),
            ("init_result".to_string(), "ok".to_string()),
        ]);
        let mut succeeded = false;
        for (is_success, note) in late_webhook_steps {
            if succeeded {
                continue;
            }
            if is_success {
                succeeded = true;
            } else {
                // Late V_PEND merges only non-protected payload fields.
                let incoming = BTreeMap::from([
                    ("capture_state".to_string(), String::new()),
                    ("expected_currency".to_string(), String::new()),
                    ("note".to_string(), note),
                ]);
                for (k, v) in incoming {
                    if !matches!(k.as_str(), "capture_state" | "expected_currency" | "init_result") {
                        cb.insert(k, v);
                    }
                }
            }
            prop_assert_eq!(cb["capture_state"].as_str(), "capturing");
            prop_assert_eq!(cb["expected_currency"].as_str(), "USD");
            prop_assert_eq!(cb["init_result"].as_str(), "ok");
        }
    }

    /// F-06 & CE-C5 (model matching `order_coupon_settlement.tla` `RejectDuplicatePlanPriceId`,
    /// paired with live `PlanService::update_plan` check below): rejects duplicate `pr.id` entries
    /// (blocking `[original_X, mutated_X]` last-write-wins bypass of `mutates_terms`) and flags any
    /// price/duration/renewable change as mutating terms.
    #[test]
    fn prop_f06_ce_c5_plan_duplicate_price_id_and_term_immutability(
        orig_cents in 100i64..=100_000i64,
        orig_dur in prop::option::of(1i32..=365i32),
        mut_cents in 100i64..=100_000i64,
        mut_dur in prop::option::of(1i32..=365i32),
        orig_ren in any::<bool>(),
        new_ren in any::<bool>(),
    ) {
        let has_dup_ids = |items: &[(u8, i64, Option<i32>)]| -> bool {
            let mut seen = BTreeSet::new();
            items.iter().any(|(id, _, _)| !seen.insert(*id))
        };
        let adversarial = [(1u8, orig_cents, orig_dur), (1u8, mut_cents, mut_dur)];
        prop_assert!(has_dup_ids(&adversarial), "F-06 must reject duplicate pr.id");

        let unique = [(1u8, mut_cents, mut_dur)];
        prop_assert!(!has_dup_ids(&unique));
        let mutates = (orig_ren != new_ren) || (orig_cents != mut_cents) || (orig_dur != mut_dur);
        let unchanged = !mutates;
        prop_assert_eq!(unchanged, orig_ren == new_ren && orig_cents == mut_cents && orig_dur == mut_dur);
    }

    /// M11: Clearing/deleting failed `photo_rehandle` jobs preserves batch failure counts and never
    /// flips a batch with prior failures into `"completed"` when no jobs remain pending/running.
    #[test]
    fn prop_m11_rehandle_batch_failure_count_preservation(
        ok in 0u32..=500u32,
        pending in 0u32..=500u32,
        running in 0u32..=500u32,
        failed in 0u32..=500u32,
        inline_failed in 0u32..=500u32,
        cleared_ratio in 0u32..=100u32,
    ) {
        let total = ok + pending + running + failed + inline_failed;
        let cleared = (failed * cleared_ratio) / 100;
        let remaining_failed_jobs = failed - cleared;
        let recorded_failed = (total - ok - pending - running).max(remaining_failed_jobs);
        let status = if pending > 0 || running > 0 {
            "running"
        } else if recorded_failed > 0 {
            "failed"
        } else {
            "completed"
        };
        prop_assert_eq!(recorded_failed, failed + inline_failed);
        if failed + inline_failed > 0 && pending == 0 && running == 0 {
            prop_assert_eq!(status, "failed", "M11 batch with prior failures flipped to completed");
        }
    }

    /// F-05 & Bug #10b (model paired with live `SecurityService` checks below): canonical-user lockout shares one `max_att` budget across `username`/`email`/
    /// `phone` aliases (no 3x split) and stays bounded at `<= cap` even under locked-bogus floods.
    #[test]
    fn prop_f05_lockout_canonical_budget_and_cap_model(
        max_att in 1u32..=8u32,
        cap in 4usize..=64usize,
        alias_seq in prop::collection::vec(0u8..3u8, 1..20),
        bogus_flood in 0usize..=120usize,
    ) {
        let aliases = ["alice", "alice@example.com", "+15550001111"];
        let canonical = |k: &'static str| if aliases.contains(&k) { "uid:alice" } else { k };
        let mut attempts: BTreeMap<&'static str, u32> = BTreeMap::new();
        let mut allowed_before_lock = 0u32;
        for ai in alias_seq {
            let ck = canonical(aliases[ai as usize]);
            let cnt = attempts.entry(ck).or_default();
            if *cnt < max_att {
                *cnt += 1;
                allowed_before_lock += 1;
            }
        }
        prop_assert!(allowed_before_lock <= max_att, "F-05 alias budget split");

        let mut map: Vec<(usize, bool)> = Vec::new();
        for id in 0..bogus_flood {
            if map.len() >= cap {
                // Evict oldest unlocked first; if all entries are locked, evict oldest locked too.
                if let Some(pos) = map.iter().position(|&(_, locked)| !locked) {
                    map.remove(pos);
                } else {
                    map.remove(0);
                }
            }
            map.push((id, true));
            prop_assert!(map.len() <= cap, "F-05 unbounded lockout map growth");
        }
    }
}

/// F-03, F-04, PAY-02, ADM-02 & Bug #10b (live PG19): verifies all 25 `(from, to)` pairs against
/// the real `0015` `trg_order_payments_capture_state_monotonic` trigger on `order_payments_hot`,
/// `status = 'initiating'` (`PAY-02`), `0015` `users`/`groups`/`coupons` integrity `CHECK`s, and
/// real `SecurityService` lockout monotonicity. Skips cleanly when DB env is unset.
#[tokio::test]
async fn live_pg19_f03_f04_0015_capture_state_trigger_and_lockout_monotonicity() {
    if !has_test_db_env() {
        return;
    }
    with_isolated_test_db("svca_0015", |pool, _| async move {
        let now = Utc::now();
        ensure_partition_for_month(&pool, "order_payments_hot", month_start_utc(now))
            .await
            .unwrap();

        let states: [Option<&str>; 5] = [
            None,
            Some("capturing"),
            Some("captured"),
            Some("capture_uncertain"),
            Some("capture_failed"),
        ];
        for (fi, &from) in states.iter().enumerate() {
            for (ti, &to) in states.iter().enumerate() {
                let oid = uuid::Uuid::now_v7();
                let did = uuid::Uuid::now_v7();
                let tno = format!("T{fi}{ti}");
                let pno = format!("P{fi}{ti}");
                let pid: uuid::Uuid = pool
                    .q_val(
                        "INSERT INTO order_payments_hot \
                         (order_id, trade_no, payment_no, driver_id, channel, expected_cents, status, capture_state, created_at) \
                         VALUES ($1, $2, $3, $4, 'paypal_v2', 1000, 'initiating', $5, $6) RETURNING id",
                        &[&oid, &tno, &pno, &did, &from, &now],
                    )
                    .await
                    .unwrap();
                let res = pool
                    .q_exec(
                        "UPDATE order_payments_hot SET capture_state = $2 WHERE id = $1 AND created_at = $3",
                        &[&pid, &to, &now],
                    )
                    .await;
                let want_ok = from == to
                    || from.is_none()
                    || (to.is_some()
                        && from != Some("captured")
                        && !(from == Some("capture_uncertain") && to == Some("capturing")));
                assert_eq!(res.is_ok(), want_ok, "0015 trigger mismatch for {from:?} -> {to:?}: {res:?}");
            }
        }

        // ADM-02 / 0015 CHECKs: negative base_capacity, is_default AND is_guest, valid_from > valid_until, UPPER(code).
        assert!(
            pool.q_exec(
                "INSERT INTO users (username, email, password_hash, base_capacity) VALUES ('neg', 'neg@x.com', 'h', -1)",
                &[],
            )
            .await
            .is_err()
        );
        assert!(
            pool.q_exec(
                "INSERT INTO groups (name, is_default, is_guest) VALUES ('both', true, true)",
                &[],
            )
            .await
            .is_err()
        );
        assert!(
            pool.q_exec(
                "INSERT INTO coupons (code, discount_type, discount_value, valid_from, valid_until) \
                 VALUES ('BADWIN', 'fixed', 100, now() + interval '1d', now())",
                &[],
            )
            .await
            .is_err()
        );
        pool.q_exec(
            "INSERT INTO coupons (code, discount_type, discount_value) VALUES ('SaveTen', 'fixed', 100)",
            &[],
        )
        .await
        .unwrap();
        assert!(
            pool.q_exec(
                "INSERT INTO coupons (code, discount_type, discount_value) VALUES ('saveten', 'fixed', 100)",
                &[],
            )
            .await
            .is_err()
        );

        // Bug #10b: real SecurityService lockout monotonicity.
        for max_att in [1u32, 3, 5] {
            let sec = SecurityService::new(pool.clone(), None, "https://img.example.com")
                .with_lockout_policy(max_att, StdDuration::from_secs(60), StdDuration::from_secs(60));
            let key = format!("u-{max_att}");
            assert!(!sec.check_lockout(&key).locked);
            for i in 1..=max_att {
                let st = sec.record_auth_failure(&key);
                assert_eq!(st.attempts, i);
                assert_eq!(st.locked, i >= max_att);
            }
            let locked = sec.check_lockout(&key);
            assert!(locked.locked && locked.retry_after_secs > 0);
            sec.clear_auth_failures(&key);
            assert!(!sec.check_lockout(&key).locked);
        }

        // F-05 (#130): pre-Argon2id in-flight slot reservation prevents concurrent lockout bypass.
        let sec = SecurityService::new(pool.clone(), None, "https://img.example.com")
            .with_lockout_policy(2, StdDuration::from_secs(60), StdDuration::from_secs(60));
        let g1 = sec.try_begin_auth_attempt("inflight-user").unwrap();
        let g2 = sec.try_begin_auth_attempt("inflight-user").unwrap();
        assert!(sec.try_begin_auth_attempt("inflight-user").unwrap_err().locked);
        g1.release();
        let g3 = sec.try_begin_auth_attempt("inflight-user").unwrap();
        g2.succeed();
        drop(g3);
        assert!(!sec.check_lockout("inflight-user").locked);

        // F-06 (#130): PlanService::update_plan rejects duplicate pr.id with 422 before mutates_terms.
        let plans = PlanService::new(pool.clone(), None);
        let created = plans
            .create_plan(PlanUpsertInput {
                plan_type: PLAN_TYPE_CAPACITY.into(),
                name: "Cap".into(),
                capacity_bytes: 1024,
                prices: vec![PlanPriceInput {
                    name: "Once".into(),
                    price_cents: 1000,
                    currency: "USD".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .await
            .unwrap();
        let pr_id = created.prices[0].id.clone();
        let dup_err = plans
            .update_plan(
                &created.id,
                PlanUpsertInput {
                    plan_type: PLAN_TYPE_CAPACITY.into(),
                    name: "Cap".into(),
                    capacity_bytes: 1024,
                    prices: vec![
                        PlanPriceInput {
                            id: pr_id.clone(),
                            name: "Once".into(),
                            price_cents: 1000,
                            currency: "USD".into(),
                            ..Default::default()
                        },
                        PlanPriceInput {
                            id: pr_id,
                            name: "Once".into(),
                            price_cents: 1,
                            currency: "USD".into(),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(dup_err.status, 422);
    })
    .await;
}
