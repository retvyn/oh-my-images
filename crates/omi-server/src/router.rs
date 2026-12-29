use std::sync::Arc;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{HeaderName, Method, StatusCode, header};
use axum::middleware as axum_mw;
use axum::routing::{MethodRouter, any, delete, get, head, options, patch, post, put};
use omi_core::config::EnvConfig;
use omi_svc_admin::MAX_THEME_ZIP_TOTAL_BYTES;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{NotForContentType, Predicate as _, SizeAbove};
use tower_http::cors::{Any, CorsLayer};
use tracing::info;

use crate::handler::{
    admin, ai, album, auth, billing, delivery, extensions, mcp, openapi, photo, share_explore,
    system, upload,
};
use crate::middleware::{
    AdminPermRule, AuthRule, HDR_CSRF_TOKEN, HDR_IDEMPOTENCY_KEY, HDR_IDEMPOTENT_REPLAYED,
    HDR_IMPERSONATE_TOKEN, HDR_INSTALL_TOKEN, HDR_REQUEST_ID, HDR_TRACE_PARENT, HDR_UNLOCK_TOKEN,
    TrustedProxies, admin_permission_middleware, auth_guard_middleware, edge_middleware,
    install_guard_middleware, json_error_response, metrics_handler, optional_auth_middleware,
    panic_to_json_response, require_idempotency_key_middleware,
    validate_optional_idempotency_key_middleware,
};
use crate::state::AppState;
use crate::webdist::{
    WebAssetSource, resolve_web_assets, serve_spa_request, serve_spa_with_meta, serve_theme_init_js,
};

pub(crate) const MULTIPART_FRAMING_SLACK: usize = 256 << 10;
const THEME_IMPORT_BODY_LIMIT: usize =
    (MAX_THEME_ZIP_TOTAL_BYTES as usize).saturating_add(MULTIPART_FRAMING_SLACK);

#[derive(Clone)]
pub struct RouterOptions {
    pub env_config: Option<EnvConfig>,
    pub state: Arc<AppState>,
}

type AppRouter = Router<Arc<AppState>>;

fn guard(r: AppRouter, rule: AuthRule) -> AppRouter {
    r.route_layer(axum_mw::from_fn_with_state(rule, auth_guard_middleware))
}

fn with_ability(ability: &'static str, r: AppRouter) -> AppRouter {
    guard(r, AuthRule::Ability(ability))
}

fn with_pat_ability(ability: &'static str, r: AppRouter) -> AppRouter {
    guard(r, AuthRule::PatAbilityIfAuth(ability))
}

fn require_idem(r: AppRouter) -> AppRouter {
    r.route_layer(axum_mw::from_fn(require_idempotency_key_middleware))
}

fn with_admin_perm(state: &Arc<AppState>, rule: AdminPermRule, r: AppRouter) -> AppRouter {
    r.route_layer(axum_mw::from_fn_with_state(
        (Arc::clone(state), rule),
        admin_permission_middleware,
    ))
}

