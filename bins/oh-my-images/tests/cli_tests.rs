#![expect(clippy::unwrap_used)]

use std::net::SocketAddr;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use clap::Parser;
use oh_my_images::{
    CheckInvariantsArgs, Cli, Commands, HealthcheckArgs, ResetPasswordArgs, TieringAction,
    format_version_banner, normalize_listen_addr, parse_duration_str, resolve_healthcheck_url,
    run_check_invariants, run_cli, run_healthcheck, run_reset_password,
};
use omi_core::crypto::{self, Cipher};
use omi_core::db::{
    DbExt, MigrateOptions, SeedParams, migrate, seed_initial_data, with_isolated_test_db,
};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

async fn spawn_health_server(status: StatusCode) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let app = Router::new().route("/healthz", get(move || async move { status }));
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .ok();
    });
    (addr, task)
}

#[test]
fn cli_parses_all_12_subcommands_and_legacy_media_noops() {
    type Case = (&'static [&'static str], fn(&Commands) -> bool);
    let cases: &[Case] = &[
        (
            &[
                "oh-my-images",
                "serve",
                "--addr",
                ":9090",
                "--data-dir",
                "/tmp/data",
                "--web-dir",
                "/tmp/web",
                "--max-pixels",
                "50000000",
                "--media-concurrency",
                "4",
                "--media-bin",
                "/deprecated/bin",
                "--media-socket",
                "/deprecated/m.sock",
                "--media-endpoint",
                "http://deprecated:9000",
            ],
            |c| matches!(c, Commands::Serve(_)),
        ),
        (
            &[
                "oh-my-images",
                "api",
                "--media-bin=/old/bin",
                "--media-socket=/old/sock",
                "--media-endpoint=http://old:1234",
            ],
            |c| matches!(c, Commands::Api(_)),
        ),
        (
            &[
                "oh-my-images",
                "worker",
                "--media-bin",
                "/old/bin",
                "--media-socket",
                "/old/sock",
                "--media-endpoint",
                "http://old",
            ],
            |c| matches!(c, Commands::Worker(_)),
        ),
        (
            &[
                "oh-my-images",
                "migrate",
                "--ducklake=false",
                "--lakehouse-path=/tmp/lh",
            ],
            |c| matches!(c, Commands::Migrate { .. }),
        ),
        (&["oh-my-images", "tiering", "run", "--table=orders"], |c| {
            matches!(
                c,
                Commands::Tiering {
                    action: Some(TieringAction::Run { .. }),
                    ..
                }
            )
        }),
        (
            &["oh-my-images", "tiering", "partitions", "--months-ahead=4"],
            |c| {
                matches!(
                    c,
                    Commands::Tiering {
                        action: Some(TieringAction::Partitions {
                            months_ahead: 4,
                            ..
                        }),
                        ..
                    }
                )
            },
        ),
        (&["oh-my-images", "tiering"], |c| {
            matches!(c, Commands::Tiering { .. })
        }),
        (&["oh-my-images", "rehandle", "--all"], |c| {
            matches!(c, Commands::Rehandle { .. })
        }),
        (
            &["oh-my-images", "rehandle", "--all", "--batch-id", "b-42"],
            |c| {
                matches!(
                    c,
                    Commands::Rehandle {
                        all: true,
                        batch_id: Some(b),
                        ..
                    } if b == "b-42"
                )
            },
        ),
        (
            &["oh-my-images", "clean-orphans", "--older-than=15m"],
            |c| matches!(c, Commands::CleanOrphans { .. }),
        ),
        (
            &[
                "oh-my-images",
                "check-invariants",
                "--json=false",
                "--dsn=postgres://localhost/test",
            ],
            |c| matches!(c, Commands::CheckInvariants(_)),
        ),
        (
            &[
                "oh-my-images",
                "healthcheck",
                "--url=http://127.0.0.1:8080/healthz",
                "--timeout=5s",
            ],
            |c| matches!(c, Commands::Healthcheck(_)),
        ),
        (
            &[
                "oh-my-images",
                "reset-password",
                "--username=admin",
                "--password=NewPassword!123",
            ],
            |c| matches!(c, Commands::ResetPassword(_)),
        ),
        (&["oh-my-images", "install-token"], |c| {
            matches!(c, Commands::InstallToken { data_dir: None })
        }),
        (
            &[
                "oh-my-images",
                "install-token",
                "--data-dir=/tmp/data",
                "--env-file=/tmp/.env",
            ],
            |c| {
                matches!(
                    c,
                    Commands::InstallToken {
                        data_dir: Some(d)
                    } if d == "/tmp/data"
                )
            },
        ),
        (&["oh-my-images", "version"], |c| {
            matches!(c, Commands::Version)
        }),
    ];
    for (argv, pred) in cases {
        assert!(
            pred(&Cli::try_parse_from(*argv).unwrap().command),
            "argv={argv:?}"
        );
    }
    assert!(format_version_banner().contains("oh-my-images"));
    assert_eq!(normalize_listen_addr(":8080"), "0.0.0.0:8080");
    assert_eq!(
        (
            parse_duration_str("10m").unwrap().as_secs(),
            parse_duration_str("3s").unwrap().as_secs()
        ),
        (600, 3)
    );
    assert_eq!(
        resolve_healthcheck_url("http://127.0.0.1:9999/healthz"),
        "http://127.0.0.1:9999/healthz"
    );
}

