use omi_storage::{
    ALL_PROVIDERS, StorageError, build_from_map, decode_storage_options, get_schema,
    is_storage_secret_field, is_valid_provider, list_schemas, validate_storage_options,
};
use serde_json::{Map, Value, json};

#[test]
fn storage_schemas_exact_golden_parity() {
    let expected: Value = serde_json::from_str(include_str!(
        "../../../testdata/contracts/api/storage_schemas.json"
    ))
    .expect("json");
    let actual = list_schemas();
    assert_eq!(actual.len(), 10);
    assert_eq!(serde_json::to_value(&actual).expect("ser"), expected);
    assert_eq!(
        actual
            .iter()
            .map(|s| s.provider.as_str())
            .collect::<Vec<_>>(),
        ALL_PROVIDERS
    );
}

#[test]
fn every_password_and_pem_schema_field_is_marked_secret() {
    for s in list_schemas() {
        for f in &s.fields {
            if matches!(f.field_type.as_str(), "password" | "pem_file") {
                assert!(
                    is_storage_secret_field(&f.name),
                    "{}.{}",
                    s.provider,
                    f.name
                );
            }
        }
    }
}

#[test]
fn lookup_validation_and_builds_all_10_backends() {
    for p in ALL_PROVIDERS {
        assert!(is_valid_provider(p));
        let sc = get_schema(p).expect("schema");
        assert_eq!(sc.provider, p);
        assert_eq!(get_schema(&p.to_uppercase()), Some(sc));
    }
    assert!(!is_valid_provider("gcs") && get_schema("unknown").is_none());
    assert!(matches!(
        validate_storage_options("s3", &Map::new()),
        Err(StorageError::InvalidConfig(_))
    ));
    assert!(matches!(
        validate_storage_options("unknown", &Map::new()),
        Err(StorageError::UnsupportedProvider(_))
    ));
    // Pure validation catches invalid SFTP host_key and metadata endpoints without building a client.
    assert!(matches!(
        validate_storage_options(
            "sftp",
            json!({"host": "sftp.example.com", "port": 22, "username": "omi", "password": "pw", "host_key": "not-a-host-key", "root_dir": "/uploads", "url_prefix": "https://cdn.example.com"}).as_object().expect("obj")
        ),
        Err(StorageError::InvalidConfig(_))
    ));
    assert!(matches!(
        validate_storage_options(
            "s3",
            json!({"endpoint": "http://169.254.169.254", "region": "us-east-1", "bucket": "b", "access_key": "ak", "secret_key": "sk", "url_prefix": "https://cdn.example.com"}).as_object().expect("obj")
        ),
        Err(StorageError::InvalidConfig(_))
    ));

    let s3 = |ep: &str, r: &str, cp: Option<&str>| {
        let mut v = json!({"endpoint": ep, "region": r, "bucket": "img-bucket", "access_key": "AK", "secret_key": "SK", "url_prefix": "https://cdn.example.com"});
        if let Some(c) = cp {
            v["custom_params"] = json!(c);
        }
        v
    };
    let ed = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    let cfgs = [
        (
            "local",
            json!({"root_dir": "./data/uploads", "url_prefix": "/i"}),
        ),
        (
            "s3",
            s3(
                "https://s3.us-east-1.amazonaws.com",
                "us-east-1",
                Some(r#"{"ACL": ""}"#),
            ),
        ),
        (
            "r2",
            s3("https://acct.r2.cloudflarestorage.com", "auto", None),
        ),
        (
            "oss",
            s3(
                "https://oss-cn-hangzhou.aliyuncs.com",
                "oss-cn-hangzhou",
                None,
            ),
        ),
        (
            "cos",
            s3("https://cos.ap-shanghai.myqcloud.com", "ap-shanghai", None),
        ),
        (
            "qiniu",
            s3("https://s3.cn-east-1.qiniucs.com", "cn-east-1", None),
        ),
        (
            "upyun",
            json!({"bucket": "my-svc", "operator": "op", "password": "sec", "endpoint": "https://v0.api.upyun.com", "url_prefix": "https://cdn.example.com"}),
        ),
        (
            "sftp",
            json!({"host": "sftp.example.com", "port": 22, "username": "omi", "password": "pw", "host_key": ed, "root_dir": "/var/www/uploads", "url_prefix": "https://static.example.com"}),
        ),
        (
            "ftp",
            json!({"host": "ftp.example.com", "port": 21, "username": "omi", "password": "pw", "use_tls": true, "root_dir": "/uploads", "url_prefix": "https://static.example.com"}),
        ),
        (
            "webdav",
            json!({"endpoint": "https://dav.example.com/dav", "username": "omi", "password": "pw", "root_dir": "/", "url_prefix": "https://cdn.example.com"}),
        ),
    ];
    for (prov, cfg) in cfgs {
        let map = cfg.as_object().expect("obj");
        validate_storage_options(prov, map).unwrap_or_else(|e| panic!("{prov}: {e}"));
        assert_eq!(
            build_from_map(prov, map)
                .unwrap_or_else(|e| panic!("{prov}: {e}"))
                .provider(),
            prov
        );
    }
    assert!(
        decode_storage_options(
            json!({"custom_params": "{not-json}"})
                .as_object()
                .expect("o")
        )
        .is_err()
    );
}

#[tokio::test]
async fn storage_security_strict_stream_config_and_mode() {
    use bytes::Bytes;
    use omi_storage::{
        FtpDriver, LocalDriver, S3Driver, SftpDriver, StorageDriver, StorageOptions, UpyunDriver,
        bytes_to_stream, collect_stream_strict,
    };

    let ok = collect_stream_strict(bytes_to_stream(Bytes::from_static(b"1234")), 4)
        .await
        .expect("exact limit");
    assert_eq!(ok.len(), 4);
    let err = collect_stream_strict(bytes_to_stream(Bytes::from_static(b"12345")), 4)
        .await
        .expect_err("limit + 1");
    assert!(
        matches!(err, StorageError::TooLarge { limit: 4 }),
        "{err:?}"
    );

    let mk = |pairs: &[(&str, &str)]| -> StorageOptions {
        let mut m = Map::new();
        for (k, v) in pairs {
            m.insert((*k).into(), Value::String((*v).into()));
        }
        decode_storage_options(&m).expect("decode opts")
    };
    let ed = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    for bad_host in ["169.254.169.254", "metadata.google.internal"] {
        assert!(
            SftpDriver::new(mk(&[
                ("host", bad_host),
                ("username", "u"),
                ("password", "p"),
                ("host_key", ed),
            ]))
            .is_err(),
            "sftp host {bad_host}"
        );
        assert!(
            FtpDriver::new(mk(&[
                ("host", bad_host),
                ("username", "u"),
                ("password", "p"),
            ]))
            .is_err(),
            "ftp host {bad_host}"
        );
    }
    for bad_root in ["/a/../b", "/a\r\nb", "/a\\b"] {
        assert!(
            SftpDriver::new(mk(&[
                ("host", "sftp.example.com"),
                ("username", "u"),
                ("password", "p"),
                ("host_key", ed),
                ("root_dir", bad_root),
            ]))
            .is_err(),
            "sftp root {bad_root:?}"
        );
        assert!(
            FtpDriver::new(mk(&[
                ("host", "ftp.example.com"),
                ("username", "u"),
                ("password", "p"),
                ("root_dir", bad_root),
            ]))
            .is_err(),
            "ftp root {bad_root:?}"
        );
    }
    assert!(
        S3Driver::new(
            "s3",
            mk(&[
                ("access_key_id", "ak"),
                ("secret_access_key", "sk"),
                ("region", "us-east-1"),
                ("bucket", "../bucket"),
            ])
        )
        .is_err()
    );
    assert!(
        S3Driver::new(
            "s3",
            mk(&[
                ("access_key_id", "ak"),
                ("secret_access_key", "sk"),
                ("region", "us-east-1"),
                ("bucket", "valid-bucket"),
                ("url_prefix", "javascript:alert(1)"),
            ])
        )
        .is_err()
    );
    assert!(
        UpyunDriver::new(mk(&[
            ("bucket", "../bucket"),
            ("operator", "op"),
            ("password", "pw"),
            ("url_prefix", "https://up.example.com"),
        ]))
        .is_err()
    );

    let dir = tempfile::tempdir().expect("tmp");
    let drv = LocalDriver::new(mk(&[
        ("root_dir", dir.path().to_str().expect("utf8")),
        ("url_prefix", "/i"),
    ]))
    .expect("local");
    drv.put(
        "nested/secret.bin",
        Bytes::from_static(b"hi"),
        "application/octet-stream",
    )
    .await
    .expect("put");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join("nested/secret.bin"))
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "expected 0600 mode, got {mode:o}");
    }
}