fn build_user_router(upload_body_limit: usize) -> AppRouter {
    let cookie_only = guard(
        Router::new()
            .route(
                "/profile",
                post(auth::update_profile).put(auth::update_profile),
            )
            .route("/password", put(auth::change_password))
            .route("/bind-email", post(auth::bind_email))
            .route("/bind-phone", post(auth::bind_phone))
            .route("/tokens", get(auth::list_tokens).post(auth::create_token))
            .route("/tokens/{id}", delete(auth::delete_token))
            // Account Security (TOTP, Passkeys, Login Logs, Cooling-off Deletion)
            .route("/security/totp", get(extensions::totp_status))
            .route("/security/totp/start", post(extensions::totp_start))
            .route("/security/totp/verify", post(extensions::totp_verify))
            .route("/security/totp/disable", post(extensions::totp_disable))
            .route("/security/passkeys", get(extensions::passkey_list))
            .route(
                "/security/passkeys/register/start",
                post(extensions::passkey_register_start),
            )
            .route(
                "/security/passkeys/register/finish",
                post(extensions::passkey_register_finish),
            )
            .route(
                "/security/passkeys/{id}",
                delete(extensions::passkey_delete),
            )
            .route("/security/login-logs", get(extensions::login_logs))
            .route(
                "/security/deletion",
                get(extensions::deletion_status)
                    .post(extensions::deletion_request)
                    .delete(extensions::deletion_cancel),
            )
            // User Preferences, Webhooks, Client Config Export, Self-Exports, Redeem, Referrals, Agreements, Impersonation Exit
            .route(
                "/preferences",
                get(extensions::get_preferences).put(extensions::update_preferences),
            )
            .route(
                "/webhooks",
                get(extensions::list_webhooks).post(extensions::create_webhook),
            )
            .route(
                "/webhooks/{id}",
                put(extensions::update_webhook).delete(extensions::delete_webhook),
            )
            .route(
                "/webhooks/{id}/rotate",
                post(extensions::rotate_webhook_secret),
            )
            .route("/webhooks/{id}/test", post(extensions::test_webhook))
            .route(
                "/webhooks/{id}/deliveries",
                get(extensions::list_webhook_deliveries),
            )
            .route(
                "/client-configs/{client}",
                post(extensions::export_client_config),
            )
            .route(
                "/exports",
                get(extensions::list_user_exports).post(extensions::create_user_export),
            )
            .route("/exports/{id}", get(extensions::get_user_export))
            .route(
                "/exports/{id}/volumes/{vol}",
                get(extensions::download_user_export_volume),
            )
            .route("/redeem", post(extensions::redeem_code))
            .route("/referrals", get(extensions::get_user_referrals))
            .route(
                "/agreements/{id}/accept",
                post(extensions::accept_agreement),
            )
            .route(
                "/impersonation/end",
                post(extensions::admin_end_impersonation),
            )
            .route("/orders/preview", post(billing::preview_order))
            .route("/orders/{trade_no}/cancel", put(billing::cancel_order))
            .merge(require_idem(
                Router::new()
                    .route("/orders", post(billing::create_order))
                    .route("/orders/{trade_no}/pay", post(billing::initiate_payment)),
            )),
        AuthRule::CookieSession,
    );

    let ai_router = Router::new()
        .merge(with_ability(
            "ai:read",
            Router::new()
                .route("/drivers", get(ai::list_drivers))
                .route("/tasks", get(ai::list_tasks))
                .route("/tasks/{id}", get(ai::get_task))
                .route("/chat-plans", get(ai::list_chat_plans)),
        ))
        .merge(with_ability(
            "ai:write",
            Router::new()
                .route("/tags", post(ai::trigger_tags))
                .route("/description", post(ai::trigger_description))
                .route("/enhance", post(ai::trigger_enhance))
                .route("/ocr", post(ai::trigger_ocr))
                .route("/filename", post(ai::trigger_filename))
                .route("/remove-bg", post(ai::trigger_remove_bg))
                .route("/tasks/{id}/accept", post(ai::accept_suggestion))
                .route("/tasks/{id}/dismiss", post(ai::dismiss_suggestion))
                .route("/chat-plans", post(ai::create_chat_plan))
                .route("/chat-plans/{id}/confirm", post(ai::confirm_chat_plan))
                .route("/chat-plans/{id}/cancel", post(ai::cancel_chat_plan))
                .route("/chat-plans/{id}", delete(ai::cancel_chat_plan)),
        ));

    Router::new()
        .merge(with_ability(
            "profile:read",
            Router::new().route("/profile", get(auth::get_profile)),
        ))
        .merge(with_ability(
            "photos:read",
            Router::new()
                .route("/photos", get(photo::list_user_photos))
                .route("/photos/ocr-search", get(photo::ocr_search_photos))
                .route("/photos/rehandle-status", get(photo::user_rehandle_status))
                .route("/handle-drivers", get(photo::list_user_handle_drivers))
                .route("/photos/{id}", get(photo::get_user_photo))
                .route("/photos/{id}/meta", get(photo::get_photo_meta))
                .route("/photos/{id}/similar", get(photo::get_photo_similar))
                .route("/photos/{id}/stats", get(photo::get_photo_stats))
                .route("/trash", get(photo::list_user_trash))
                .route("/trash/{id}/preview", get(photo::preview_user_trash)),
        ))
        .merge(with_ability(
            "photos:write",
            Router::new()
                .route("/photos/visibility", post(photo::batch_update_visibility))
                .route("/photos/rehandle", post(photo::user_rehandle_start))
                .route("/photos/{id}", put(photo::update_user_photo))
                .route(
                    "/photos/{id}/replacement",
                    put(photo::replace_user_photo)
                        .post(photo::replace_user_photo)
                        .layer(DefaultBodyLimit::max(upload_body_limit)),
                )
                .route("/trash/restore", post(photo::restore_user_trash))
                .route(
                    "/photos/{id}/tags",
                    post(photo::add_photo_tags).delete(photo::remove_photo_tag_query),
                )
                .route(
                    "/photos/{id}/tags/{tag}",
                    delete(photo::remove_photo_tag_path),
                ),
        ))
        .merge(with_ability(
            "photos:delete",
            Router::new()
                .route("/photos", delete(photo::delete_user_photos_batch))
                .route("/photos/{id}", delete(photo::delete_user_photo_single))
                .route("/trash/purge", post(photo::purge_user_trash))
                .route("/trash/empty", delete(photo::empty_user_trash)),
        ))
        .merge(with_ability(
            "albums:read",
            Router::new()
                .route("/albums", get(album::list_user_albums))
                .route("/albums/{id}", get(album::get_user_album))
                .route("/albums/{id}/smart", get(album::get_smart_album_photos)),
        ))
        .merge(with_ability(
            "albums:write",
            Router::new()
                .route("/albums", post(album::create_album))
                .route("/albums/smart", post(album::upsert_smart_album))
                .route("/albums/{id}", put(album::update_user_album))
                .route("/albums/{id}/order", put(album::update_album_order))
                .route(
                    "/albums/{id}/password",
                    put(album::set_album_password).delete(album::clear_album_password),
                )
                .route(
                    "/albums/{id}/photos",
                    post(album::add_album_photos).delete(album::remove_album_photos),
                ),
        ))
        .merge(with_ability(
            "albums:delete",
            Router::new().route("/albums/{id}", delete(album::delete_user_album)),
        ))
        .merge(with_ability(
            "shares:read",
            Router::new()
                .route("/shares", get(share_explore::list_user_shares))
                .route("/shares/{id}", get(share_explore::get_user_share)),
        ))
        .merge(with_ability(
            "shares:write",
            Router::new()
                .route("/shares", post(share_explore::create_user_share))
                .route("/shares/{id}", put(share_explore::update_user_share)),
        ))
        .merge(with_ability(
            "shares:delete",
            Router::new().route("/shares/{id}", delete(share_explore::delete_user_share)),
        ))
        .merge(with_ability(
            "orders:read",
            Router::new()
                .route("/subscriptions", get(billing::list_user_subscriptions))
                .route("/orders", get(billing::list_user_orders))
                .route("/orders/{trade_no}", get(billing::get_user_order)),
        ))
        .merge(with_ability(
            "tickets:read",
            Router::new()
                .route("/tickets", get(billing::list_user_tickets))
                .route("/tickets/{issue_no}", get(billing::get_user_ticket)),
        ))
        .merge(with_ability(
            "tickets:write",
            Router::new()
                .route("/tickets", post(billing::create_ticket))
                .route(
                    "/tickets/{issue_no}/reply",
                    post(billing::reply_user_ticket),
                )
                .route("/tickets/{issue_no}/close", put(billing::close_user_ticket)),
        ))
        .merge(with_ability(
            "notifications:read",
            Router::new().route("/notifications", get(billing::list_notifications)),
        ))
        .merge(with_ability(
            "notifications:write",
            Router::new()
                .route(
                    "/notifications/read",
                    put(billing::mark_all_notifications_read),
                )
                .route(
                    "/notifications/{id}/read",
                    put(billing::mark_notification_read),
                ),
        ))
        .merge(cookie_only)
        .nest("/ai", ai_router)
}