#[tokio::test]
async fn cli_install_token_reads_trims_and_rejects_missing_empty_or_installed() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let env_file = tmp.path().join(".env");
    std::fs::write(&env_file, format!("OMI_DATA_DIR={}\n", data_dir.display())).unwrap();
    let data_s = data_dir.to_string_lossy().into_owned();
    let env_s = env_file.to_string_lossy().into_owned();

    // Missing install.token -> error.
    let missing = run_cli(Cli {
        env_file: Some(env_s.clone()),
        command: Commands::InstallToken {
            data_dir: Some(data_s.clone()),
        },
    })
    .await;
    assert!(missing.is_err(), "expected error for missing install.token");

    // Empty/whitespace install.token -> error.
    let tok_path = data_dir.join("install.token");
    std::fs::write(&tok_path, "   \n\t  ").unwrap();
    let empty = run_cli(Cli {
        env_file: Some(env_s.clone()),
        command: Commands::InstallToken {
            data_dir: Some(data_s.clone()),
        },
    })
    .await;
    assert!(empty.is_err(), "expected error for blank install.token");

    // Valid token -> trimmed stdout via both subprocess and OMI_DATA_DIR fallback.
    std::fs::write(&tok_path, "  omi-secret-token-42 \n").unwrap();
    let bin = env!("CARGO_BIN_EXE_oh-my-images");
    let (d_arg, e_arg) = (data_s.clone(), env_s.clone());
    let out = tokio::task::spawn_blocking(move || {
        std::process::Command::new(bin)
            .args(["install-token", "--data-dir", &d_arg, "--env-file", &e_arg])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "omi-secret-token-42\n"
    );

    let e_arg = env_s.clone();
    let out_env = tokio::task::spawn_blocking(move || {
        std::process::Command::new(bin)
            .env_remove("OMI_DATA_DIR")
            .args(["install-token", "--env-file", &e_arg])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        out_env.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_env.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out_env.stdout),
        "omi-secret-token-42\n"
    );

    // Once install.lock exists, install-token MUST fail.
    std::fs::write(data_dir.join("install.lock"), "installed\n").unwrap();
    let locked = run_cli(Cli {
        env_file: Some(env_s),
        command: Commands::InstallToken {
            data_dir: Some(data_s),
        },
    })
    .await
    .expect_err("expected error when install.lock exists");
    assert!(locked.contains("install.lock"), "unexpected err: {locked}");
}