fn build_admin_router(state: Arc<AppState>) -> AppRouter {
    let p = |rule: AdminPermRule, r: AppRouter| with_admin_perm(&state, rule, r);

    let protected = guard(
        Router::new()
            // 1. Overview & Audit
            .merge(p(
                AdminPermRule::all(&["dashboard:read"]),
                Router::new()
                    .route("/dashboard/overview", get(admin::dashboard_overview))
                    .route("/system/health", get(admin::system_health)),
            ))
            // Shared active-admin utilities (any admin with >=1 permission; per-resource checks run inside handlers)
            .merge(p(
                AdminPermRule::any_granted(),
                Router::new()
                    .route("/notifications", get(billing::list_notifications))
                    .route(
                        "/notifications/read",
                        put(billing::mark_all_notifications_read),
                    )
                    .route(
                        "/notifications/{id}/read",
                        put(billing::mark_notification_read),
                    )
                    .route(
                        "/saved-views",
                        get(extensions::admin_list_saved_views)
                            .post(extensions::admin_create_saved_view),
                    )
                    .route(
                        "/saved-views/{id}",
                        delete(extensions::admin_delete_saved_view),
                    )
                    .route(
                        "/exports",
                        get(admin::list_admin_exports).post(admin::create_admin_export),
                    )
                    .route("/exports/{id}/download", get(admin::download_admin_export)),
            ))
            // 2. Content & Moderation
            .merge(p(
                AdminPermRule::rwd(
                    &["photos:read", "photos:write", "photos:delete"],
                    &["photos:write"],
                    &["photos:delete"],
                ),
                Router::new()
                    .route(
                        "/photos",
                        get(admin::list_photos).delete(admin::delete_photos_batch),
                    )
                    .route("/photos/rehandle", post(admin::admin_rehandle_start))
                    .route("/photos/rehandle-status", get(admin::admin_rehandle_status))
                    .route(
                        "/photos/{id}",
                        put(admin::update_photo).delete(admin::delete_photo_single),
                    )
                    .route(
                        "/photo-exports",
                        get(admin::list_photo_exports).post(admin::create_photo_export),
                    )
                    .route(
                        "/photo-exports/{id}",
                        get(admin::get_photo_export).delete(admin::delete_photo_export),
                    )
                    .route("/photo-exports/{id}/retry", post(admin::retry_photo_export))
                    .route(
                        "/photo-exports/{id}/download",
                        get(admin::download_photo_export),
                    ),
            ))
            .merge(p(
                AdminPermRule::rw(&["albums:read", "albums:manage"], &["albums:manage"]),
                Router::new()
                    .route("/albums", get(admin::list_albums))
                    .route(
                        "/albums/{id}",
                        put(admin::update_album).delete(admin::delete_album),
                    ),
            ))
            .merge(p(
                AdminPermRule::rw(&["shares:read", "shares:manage"], &["shares:manage"]),
                Router::new()
                    .route("/shares", get(admin::list_shares))
                    .route("/shares/{id}", delete(admin::delete_share)),
            ))
            .merge(p(
                AdminPermRule::all(&["violations:manage"]),
                Router::new()
                    .route("/violations", get(admin::list_violations))
                    .route("/violations/{id}/preview", get(admin::preview_violation))
                    .route("/violations/{id}/confirm", post(admin::confirm_violation))
                    .route("/violations/{id}/restore", post(admin::restore_violation))
                    .route("/violations/{id}", delete(admin::delete_violation)),
            ))
            .merge(p(
                AdminPermRule::all(&["blocked_hashes:manage"]),
                Router::new()
                    .route(
                        "/blocked-hashes",
                        get(extensions::admin_list_blocked_hashes)
                            .post(extensions::admin_ban_photo_hash),
                    )
                    .route(
                        "/blocked-hashes/{id}",
                        delete(extensions::admin_delete_blocked_hash),
                    ),
            ))
            .merge(p(
                AdminPermRule::all(&["reports:manage"]),
                Router::new()
                    .route("/reports", get(admin::list_reports))
                    .route(
                        "/reports/{id}",
                        put(admin::update_report).delete(admin::delete_report),
                    ),
            ))
            // 3. Users, Groups & RBAC
            .merge(p(
                AdminPermRule::rw(&["users:read", "users:manage"], &["users:manage"]),
                Router::new()
                    .route("/users", get(admin::list_users).post(admin::create_user))
                    .route(
                        "/users/{id}",
                        get(admin::get_user)
                            .put(admin::update_user)
                            .delete(admin::delete_user),
                    )
                    .route("/users/{id}/photos", delete(admin::delete_user_photos))
                    .merge(require_idem(Router::new().route(
                        "/users/{id}/capacity-grants",
                        post(admin::grant_user_capacity),
                    ))),
            ))
            .merge(p(
                AdminPermRule::rw(
                    &[
                        "groups:manage",
                        "users:read",
                        "users:manage",
                        "plans:manage",
                        "coupons:manage",
                        "settings:manage",
                    ],
                    &["groups:manage"],
                ),
                Router::new()
                    .route("/groups", get(admin::list_groups).post(admin::create_group))
                    .route(
                        "/groups/{id}",
                        get(admin::get_group)
                            .put(admin::update_group)
                            .delete(admin::delete_group),
                    )
                    .route(
                        "/groups/{id}/domains",
                        put(extensions::admin_sync_group_domains),
                    ),
            ))
            .merge(p(
                AdminPermRule::rw(&["roles:manage", "users:manage"], &["roles:manage"]),
                Router::new()
                    .route(
                        "/roles",
                        get(extensions::admin_list_roles).post(extensions::admin_create_role),
                    )
                    .route(
                        "/roles/{id}",
                        put(extensions::admin_update_role).delete(extensions::admin_delete_role),
                    )
                    .route(
                        "/users/{id}/roles",
                        get(extensions::admin_get_user_roles)
                            .put(extensions::admin_assign_user_roles),
                    ),
            ))
            .merge(p(
                AdminPermRule::rw(&["users:impersonate", "audit:read"], &["users:impersonate"]),
                Router::new().route(
                    "/impersonations",
                    get(extensions::admin_list_impersonations)
                        .post(extensions::admin_start_impersonation),
                ),
            ))
            // 4. Commerce & Support
            .merge(p(
                AdminPermRule::all(&["plans:manage"]),
                Router::new()
                    .route("/plans", get(admin::list_plans).post(admin::create_plan))
                    .route(
                        "/plans/{id}",
                        get(admin::get_plan)
                            .put(admin::update_plan)
                            .delete(admin::delete_plan),
                    ),
            ))
            .merge(p(
                AdminPermRule::all(&["coupons:manage"]),
                Router::new()
                    .route(
                        "/coupons",
                        get(admin::list_coupons).post(admin::create_coupon),
                    )
                    .route(
                        "/coupons/{id}",
                        get(admin::get_coupon)
                            .put(admin::update_coupon)
                            .delete(admin::delete_coupon),
                    )
                    .route(
                        "/redeem-codes",
                        get(extensions::admin_list_redeem_codes)
                            .post(extensions::admin_create_redeem_code),
                    )
                    .route(
                        "/redeem-codes/{id}",
                        delete(extensions::admin_delete_redeem_code),
                    ),
            ))
            .merge(p(
                AdminPermRule::all(&["orders:manage"]),
                Router::new()
                    .route("/orders", get(admin::list_orders))
                    .route(
                        "/orders/{id}",
                        get(admin::get_order).put(admin::update_order),
                    )
                    .route("/orders/{id}/refunds", get(admin::list_order_refunds))
                    .merge(require_idem(
                        Router::new().route("/orders/{id}/refund", post(admin::refund_order)),
                    )),
            ))
            .merge(p(
                AdminPermRule::all(&["referrals:manage"]),
                Router::new().route("/referrals", get(extensions::admin_list_referrals)),
            ))
            .merge(p(
                AdminPermRule::all(&["tickets:manage"]),
                Router::new()
                    .route("/tickets", get(admin::list_tickets))
                    .route("/tickets/{id}", get(admin::get_ticket))
                    .route("/tickets/{id}/reply", post(admin::reply_ticket))
                    .route("/tickets/{id}/close", put(admin::close_ticket)),
            ))
            // 5. Appearance & Operations
            .merge(p(
                AdminPermRule::all(&["notices:manage"]),
                Router::new()
                    .route(
                        "/notices",
                        get(admin::list_notices).post(admin::create_notice),
                    )
                    .route(
                        "/notices/{id}",
                        get(admin::get_notice)
                            .put(admin::update_notice)
                            .delete(admin::delete_notice),
                    )
                    .route(
                        "/notification-templates",
                        get(extensions::admin_list_notification_templates),
                    )
                    .route(
                        "/notification-templates/{code}",
                        put(extensions::admin_upsert_notification_template),
                    )
                    .route(
                        "/notifications/broadcast",
                        post(extensions::admin_broadcast_notification),
                    ),
            ))
            .merge(p(
                AdminPermRule::all(&["pages:manage", "appearance:manage"]),
                Router::new()
                    .route("/pages", get(admin::list_pages).post(admin::create_page))
                    .route(
                        "/pages/{id}",
                        get(admin::get_page)
                            .put(admin::update_page)
                            .delete(admin::delete_page),
                    )
                    .route(
                        "/agreements",
                        get(extensions::admin_list_agreements)
                            .post(extensions::admin_publish_agreement),
                    ),
            ))
            .merge(p(
                AdminPermRule::all(&["appearance:manage"]),
                Router::new()
                    .route(
                        "/appearance",
                        get(extensions::admin_get_appearance)
                            .put(extensions::admin_update_appearance),
                    )
                    .route(
                        "/appearance/reset",
                        post(extensions::admin_reset_appearance),
                    )
                    .route(
                        "/appearance/templates",
                        get(extensions::admin_list_templates),
                    )
                    .route(
                        "/layouts",
                        get(extensions::admin_list_layouts).post(extensions::admin_create_layout),
                    )
                    .route(
                        "/layouts/{slug}",
                        get(extensions::admin_get_layout)
                            .put(extensions::admin_save_layout_draft)
                            .delete(extensions::admin_delete_layout),
                    )
                    .route(
                        "/layouts/{slug}/publish",
                        post(extensions::admin_publish_layout),
                    )
                    .route(
                        "/layouts/{slug}/revisions",
                        get(extensions::admin_list_layout_revisions),
                    )
                    .route(
                        "/layouts/{slug}/rollback",
                        post(extensions::admin_rollback_layout),
                    )
                    .route(
                        "/layouts/{slug}/apply-template",
                        post(extensions::admin_apply_template),
                    )
                    .route("/themes", get(admin::list_themes).post(admin::create_theme))
                    .route(
                        "/themes/import",
                        post(admin::import_theme)
                            .layer(DefaultBodyLimit::max(THEME_IMPORT_BODY_LIMIT)),
                    )
                    .route(
                        "/themes/{id}",
                        put(admin::update_theme).delete(admin::delete_theme),
                    )
                    .route("/themes/{id}/activate", post(admin::activate_theme)),
            ))
            .merge(p(
                AdminPermRule::all(&["assets:manage", "appearance:manage"]),
                Router::new()
                    .route(
                        "/site-assets",
                        get(extensions::admin_list_assets)
                            .post(extensions::admin_upload_asset)
                            .layer(DefaultBodyLimit::max(33 << 20)),
                    )
                    .route("/site-assets/{id}", delete(extensions::admin_delete_asset)),
            ))
            .merge(p(
                AdminPermRule::all(&["feedbacks:manage"]),
                Router::new()
                    .route("/feedbacks", get(admin::list_feedbacks))
                    .route(
                        "/feedbacks/{id}",
                        put(admin::update_feedback).delete(admin::delete_feedback),
                    ),
            ))
            // 6. Storage, Drivers & System Operations
            .merge(p(
                AdminPermRule::rw(
                    &[
                        "storages:manage",
                        "groups:manage",
                        "settings:manage",
                        "backups:manage",
                    ],
                    &["storages:manage"],
                ),
                Router::new()
                    .route(
                        "/storages",
                        get(admin::list_storages).post(admin::create_storage),
                    )
                    .route(
                        "/storages/{id}",
                        get(admin::get_storage)
                            .put(admin::update_storage)
                            .delete(admin::delete_storage),
                    )
                    .route("/storages/test", post(admin::test_storage_ad_hoc))
                    .route("/storages/{id}/test", post(admin::test_storage_by_id))
                    .route(
                        "/presets",
                        get(extensions::admin_list_presets).post(extensions::admin_create_preset),
                    )
                    .route(
                        "/presets/{id}",
                        put(extensions::admin_update_preset)
                            .delete(extensions::admin_delete_preset),
                    )
                    .route(
                        "/storage-domains",
                        get(extensions::admin_list_domains).post(extensions::admin_create_domain),
                    )
                    .route(
                        "/storage-domains/{id}",
                        put(extensions::admin_update_domain)
                            .delete(extensions::admin_delete_domain),
                    )
                    .route(
                        "/cdn-refreshes",
                        get(extensions::admin_list_cdn_refreshes)
                            .post(extensions::admin_enqueue_cdn_refresh),
                    )
                    .route(
                        "/cdn-refreshes/process",
                        post(extensions::admin_process_cdn_refreshes),
                    )
                    .route(
                        "/storage-migrations",
                        get(extensions::admin_list_migrations)
                            .post(extensions::admin_create_migration),
                    )
                    .route(
                        "/storage-migrations/{id}/status",
                        put(extensions::admin_set_migration_status),
                    )
                    .route(
                        "/storage-migrations/{id}/step",
                        post(extensions::admin_step_migration),
                    )
                    .route("/placeholders", get(extensions::admin_list_placeholders))
                    .route(
                        "/placeholders/{kind}",
                        put(extensions::admin_set_placeholder)
                            .delete(extensions::admin_delete_placeholder)
                            .layer(DefaultBodyLimit::max(3 << 20)),
                    ),
            ))
            .merge(p(
                AdminPermRule::rw(&["drivers:manage", "groups:manage"], &["drivers:manage"]),
                Router::new()
                    .route(
                        "/drivers",
                        get(admin::list_drivers).post(admin::create_driver),
                    )
                    .route(
                        "/drivers/{id}",
                        get(admin::get_driver)
                            .put(admin::update_driver)
                            .delete(admin::delete_driver),
                    )
                    .route("/drivers/oauth/discover", post(admin::oauth_discover))
                    .route("/drivers/{id}/test", post(admin::test_driver)),
            ))
            .merge(p(
                AdminPermRule::rw(
                    &["settings:manage", "security:manage"],
                    &["settings:manage", "appearance:manage", "security:manage"],
                ),
                Router::new().route(
                    "/settings",
                    get(admin::get_settings).put(admin::update_settings),
                ),
            ))
            .merge(p(
                AdminPermRule::all(&["security:manage"]),
                Router::new()
                    .route("/security/hotlink", get(admin::get_hotlink_config))
                    .route(
                        "/security/hotlink/config",
                        put(admin::update_hotlink_config),
                    )
                    .route("/security/hotlink/rules", post(admin::add_hotlink_rule))
                    .route(
                        "/security/hotlink/rules/{id}",
                        patch(admin::update_hotlink_rule).delete(admin::delete_hotlink_rule),
                    )
                    .route(
                        "/security/ip-rules",
                        get(admin::list_ip_rules).post(admin::add_ip_rule),
                    )
                    .route("/security/ip-rules/{id}", delete(admin::delete_ip_rule)),
            ))
            .merge(p(
                AdminPermRule::all(&["tiering:manage"]),
                Router::new()
                    .route("/tiering/watermarks", get(admin::get_tiering_watermarks))
                    .route(
                        "/tiering/watermarks/{table}",
                        put(admin::update_tiering_watermark),
                    )
                    .route("/tiering/run", post(admin::run_tiering)),
            ))
            .merge(p(
                AdminPermRule::all(&["queues:manage"]),
                Router::new()
                    .route("/queues/stats", get(admin::get_queue_stats))
                    .route(
                        "/queues/failed",
                        get(admin::list_failed_jobs).delete(admin::clear_failed_jobs),
                    )
                    .route(
                        "/queues/failed/retry-all",
                        post(admin::retry_all_failed_jobs),
                    )
                    .route("/queues/failed/{id}/retry", post(admin::retry_failed_job))
                    .route("/queues/failed/{id}", delete(admin::delete_failed_job))
                    .route(
                        "/queues/pause",
                        get(extensions::admin_get_queue_pause)
                            .put(extensions::admin_set_queue_pause),
                    ),
            ))
            .merge(p(
                AdminPermRule::all(&["backups:manage"]),
                Router::new()
                    .route(
                        "/backups",
                        get(extensions::admin_list_backups).post(extensions::admin_trigger_backup),
                    )
                    .route(
                        "/ops/reconcile-usage",
                        post(extensions::admin_reconcile_usage),
                    )
                    .route(
                        "/ops/cleanup-over-quota",
                        post(extensions::admin_cleanup_over_quota),
                    )
                    .route(
                        "/ops/collect-metrics",
                        post(extensions::admin_collect_metrics),
                    )
                    .route(
                        "/ops/verify-upgrade",
                        post(extensions::admin_verify_upgrade_manifest),
                    ),
            ))
            .merge(p(
                AdminPermRule::all(&["imports:manage"]),
                Router::new().route(
                    "/migration-imports",
                    get(extensions::admin_list_migration_imports)
                        .post(extensions::admin_create_migration_import),
                ),
            )),
        AuthRule::Admin,
    );

    Router::new()
        .route("/schemas/storages", get(system::storage_schemas))
        .route("/schemas/drivers", get(system::driver_schemas))
        .merge(protected)
}

fn build_v1_router(state: Arc<AppState>, upload_body_limit: usize) -> AppRouter {
    let oauth_router = Router::new()
        .route("/{id}/redirect", get(auth::oauth_redirect))
        .route("/callback", get(auth::oauth_callback))
        .route("/rainbow/callback", get(auth::oauth_callback))
        .route("/complete", post(auth::oauth_complete))
        .merge(guard(
            Router::new()
                .route("/binds", get(auth::oauth_list_binds))
                .route("/{id}/bind", post(auth::oauth_start_bind))
                .route("/{id}/unbind", delete(auth::oauth_unbind)),
            AuthRule::CookieSession,
        ));

    let explore_router = Router::new()
        .route(
            "/photos/popular-tags",
            get(share_explore::explore_popular_tags),
        )
        .route("/authors", get(share_explore::explore_active_authors))
        .route("/photos", get(share_explore::explore_photos))
        .route("/albums", get(share_explore::explore_albums))
        .route("/albums/{id}", get(share_explore::explore_album_detail))
        .route("/albums/{id}/unlock", post(share_explore::unlock_album))
        .route(
            "/users/{username}",
            get(share_explore::explore_user_profile),
        )
        .merge(with_ability(
            "social:write",
            Router::new()
                .route("/photos/{id}/like", post(share_explore::like_photo))
                .route("/photos/{id}/unlike", post(share_explore::unlike_photo))
                .route("/albums/{id}/like", post(share_explore::like_album))
                .route("/albums/{id}/unlike", post(share_explore::unlike_album)),
        ))
        .merge(with_pat_ability(
            "social:write",
            Router::new()
                .route("/photos/{id}/report", post(share_explore::report_photo))
                .route("/albums/{id}/report", post(share_explore::report_album)),
        ))
        .route_layer(axum_mw::from_fn_with_state(
            Arc::clone(&state),
            optional_auth_middleware,
        ));

    let public = Router::new()
        .route("/captcha", get(auth::generate_captcha))
        .route("/visuals/qr.png", get(system::serve_qr_visual))
        .route("/stat", get(system::public_stat_all))
        .route("/stat/{key}", get(system::public_stat_key))
        .route("/notices", get(billing::list_public_notices))
        .route("/pages", get(billing::list_public_pages))
        .route("/pages/{slug}", get(billing::get_public_page))
        .route("/appearance", get(extensions::get_public_appearance))
        .route("/layouts/{slug}", get(extensions::get_public_layout))
        .route(
            "/site-assets/{category}/{filename}",
            get(extensions::serve_site_asset),
        )
        .route(
            "/public/agreements",
            get(extensions::list_public_agreements),
        )
        .route(
            "/public/guest-deletions/{token}",
            get(extensions::guest_delete_info).post(extensions::guest_delete_confirm),
        )
        .route(
            "/auth/passkey/login/start",
            post(extensions::passkey_login_start),
        )
        .route(
            "/auth/passkey/login/finish",
            post(extensions::passkey_login_finish),
        )
        .nest("/explore", explore_router);

    let authed = Router::new()
        .route("/configs", get(system::public_configs))
        .route("/storages", get(system::list_storages))
        .route("/login", post(auth::login))
        .route("/register", post(auth::register))
        .route("/logout", post(auth::logout))
        .route("/mail/send", post(auth::send_mail_code))
        .route("/sms/send", post(auth::send_sms_code))
        .route("/mail/reset-password", post(auth::reset_password_mail))
        .route("/sms/reset-password", post(auth::reset_password_sms))
        .merge(with_pat_ability(
            "photos:upload",
            Router::new()
                .route("/upload/precheck", post(upload::precheck))
                .route(
                    "/upload",
                    post(upload::upload_v1).layer(DefaultBodyLimit::max(upload_body_limit)),
                )
                .route(
                    "/uploads",
                    options(extensions::tus_options).post(extensions::tus_create),
                )
                .route(
                    "/uploads/{id}",
                    head(extensions::tus_head)
                        .patch(extensions::tus_patch)
                        .delete(extensions::tus_delete)
                        .layer(DefaultBodyLimit::max(upload_body_limit)),
                ),
        ))
        .route("/shares/{slug}", get(share_explore::view_share))
        .route("/shares/{slug}/", get(share_explore::view_share))
        .route("/shares/{slug}/unlock", post(share_explore::unlock_share))
        .merge(with_ability(
            "plans:read",
            Router::new().route("/plans", get(billing::list_public_plans)),
        ))
        .merge(with_ability(
            "social:write",
            Router::new()
                .route("/shares/{slug}/like", post(share_explore::like_share))
                .route("/shares/{slug}/unlike", post(share_explore::unlike_share)),
        ))
        .merge(with_pat_ability(
            "social:write",
            Router::new()
                .route("/feedback", post(billing::create_feedback))
                .route("/shares/{slug}/report", post(share_explore::report_share)),
        ))
        .nest("/oauth", oauth_router)
        .nest("/user", build_user_router(upload_body_limit))
        .nest("/admin", build_admin_router(Arc::clone(&state)))
        .route_layer(axum_mw::from_fn(
            validate_optional_idempotency_key_middleware,
        ))
        .route_layer(axum_mw::from_fn_with_state(state, optional_auth_middleware));

    public.merge(authed)
}