#[tokio::test]
async fn healthcheck_check_invariants_and_reset_password_cli() {
    let ((ok_addr, ok_task), (bad_addr, bad_task)) = (
        spawn_health_server(StatusCode::OK).await,
        spawn_health_server(StatusCode::SERVICE_UNAVAILABLE).await,
    );
    let e_ok = run_healthcheck(HealthcheckArgs {
        url: format!("http://{ok_addr}/healthz"),
        timeout: "3s".into(),
    })
    .await;
    let bin = env!("CARGO_BIN_EXE_oh-my-images");
    let ok_port = ok_addr.port().to_string();
    let hc_out = tokio::task::spawn_blocking(move || {
        std::process::Command::new(bin)
            .env("OMI_PORT", ok_port)
            .args(["healthcheck", "--timeout=3s"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        hc_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&hc_out.stderr)
    );

    let ver_out = tokio::task::spawn_blocking(move || {
        std::process::Command::new(bin)
            .arg("version")
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        ver_out.status.success()
            && String::from_utf8_lossy(&ver_out.stdout).contains("oh-my-images")
    );

    let e_bad = run_healthcheck(HealthcheckArgs {
        url: format!("http://{bad_addr}/healthz"),
        timeout: "3s".into(),
    })
    .await;
    ok_task.abort();
    bad_task.abort();
    assert!(e_ok.is_ok(), "{e_ok:?}");
    assert!(e_bad.expect_err("expected 503").contains("503"));

    with_isolated_test_db("cli_inv", |pool, dsn| async move {
        let migrated = pool.q_opt_val::<Option<String>>("SELECT to_regclass('omi_meta.schema_migrations')::text", &[]).await.ok().flatten().flatten().is_some();
        if !migrated {
            migrate(&pool, MigrateOptions { enable_ducklake: true, lakehouse_path: "/var/lib/lakehouse".into(), progress_fn: None }).await.unwrap();
        }
        let cipher = Cipher::from_hex(&crypto::generate_key_hex().unwrap()).unwrap();
        let tmp_dir = tempfile::tempdir().unwrap();
        seed_initial_data(&pool, &cipher, SeedParams {
            site_title: "CLI Test".into(), data_dir: tmp_dir.path().to_string_lossy().into_owned(),
            admin_username: "cliadmin".into(), admin_email: "cliadmin@example.com".into(), admin_password: "OldPassword!123".into(), ..Default::default()
        }).await.unwrap();

        let env_file = tmp_dir.path().join(".env");
        std::fs::write(&env_file, format!("DATABASE_URL={dsn}\n")).unwrap();
        let env_path = env_file.to_string_lossy().into_owned();

        let uid: uuid::Uuid = pool.q_val("SELECT id FROM users WHERE username = 'cliadmin'", &[]).await.unwrap();
        pool.q_exec("INSERT INTO personal_access_tokens (user_id, name, token_hash, abilities) VALUES ($1, 'cli-pat', repeat('a', 64), '[\"photos:read\"]'::jsonb)", &[&uid]).await.unwrap();
        let ver_before: i64 = pool.q_val("SELECT session_version FROM users WHERE id = $1", &[&uid]).await.unwrap();

        run_reset_password(ResetPasswordArgs { username: "cliadmin".into(), email: String::new(), password: "NewPassword!456".into() }, Some(&env_path)).await.unwrap();
        assert_eq!(pool.q_val::<i64>("SELECT session_version FROM users WHERE id = $1", &[&uid]).await.unwrap(), ver_before + 1);
        assert_eq!(pool.q_val::<i64>("SELECT COUNT(*) FROM personal_access_tokens WHERE user_id = $1", &[&uid]).await.unwrap(), 0);
        assert!(run_check_invariants(CheckInvariantsArgs { dsn: dsn.clone(), json_out: true }, Some(&env_path)).await.is_ok());

        // BE-P0-1 regression: CLI `rehandle` enqueues typed `PhotoRehandleJobPayload`.
        let target_pid = "11111111-1111-1111-1111-111111111111";
        run_cli(Cli {
            env_file: Some(env_path.clone()),
            command: Commands::Rehandle {
                photo_id: target_pid.into(),
                all: false,
                batch_id: None,
            },
        })
        .await
        .unwrap();
        let raw_payload: serde_json::Value = pool
            .q_val(
                "SELECT payload FROM jobs WHERE job_type = 'photo_rehandle' ORDER BY id DESC LIMIT 1",
                &[],
            )
            .await
            .unwrap();
        let decoded: omi_svc_media::PhotoRehandleJobPayload =
            serde_json::from_value(raw_payload).unwrap();
        assert_eq!(
            decoded,
            omi_svc_media::PhotoRehandleJobPayload {
                batch_id: String::new(),
                photo_id: target_pid.into(),
                handle_driver_id: String::new(),
            }
        );

        // Also verify `reset-password --email` path and `rehandle --all` service delegation.
        run_reset_password(
            ResetPasswordArgs {
                username: String::new(),
                email: "CLIADMIN@example.com".into(),
                password: "AnotherPassword!789".into(),
            },
            Some(&env_path),
        )
        .await
        .unwrap();
        assert_eq!(
            pool.q_val::<i64>("SELECT session_version FROM users WHERE id = $1", &[&uid])
                .await
                .unwrap(),
            ver_before + 2
        );

        let sid: uuid::Uuid = pool.q_val("SELECT id FROM storages LIMIT 1", &[]).await.unwrap();
        let gid: uuid::Uuid = pool.q_val("SELECT id FROM groups WHERE is_default = true LIMIT 1", &[]).await.unwrap();
        let bid: uuid::Uuid = pool
            .q_val(
                "INSERT INTO file_blobs (storage_id, sha256, md5, object_key, size_bytes, mime_type, ext, ref_count, status) \
                 VALUES ($1, repeat('c', 64), repeat('d', 32), 'cli/rehandle.png', 100, 'image/png', 'png', 2, 'active') RETURNING id",
                &[&sid],
            )
            .await
            .unwrap();
        pool.q_exec(
            "INSERT INTO photo_routes (short_key, blob_id, user_id, group_id, visibility, scan_status, detail_tier, is_deleted) \
             VALUES ('cli_a1', $1, $2, $3, 'public', 'passed', 'hot', false), \
                    ('cli_a2', $1, $2, $3, 'public', 'passed', 'hot', false), \
                    ('cli_del', $1, $2, $3, 'public', 'passed', 'hot', true)",
            &[&bid, &uid, &gid],
        )
        .await
        .unwrap();
        for _ in 0..2 {
            run_cli(Cli {
                env_file: Some(env_path.clone()),
                command: Commands::Rehandle {
                    photo_id: String::new(),
                    all: true,
                    batch_id: Some("cli-all".into()),
                },
            })
            .await
            .unwrap();
        }
        assert_eq!(
            pool.q_val::<i64>(
                "SELECT COUNT(*) FROM jobs WHERE job_type = 'photo_rehandle' AND payload->>'batch_id' = 'cli-all'",
                &[],
            )
            .await
            .unwrap(),
            2
        );

        pool.q_exec("CREATE TABLE photo_details_hot_2020_01 (LIKE photo_details_hot)", &[]).await.unwrap();
        assert!(run_check_invariants(CheckInvariantsArgs { dsn, json_out: false }, Some(&env_path)).await.is_err());
    }).await;
}