fn spa_get(assets: &Arc<WebAssetSource>) -> MethodRouter<Arc<AppState>> {
    let a = Arc::clone(assets);
    get(
        move |axum::extract::State(st): axum::extract::State<Arc<AppState>>, req: Request| {
            let a = Arc::clone(&a);
            async move {
                serve_spa_with_meta(&a, &st, req.method(), req.uri().path(), req.headers()).await
            }
        },
    )
}

fn spa_any(assets: &Arc<WebAssetSource>) -> MethodRouter<Arc<AppState>> {
    let a = Arc::clone(assets);
    any(
        move |axum::extract::State(st): axum::extract::State<Arc<AppState>>, req: Request| {
            let a = Arc::clone(&a);
            async move {
                if *req.method() == Method::GET {
                    serve_spa_with_meta(&a, &st, req.method(), req.uri().path(), req.headers())
                        .await
                } else {
                    serve_spa_request(&a, req.method(), req.uri().path(), req.headers()).await
                }
            }
        },
    )
}

pub fn new_router(opts: RouterOptions) -> Router {
    let state = opts.state;
    let cfg = opts.env_config.unwrap_or_else(|| state.env_config());
    let upload_body_limit = usize::try_from(cfg.max_upload_bytes)
        .unwrap_or(usize::MAX)
        .saturating_add(MULTIPART_FRAMING_SLACK);
    let proxies = TrustedProxies::parse(&cfg.trusted_proxies);
    let web = Arc::new(resolve_web_assets(&cfg.web_dir));
    info!(origin = %web.origin(), "resolved web frontend assets");

    let install = Router::new()
        .route("/status", get(system::install_status))
        .route("/check-db", post(system::install_check_db))
        .route("/execute", post(system::install_execute))
        .route("/", spa_get(&web))
        .route(
            "/{*rest}",
            any(|| async { json_error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "not found") }),
        )
        .route_layer(axum_mw::from_fn_with_state(
            Arc::clone(&state),
            install_guard_middleware,
        ));

    let delivery = Router::new()
        .route(
            "/private/{short_key}",
            get(delivery::deliver_private).head(delivery::deliver_private),
        )
        .route(
            "/{short_key}/{preset}",
            get(delivery::deliver_preset).head(delivery::deliver_preset),
        )
        .route(
            "/{short_key}",
            get(delivery::deliver_public).head(delivery::deliver_public),
        );

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::HEAD,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::ACCEPT,
            HDR_CSRF_TOKEN.clone(),
            HDR_INSTALL_TOKEN.clone(),
            HDR_UNLOCK_TOKEN.clone(),
            HDR_IMPERSONATE_TOKEN.clone(),
            HDR_REQUEST_ID.clone(),
            HDR_TRACE_PARENT.clone(),
            HDR_IDEMPOTENCY_KEY.clone(),
            HeaderName::from_static("tus-resumable"),
            HeaderName::from_static("upload-length"),
            HeaderName::from_static("upload-offset"),
            HeaderName::from_static("upload-metadata"),
        ])
        .expose_headers([
            HDR_IDEMPOTENT_REPLAYED.clone(),
            header::LOCATION,
            HeaderName::from_static("tus-resumable"),
            HeaderName::from_static("tus-version"),
            HeaderName::from_static("tus-extension"),
            HeaderName::from_static("tus-max-size"),
            HeaderName::from_static("upload-offset"),
            HeaderName::from_static("x-guest-delete-token"),
            HeaderName::from_static("x-guest-delete-url"),
            HeaderName::from_static("x-omi-reused"),
            HeaderName::from_static("x-similar-photo-key"),
        ]);

    let compress = CompressionLayer::new().compress_when(
        SizeAbove::new(256)
            .and(NotForContentType::IMAGES)
            .and(NotForContentType::SSE)
            .and(NotForContentType::GRPC)
            .and(NotForContentType::const_new("application/zip"))
            .and(NotForContentType::const_new("application/octet-stream"))
            .and(NotForContentType::const_new("font/woff2")),
    );

    let mcp_router =
        Router::new()
            .route("/", post(mcp::handle_mcp))
            .route_layer(axum_mw::from_fn_with_state(
                Arc::clone(&state),
                optional_auth_middleware,
            ));

    let tus_options_mw = axum_mw::from_fn_with_state(
        Arc::clone(&state),
        |axum::extract::State(st): axum::extract::State<Arc<AppState>>,
         req: Request,
         next: axum_mw::Next| async move {
            let is_tus_opt = *req.method() == Method::OPTIONS
                && req.uri().path() == "/api/v1/uploads"
                && !req
                    .headers()
                    .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
            if is_tus_opt
                && let Some(svc) = st.services()
                && let Ok(mut resp) = extensions::tus_options(crate::handler::Services(svc)).await
            {
                resp.headers_mut().insert(
                    header::ACCESS_CONTROL_ALLOW_ORIGIN,
                    axum::http::HeaderValue::from_static("*"),
                );
                return resp;
            }
            next.run(req).await
        },
    );

    Router::new()
        .route("/healthz", get(system::healthz))
        .route("/readyz", get(system::readyz))
        .route("/livez", get(system::livez))
        .route("/metrics", get(metrics_handler))
        .route("/openapi.json", get(openapi::serve_openapi_json))
        .route("/theme-init.js", get(serve_theme_init_js))
        .route("/themes/{id}/{*path}", get(system::serve_theme_asset))
        .route("/s/{*rest}", spa_get(&web))
        .route(
            "/api/{*rest}",
            any(|| async {
                json_error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "endpoint not found")
            }),
        )
        .route(
            "/api/v1/payments/notify/{driver_id}",
            post(billing::payment_webhook),
        )
        .route(
            "/api/v1/payments/return/{driver_id}",
            get(billing::payment_return),
        )
        .nest("/mcp", mcp_router)
        .nest("/install", install)
        .nest(
            "/api/v1",
            build_v1_router(Arc::clone(&state), upload_body_limit),
        )
        .fallback(spa_any(&web))
        .layer(compress)
        .nest("/i", delivery)
        .layer(cors)
        .layer(tus_options_mw)
        .layer(axum_mw::from_fn_with_state(
            (Arc::clone(&state), proxies),
            edge_middleware,
        ))
        .layer(CatchPanicLayer::custom(panic_to_json_response))
        .with_state(state)
}
