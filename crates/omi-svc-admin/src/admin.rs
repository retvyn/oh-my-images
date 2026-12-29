use omi_core::db::probe_server;
use omi_core::model::{
    DRIVER_CATEGORY_HANDLE as CAT_HDL, DRIVER_CATEGORY_PAYMENT as CAT_PAY,
    DRIVER_CATEGORY_SCAN as CAT_SCAN, Driver, Group, GroupOptions, PhotoCleaner, ROLE_ADMIN,
    ROLE_USER, Storage, USER_STATUS_ACTIVE, UserCapacityGrant, default_group_options,
    valid_driver_category, valid_storage_provider,
};
use omi_core::policy::DEFAULT_NAMING_RULE;
use omi_core::tiering::{
    ArchiveReport, Archiver, ManagedTable, list_monthly_partitions, lookup_table,
};
use omi_drivers::{mask_driver_options, merge_driver_secrets, validate_driver_config};
use omi_storage::{
    StorageDriver, build_from_map, mask_storage_options, merge_storage_secrets,
    validate_storage_options,
};
use omi_svc_media::factory::{DriverFactory, DriverTestResult, StorageFactory};

use crate::util::*;

impl_opaque_debug!(AdminUserService);
impl_opaque_debug!(AdminGroupService);
impl_opaque_debug!(AdminStorageService);
impl_opaque_debug!(AdminDriverService);
impl_opaque_debug!(AdminQueueService);
impl_opaque_debug!(AdminTieringService);

type GrpItem = AdminGroupListItem;
type StItem = AdminStorageListItem;
type WmDto = TieringWatermarkDTO;
type PartDto = PartitionInfoDTO;
pub type AuthInvalidateHook = Arc<dyn Fn(&str) + Send + Sync>;

fn merge_opts(c: &Cipher, e: &[u8], inc: Option<&JMap>, f: fn(&JMap, &JMap) -> JMap) -> JMap {
    let ex: JMap = c.decrypt_json(e).unwrap_or_default();
    match inc {
        Some(m) => f(&ex, m),
        None => ex,
    }
}
async fn notify_st(st: &OptSt, k: &str) {
    if let Some(s) = st {
        s.notify(k).await;
    }
}

err_fns!(
    dup_user_group => AppError::conflict("DUPLICATE_USER_GROUP", "user already belongs to this group"),
    dup_default_driver => AppError::conflict("DUPLICATE_DEFAULT_DRIVER", "default driver already exists for this category"),
);

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AdminUserCreateInput {
    pub username: String,
    pub email: String,
    pub phone: String,
    pub password: String,
    pub role: String,
    pub nickname: String,
    pub group_id: String,
    pub status: Option<i16>,
    pub base_capacity: Option<i64>,
}

impl std::fmt::Debug for AdminUserCreateInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminUserCreateInput")
            .field("username", &self.username)
            .field("email", &self.email)
            .field("phone", &self.phone)
            .field("password", &redact_secret(&self.password))
            .field("role", &self.role)
            .field("nickname", &self.nickname)
            .field("group_id", &self.group_id)
            .field("status", &self.status)
            .field("base_capacity", &self.base_capacity)
            .finish()
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AdminUserUpdateInput {
    pub email: Option<String>,
    pub phone: Option<String>,
    pub role: Option<String>,
    pub status: Option<i16>,
    pub nickname: Option<String>,
    pub base_capacity: Option<i64>,
    pub password: Option<String>,
    pub group_id: Option<String>,
    pub add_capacity_bytes: Option<i64>,
}

impl std::fmt::Debug for AdminUserUpdateInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let password = self.password.as_deref().map(redact_secret);
        f.debug_struct("AdminUserUpdateInput")
            .field("email", &self.email)
            .field("phone", &self.phone)
            .field("role", &self.role)
            .field("status", &self.status)
            .field("nickname", &self.nickname)
            .field("base_capacity", &self.base_capacity)
            .field("password", &password)
            .field("group_id", &self.group_id)
            .field("add_capacity_bytes", &self.add_capacity_bytes)
            .finish()
    }
}

pub_dto! {
    #[derive(PartialEq, Eq)] pub struct AdminUserListItem { pub id: String, pub username: String, pub email: Option<String>, pub phone: Option<String>, pub role: String, pub status: i16, pub nickname: String, pub used_capacity: i64, pub base_capacity: i64, pub total_capacity: i64, pub group_id: String, pub group_name: String, pub photo_count: i64, pub last_login_at: Option<Ts>, pub created_at: Ts, pub updated_at: Ts }
    #[derive(Default)] #[serde(default)] pub struct CapacityGrantInput { pub capacity_bytes: i64, pub expires_at: Option<Ts>, pub idempotency_key: Option<String> }
    #[derive(PartialEq, Eq)] pub struct AdminGroupListItem { #[serde(flatten)] pub group: Group, pub user_count: i64 }
    #[derive(Default)] #[serde(default)] pub struct GroupUpsertInput { pub name: String, pub intro: String, pub options: GroupOptions, pub is_default: bool, pub is_guest: bool, pub storage_ids: Option<Vec<String>> }
    #[derive(PartialEq)] pub struct AdminStorageListItem { #[serde(flatten)] pub storage: Storage, pub photo_count: i64, pub used_bytes: i64 }
    #[derive(PartialEq, Eq)] pub struct AvailableStorageItem { pub id: String, pub name: String, pub intro: String, pub prefix: String, pub provider: String, pub enable_thumbnail: bool }
    #[derive(Default)] #[serde(default)] pub struct StorageUpsertInput { pub name: String, pub intro: String, pub prefix: String, pub provider: String, pub options: Option<JMap>, pub naming_rule: String, pub enable_thumbnail: Option<bool>, pub is_enabled: Option<bool> }
    #[derive(PartialEq, Eq)] pub struct StorageTestResult { pub connected: bool, pub provider: String }
    #[derive(Default)] #[serde(default)] pub struct DriverUpsertInput { pub category: String, pub provider: String, pub name: String, pub options: Option<JMap>, pub is_enabled: Option<bool>, pub is_default: bool }
    #[derive(PartialEq)] pub struct FailedJobDTO { pub id: i64, pub queue: String, pub job_type: String, pub payload: Value, pub exception: String, pub failed_at: Ts }
    #[derive(PartialEq, Eq)] pub struct TieringWatermarkDTO { pub table_name: String, pub retention_days: i32, pub cold_before: Ts, pub ducklake_enabled: bool, pub last_archived_at: Option<Ts>, pub cold_row_count: i64, pub cold_bytes: i64 }
    #[derive(PartialEq, Eq)] pub struct TieringStatusResult { pub ducklake_enabled: bool, pub pg_duckdb_available: bool, pub lakehouse_path: String, pub watermarks: Vec<TieringWatermarkDTO> }
    #[derive(PartialEq, Eq)] pub struct PartitionInfoDTO { pub name: String, pub from: Ts, pub to: Ts }
}

data_structs! {
    #[derive(Clone)] pub struct AdminUserService { pool: PgPool, settings: OptSt, photo_cleaner: Option<Arc<dyn PhotoCleaner>>, on_invalidate_auth: Option<AuthInvalidateHook> }
    #[derive(Clone)] pub struct AdminGroupService { pool: PgPool, settings: OptSt }
    #[derive(Clone)] pub struct AdminStorageService { pool: PgPool, cipher: Cipher, storage_loader: Option<Arc<StorageFactory>>, settings: OptSt, allowed_local_roots: Vec<PathBuf>, site_url: String, allow_filename_naming_rule: bool }
    #[derive(Clone)] pub struct AdminDriverService { pool: PgPool, cipher: Cipher, settings: OptSt, driver_factory: Option<Arc<DriverFactory>>, watermark_allowed_dirs: Vec<PathBuf> }
    #[derive(Clone)] pub struct AdminQueueService { pool: PgPool }
    #[derive(Clone)] pub struct AdminTieringService { pool: PgPool, lakehouse_path: String, data_dir: String }
}

sql_consts!(
    USER_FROM = "users u",
    USER_COLS = "u.id::text, u.username, u.email, u.phone, u.role, u.status, u.nickname, u.used_capacity, u.base_capacity, u.base_capacity, ''::text, 'Default Group'::text, 0::bigint, u.last_login_at, u.created_at, u.updated_at",
    USER_STATS_BATCH = "SELECT 1::int, user_id::text, COALESCE(SUM(capacity_bytes), 0)::bigint FROM user_capacities WHERE user_id = ANY($1) AND started_at <= now() AND (expired_at IS NULL OR expired_at > now()) GROUP BY user_id UNION ALL SELECT 2::int, user_id::text, COUNT(*)::bigint FROM photo_routes WHERE user_id = ANY($1) AND is_deleted = false GROUP BY user_id",
    USER_GRP_BATCH = "SELECT DISTINCT ON (ug.user_id) ug.user_id::text, g.id::text, g.name FROM user_groups ug JOIN groups g ON g.id = ug.group_id WHERE ug.user_id = ANY($1) AND ug.started_at <= now() AND (ug.expired_at IS NULL OR ug.expired_at > now()) ORDER BY ug.user_id, ug.created_at DESC",
    USER_INS = "WITH ins AS (INSERT INTO users (username, email, phone, password_hash, role, status, nickname, base_capacity) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) RETURNING id), g AS (SELECT COALESCE($9::uuid, (SELECT id FROM groups WHERE is_default = true ORDER BY created_at ASC LIMIT 1)) AS gid), ug AS (INSERT INTO user_groups (user_id, group_id, started_at, expired_at) SELECT ins.id, g.gid, now(), NULL FROM ins, g WHERE g.gid IS NOT NULL) SELECT id FROM ins",
    USER_UPD_COLS = "UPDATE users SET email = CASE WHEN $2::text IS NULL THEN email ELSE NULLIF($2::text, '') END, phone = CASE WHEN $3::text IS NULL THEN phone ELSE NULLIF($3::text, '') END, nickname = COALESCE($4::text, nickname), base_capacity = COALESCE($5::bigint, base_capacity), role = COALESCE($6::text, role), status = COALESCE($7::smallint, status), password_hash = COALESCE($8::text, password_hash), session_version = session_version + CASE WHEN $9 THEN 1 ELSE 0 END, updated_at = now() WHERE id = $1",
    USER_GRP_MANUAL_SEL =
        "SELECT group_id FROM user_groups WHERE user_id = $1 AND source_order_id IS NULL",
    USER_GRP_MANUAL_DEL = "DELETE FROM user_groups WHERE user_id = $1 AND source_order_id IS NULL",
    USER_GRP_MANUAL_INS = "INSERT INTO user_groups (user_id, group_id, started_at, expired_at) VALUES ($1, $2, now(), NULL)",
    USER_CAP_ADD_INS = "INSERT INTO user_capacities (user_id, capacity_bytes, started_at, expired_at) VALUES ($1, $2, now(), NULL)",
    USER_CAP_INS = "INSERT INTO user_capacities (user_id, capacity_bytes, started_at, expired_at, created_at) VALUES ($1, $2, $3, $4, $3) RETURNING id::text, user_id::text, capacity_bytes, source_order_id::text, started_at, expired_at, created_at",
    USER_FREEZE = "WITH f AS (UPDATE users SET status = 0, session_version = session_version + 1, updated_at = now() WHERE id = $1 RETURNING id), p AS (DELETE FROM personal_access_tokens WHERE user_id IN (SELECT id FROM f)) SELECT id FROM f",
    USER_ATAGS = "WITH la AS (SELECT id FROM albums WHERE user_id = $1 ORDER BY id ASC FOR UPDATE), d AS (DELETE FROM taggables WHERE target_type = 'album' AND target_id IN (SELECT id FROM la) RETURNING tag_id), c AS (SELECT tag_id, COUNT(*)::int AS n FROM d GROUP BY tag_id), lt AS (SELECT id FROM tags WHERE id IN (SELECT tag_id FROM c) ORDER BY id ASC FOR UPDATE) UPDATE tags t SET usage_count = GREATEST(0, t.usage_count - c.n) FROM c JOIN lt ON lt.id = c.tag_id WHERE t.id = lt.id",
    USER_PHOTOS = "SELECT id::text FROM photo_routes WHERE user_id = $1 AND is_deleted = false ORDER BY id ASC LIMIT 1000",
    USER_HAS_P =
        "SELECT EXISTS(SELECT 1 FROM photo_routes WHERE user_id = $1 AND is_deleted = false)",
    GRP_BASE = "g.id::text, g.name, g.intro, g.is_default, g.is_guest, g.created_at, g.updated_at, COALESCE(ARRAY(SELECT gs.storage_id::text FROM group_storages gs WHERE gs.group_id = g.id ORDER BY gs.storage_id), ARRAY[]::text[]), g.options",
    GRP_ST_BATCH = "SELECT group_id::text, ARRAY_AGG(storage_id::text ORDER BY storage_id) FROM group_storages WHERE group_id = ANY($1) GROUP BY group_id",
    GRP_UC_BATCH = "SELECT group_id::text, COUNT(DISTINCT user_id)::bigint FROM user_groups WHERE group_id = ANY($1) AND (expired_at IS NULL OR expired_at > now()) GROUP BY group_id",
    GRP_FLAG_CHK = "SELECT is_default, is_guest, EXISTS(SELECT 1 FROM groups WHERE is_default AND id <> $1), EXISTS(SELECT 1 FROM groups WHERE is_guest AND id <> $1) FROM groups WHERE id = $1 FOR UPDATE",
    GRP_FLAG_CLR = "UPDATE groups SET is_default = CASE WHEN $2 THEN false ELSE is_default END, is_guest = CASE WHEN $3 THEN false ELSE is_guest END WHERE (($2 AND is_default) OR ($3 AND is_guest)) AND ($1::uuid IS NULL OR id <> $1)",
    GRP_ST_SYNC = "WITH d AS (DELETE FROM group_storages WHERE group_id = $1 AND NOT (storage_id = ANY($2))) INSERT INTO group_storages (group_id, storage_id) SELECT $1, x FROM unnest($2::uuid[]) AS x ON CONFLICT DO NOTHING",
    GRP_DRV_SYNC = "WITH d AS (DELETE FROM group_drivers WHERE group_id = $1 AND ((category = $3 AND NOT (driver_id = ANY($2))) OR (category = $5 AND NOT (driver_id = ANY($4))))) INSERT INTO group_drivers (group_id, driver_id, category) SELECT $1, dr.id, dr.category FROM drivers dr WHERE (dr.id = ANY($2) AND dr.category = $3) OR (dr.id = ANY($4) AND dr.category = $5) ON CONFLICT DO NOTHING",
    ST_BASE = "s.id::text, s.name, s.intro, s.prefix, s.provider, s.naming_rule, s.enable_thumbnail, s.is_enabled, s.created_at, s.updated_at, s.options_encrypted",
    ST_AVAIL = "SELECT id::text, name, intro, prefix, provider, enable_thumbnail FROM storages WHERE id = ANY($1) AND is_enabled = true ORDER BY created_at ASC",
    DRV_BASE = "id::text, category, provider, name, is_enabled, is_default, created_at, updated_at, options_encrypted",
    DRV_CLR = "UPDATE drivers SET is_default = false WHERE category = $1 AND is_default = true AND ($2::uuid IS NULL OR id <> $2)",
    REQUEUE_CTE = "WITH p AS (DELETE FROM failed_jobs WHERE $W RETURNING queue, job_type, payload, idempotency_key), i AS (INSERT INTO jobs (queue, job_type, payload, attempts, max_attempts, available_at, idempotency_key) SELECT CASE WHEN queue = ANY($2::text[]) THEN queue ELSE 'default' END, job_type, payload, 0, 3, now(), idempotency_key FROM p ON CONFLICT (queue, job_type, idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING RETURNING id, queue), g AS (SELECT queue, MIN(id)::bigint AS mid, COUNT(*)::bigint AS cnt FROM i GROUP BY queue) SELECT queue, mid, cnt, pg_notify('jobs_' || queue, cnt::text) FROM g",
    WM_SEL = "SELECT table_name, retention_days, cold_before, ducklake_enabled, last_archived_at, cold_row_count, cold_bytes FROM tiering_watermarks ORDER BY table_name ASC",
    WM_UPD = "UPDATE tiering_watermarks SET retention_days = $2 WHERE table_name = $1 RETURNING table_name, retention_days, cold_before, ducklake_enabled, last_archived_at, cold_row_count, cold_bytes",
    LH_SEL = "SELECT value FROM ducklake_catalog.config WHERE key = 'lakehouse_path'",
);
const USER_SRCH: &[&str] = &["u.username", "u.email", "u.phone", "u.nickname"];
const GRP_LIST_Q: PageSpec = (
    "groups g",
    "g.id::text, g.name, g.intro, g.is_default, g.is_guest, g.created_at, g.updated_at, g.options",
    "g.is_default DESC, g.is_guest DESC, g.created_at ASC",
);
const GRP_SPEC: UpsertSpec = (
    "groups",
    "name, intro, options, is_default, is_guest",
    "id, name, intro, is_default, is_guest, created_at, updated_at",
    true,
);
const ST_LIST_Q: PageSpec = (
    "storages s LEFT JOIN LATERAL (SELECT COUNT(*) AS cnt, COALESCE(SUM(size_bytes), 0)::bigint AS bytes FROM file_blobs WHERE storage_id = s.id AND ref_count > 0) fb ON true",
    "s.id::text, s.name, s.intro, s.prefix, s.provider, s.naming_rule, s.enable_thumbnail, s.is_enabled, s.created_at, s.updated_at, s.options_encrypted, fb.cnt, fb.bytes",
    "s.created_at ASC",
);
const ST_SPEC: UpsertSpec = (
    "storages",
    "name, intro, prefix, provider, options_encrypted, naming_rule, enable_thumbnail, is_enabled",
    "id::text, name, intro, prefix, provider, naming_rule, enable_thumbnail, is_enabled, created_at, updated_at",
    true,
);
const DRV_LIST_Q: PageSpec = ("drivers", DRV_BASE, "is_default DESC, created_at ASC");
const DRV_SPEC: UpsertSpec = (
    "drivers",
    "category, provider, name, options_encrypted, is_enabled, is_default",
    "id::text, category, provider, name, is_enabled, is_default, created_at, updated_at",
    true,
);
const FAIL_Q: PageSpec = (
    "failed_jobs",
    "id, queue, job_type, exception, failed_at, payload",
    "failed_at DESC, id DESC",
);

impl AdminUserService {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            settings: None,
            photo_cleaner: None,
            on_invalidate_auth: None,
        }
    }
    with_opt!(
        with_settings(settings: Arc<SettingsStore>),
        with_photo_cleaner(photo_cleaner: Arc<dyn PhotoCleaner>),
        with_auth_invalidate_hook(on_invalidate_auth: AuthInvalidateHook)
    );
    async fn inv_auth(&self, uid: &str) {
        if let Some(ref h) = self.on_invalidate_auth {
            h(uid);
        }
        notify_st(&self.settings, &format!("auth:user:{uid}")).await;
    }

    #[expect(clippy::too_many_arguments)]
    pub async fn list_users(
        &self,
        q: &str,
        rl: &str,
        st: &str,
        s: &str,
        d: &str,
        pg: i64,
        pp: i64,
    ) -> Page<AdminUserListItem> {
        let mut p = SqlParams::new();
        push_ilike(&mut p, q, USER_SRCH);
        if matches!(rl, ROLE_ADMIN | ROLE_USER) {
            p.push(|i| format!("u.role = ${i}"), rl.to_string());
        }
        if matches!(st, "0" | "1") {
            p.push(|i| format!("u.status = ${i}"), i16::from(st == "1"));
        }
        let col = match s {
            "username" => "u.username",
            "used_capacity" => "u.used_capacity",
            "last_login_at" => "u.last_login_at",
            _ => "u.created_at",
        };
        let dir = if d.eq_ignore_ascii_case("asc") {
            "ASC"
        } else {
            "DESC"
        };
        let ord = format!("{col} {dir} NULLS LAST");
        let (mut items, total) = paged(&self.pool, (USER_FROM, USER_COLS, &ord), &mut p, (pg, pp), |r| {
            from_row!(AdminUserListItem, r, 0; id, username, email, phone, role, status, nickname, used_capacity, base_capacity, total_capacity, group_id, group_name, photo_count, last_login_at, created_at, updated_at)
        })
        .await?;
        let uids: Vec<Uuid> = items
            .iter()
            .filter_map(|it| Uuid::parse_str(&it.id).ok())
            .collect();
        if !uids.is_empty() {
            let ua = args!(uids);
            let (st_rows, grp_rows) = tokio::try_join!(
                self.pool.q_all(USER_STATS_BATCH, ua),
                self.pool.q_all(USER_GRP_BATCH, ua),
            )?;
            let mut bonus_map: HashMap<String, i64> = HashMap::new();
            let mut photo_map: HashMap<String, i64> = HashMap::new();
            for r in st_rows {
                let (kind, uid, val) = row_get!(r; i32, String, i64);
                if kind == 1 {
                    bonus_map.insert(uid, val);
                } else {
                    photo_map.insert(uid, val);
                }
            }
            let grp_map: HashMap<String, (String, String)> = grp_rows
                .into_iter()
                .map(|r| (r.get(0), (r.get(1), r.get(2))))
                .collect();
            for item in &mut items {
                if let Some(&bonus) = bonus_map.get(&item.id) {
                    item.total_capacity = item.base_capacity.saturating_add(bonus);
                }
                if let Some(&cnt) = photo_map.get(&item.id) {
                    item.photo_count = cnt;
                }
                if let Some((gid, gname)) = grp_map.get(&item.id) {
                    item.group_id = gid.clone();
                    item.group_name = gname.clone();
                }
            }
        }
        Ok((items, total))
    }

    pub async fn create_user(&self, r: AdminUserCreateInput) -> Res<String> {
        let u = r.username.trim();
        let ok = !u.is_empty() && r.password.len() >= 8;
        chk(ok, "username and password (min 8 chars) required")?;
        if r.base_capacity.is_some_and(|v| v < 0) {
            return Err(verr("base_capacity must be non-negative"));
        }
        if r.status.is_some_and(|v| v != 0 && v != 1) {
            return Err(verr("status must be 0 or 1"));
        }
        let rl = if r.role == ROLE_ADMIN {
            "admin"
        } else {
            "user"
        };
        let st = r.status.unwrap_or(USER_STATUS_ACTIVE);
        let cp = r.base_capacity.unwrap_or(5_368_709_120);
        let pw = crypto::hash_password_async(r.password).await?;
        let em = nil_if_empty(&normalize_target(&r.email));
        let ph = nil_if_empty(r.phone.trim());
        let (nk, g) = (
            str_or(&r.nickname, u),
            normalize_optional_uuid(&r.group_id)?,
        );
        let c = self.pool.get().await?;
        let stmt = c.prepare_cached(USER_INS).await?;
        let a = args!(u, em, ph, pw, rl, st, nk, cp, g);
        let id: Uuid = c
            .query_one(&stmt, a)
            .await
            .map_err(|e| map_pg_err(e, AppError::duplicate_account, "invalid group_id"))?
            .get(0);
        Ok(id.to_string())
    }

    pub async fn grant_capacity(
        &self,
        tid: &str,
        actor_id: OptS<'_>,
        capacity_bytes: i64,
        expires_at: Option<Ts>,
        idempotency_key: OptS<'_>,
    ) -> Res<(UserCapacityGrant, bool)> {
        let u = user_uuid(tid)?;
        chk(capacity_bytes > 0, "capacity_bytes must be positive")?;
        let now = Utc::now();
        chk(
            expires_at.is_none_or(|e| e > now),
            "expires_at must be in the future",
        )?;
        let actor = opt_trim(actor_id).unwrap_or("admin");
        let body = json!({
            "user_id": tid.trim(),
            "capacity_bytes": capacity_bytes,
            "expires_at": expires_at,
        });
        let idem = IdemCtx::parse("admin_capacity_grant", actor, idempotency_key, &body, now)?;
        try_tx!(self.pool, |tx| {
            if let Some(cached) = IdemCtx::lock_tx::<UserCapacityGrant>(
                idem.as_ref(),
                &tx,
                sub_lock_key(u),
                IDEM_CONFLICT_MSG,
            )
            .await?
            {
                return Ok((cached, true));
            }
            sql!(
                req tx,
                AppError::user_not_found,
                "SELECT 1 FROM users WHERE id = $1 FOR UPDATE",
                u
            )?;
            let row = sql!(one tx, USER_CAP_INS, u, capacity_bytes, now, expires_at)?;
            let grant = from_row!(UserCapacityGrant, &row, 0; id, user_id, capacity_bytes, source_order_id, started_at, expired_at, created_at);
            IdemCtx::store_opt(idem.as_ref(), &tx, &to_json_val(&grant)?).await?;
            Ok((grant, false))
        })
    }

    pub async fn update_user(&self, tid: &str, r: AdminUserUpdateInput) -> Res {
        let u = user_uuid(tid)?;
        if r.base_capacity.is_some_and(|v| v < 0) {
            return Err(verr("base_capacity must be non-negative"));
        }
        if r.add_capacity_bytes.is_some_and(|v| v <= 0) {
            return Err(verr("add_capacity_bytes must be positive"));
        }
        if r.status.is_some_and(|v| v != 0 && v != 1) {
            return Err(verr("status must be 0 or 1"));
        }
        let pw = match r.password.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => {
                chk(s.len() >= 8, "password must be at least 8 chars")?;
                Some(crypto::hash_password_async(s.to_owned()).await?)
            }
            None => None,
        };
        let rl = r
            .role
            .as_deref()
            .filter(|&v| v == ROLE_ADMIN || v == ROLE_USER);
        let st = r.status;
        let (dp, em, ph) = (
            st == Some(0) || pw.is_some(),
            r.email.as_deref().map(normalize_target),
            r.phone.as_deref().map(str::trim),
        );
        let (rv, nk, cp) = (
            rl.is_some() || dp,
            r.nickname.as_deref().map(str::trim),
            r.base_capacity,
        );
        let (g, ad) = (
            parse_optional_uuid(r.group_id.as_deref())?,
            r.add_capacity_bytes,
        );
        let upd_user = em.is_some()
            || ph.is_some()
            || nk.is_some()
            || cp.is_some()
            || rl.is_some()
            || st.is_some()
            || pw.is_some();
        if upd_user || dp || g.is_some() || ad.is_some() {
            try_tx!(self.pool, |tx| {
                xact_lock(&tx, sub_lock_key(u)).await?;
                sql!(
                    req tx,
                    AppError::user_not_found,
                    "SELECT 1 FROM users WHERE id = $1 FOR UPDATE",
                    u
                )?;
                if upd_user {
                    let stmt = tx.prepare_cached(USER_UPD_COLS).await?;
                    tx.execute(&stmt, args!(u, em, ph, nk, cp, rl, st, pw, rv))
                        .await
                        .map_err(|e| {
                            map_pg_err(e, AppError::duplicate_account, "invalid group_id")
                        })?;
                }
                if dp {
                    sql!(
                        exec tx,
                        "DELETE FROM personal_access_tokens WHERE user_id = $1",
                        u
                    )?;
                }
                if st == Some(0) {
                    sql!(
                        exec tx,
                        "UPDATE referral_rewards SET status = 'revoked', revoked_at = now() WHERE (inviter_id = $1 OR invitee_id = $1) AND status IN ('pending', 'granted')",
                        u
                    )?;
                }
                if let Some(gid) = g {
                    let existing: Vec<Uuid> = sql!(col tx, USER_GRP_MANUAL_SEL, u)?;
                    if existing.as_slice() != [gid] {
                        sql!(exec tx, USER_GRP_MANUAL_DEL, u)?;
                        let stmt = tx.prepare_cached(USER_GRP_MANUAL_INS).await?;
                        tx.execute(&stmt, args!(u, gid))
                            .await
                            .map_err(|e| map_pg_err(e, dup_user_group, "invalid group_id"))?;
                    }
                }
                if let Some(bytes) = ad {
                    let stmt = tx.prepare_cached(USER_CAP_ADD_INS).await?;
                    tx.execute(&stmt, args!(u, bytes)).await.map_err(|e| {
                        map_pg_err(e, AppError::duplicate_account, "user account not found")
                    })?;
                }
                Ok(())
            })?;
        }
        if rv {
            self.inv_auth(tid).await;
        }
        Ok(())
    }

    /// CE-B6: Freeze + bump `session_version` + revoke PATs + sync auth invalidation FIRST,
    /// drain photos via `PhotoCleaner` (no broken fallback SQL), then delete user under `L7 -> L8 -> L9`.
    pub async fn delete_user(&self, tid: &str) -> Res {
        let (u, nf) = (user_uuid(tid)?, AppError::user_not_found);
        sql!(req self.pool, nf, USER_FREEZE, u)?;
        self.inv_auth(tid).await;
        const PHOTO_BATCH: usize = 1000;
        for _ in 0..4 {
            loop {
                let ids: Vec<String> = sql!(col self.pool, USER_PHOTOS, u)?;
                let fetched = ids.len();
                if fetched == 0 {
                    break;
                }
                let nc =
                    || AppError::internal("PHOTO_CLEANER_UNAVAILABLE", "photo cleaner required");
                let del = self
                    .photo_cleaner
                    .as_ref()
                    .ok_or_else(nc)?
                    .delete_photos(&ids, tid, true)
                    .await?;
                if del == 0 || fetched < PHOTO_BATCH {
                    break;
                }
            }
            let done = try_tx!(self.pool, |tx| {
                sql!(req tx, nf, "SELECT 1 FROM users WHERE id = $1 FOR UPDATE", u)?;
                ret_if!(sql!(val bool; tx, USER_HAS_P, u)?, Ok(false));
                sql!(exec tx, USER_ATAGS, u)?;
                sql!(exec_req tx, nf, "DELETE FROM users WHERE id = $1", u)?;
                Ok(true)
            })?;
            if done {
                self.inv_auth(tid).await;
                return Ok(());
            }
        }
        Err(AppError::conflict(
            "USER_DELETE_BUSY",
            "concurrent uploads prevented deletion",
        ))
    }

    /// Resets a user's password by username or email, bumping `session_version`, revoking all PATs,
    /// and emitting an `auth:user:{uid}` invalidation notification.
    pub async fn reset_password_by_identity(
        &self,
        username: Option<&str>,
        email: Option<&str>,
        password_hash: &str,
    ) -> Res<(Uuid, u64)> {
        const BY_USERNAME: &str = "UPDATE users SET password_hash = $2, session_version = session_version + 1, updated_at = now() WHERE username = $1 RETURNING id";
        const BY_EMAIL: &str = "UPDATE users SET password_hash = $2, session_version = session_version + 1, updated_at = now() WHERE LOWER(email) = LOWER($1) RETURNING id";
        let (sql_stmt, ident) = if let Some(u) = opt_trim(username) {
            (BY_USERNAME, u)
        } else if let Some(e) = opt_trim(email) {
            (BY_EMAIL, e)
        } else {
            return Err(verr("username or email is required"));
        };
        let (uid, revoked) = try_tx!(self.pool, |tx| {
            let uid: Uuid = tx
                .q_opt_val(sql_stmt, args!(ident, password_hash))
                .await?
                .ok_or_else(AppError::user_not_found)?;
            let revoked = sql!(
                exec tx,
                "DELETE FROM personal_access_tokens WHERE user_id = $1",
                uid
            )?;
            Ok((uid, revoked))
        })?;
        self.inv_auth(&uid.to_string()).await;
        Ok((uid, revoked))
    }
}

fn scan_group(r: &Row) -> Group {
    let o =
        serde_json::from_value(r.get::<_, Value>(8)).unwrap_or_else(|_| default_group_options());
    from_row!(Group, r, 0; id, name, intro, is_default, is_guest, created_at, updated_at, storage_ids; options: o)
}

impl AdminGroupService {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            settings: None,
        }
    }
    with_opt!(with_settings(settings: Arc<SettingsStore>));
    crud_fwd!(get_group => "groups g", GRP_BASE, AppError::group_not_found, scan_group; create_group, update_group => upsert_group(GroupUpsertInput) -> Group);

    pub async fn list_groups(&self, q: &str, pg: i64, pp: i64) -> Page<GrpItem> {
        let mut p = SqlParams::new();
        push_ilike(&mut p, q, &["g.name", "g.intro"]);
        let (mut items, total) = paged(&self.pool, GRP_LIST_Q, &mut p, (pg, pp), |r| {
            let o = serde_json::from_value(r.get::<_, Value>(7))
                .unwrap_or_else(|_| default_group_options());
            let group = from_row!(Group, r, 0; id, name, intro, is_default, is_guest, created_at, updated_at; storage_ids: Vec::new(), options: o);
            GrpItem {
                group,
                user_count: 0,
            }
        })
        .await?;
        let gids: Vec<Uuid> = items
            .iter()
            .filter_map(|it| Uuid::parse_str(&it.group.id).ok())
            .collect();
        if !gids.is_empty() {
            let ga = args!(gids);
            let (st_rows, uc_rows) = tokio::try_join!(
                self.pool.q_all(GRP_ST_BATCH, ga),
                self.pool.q_all(GRP_UC_BATCH, ga),
            )?;
            let mut st_map: HashMap<String, Vec<String>> =
                st_rows.into_iter().map(|r| (r.get(0), r.get(1))).collect();
            let uc_map: HashMap<String, i64> =
                uc_rows.into_iter().map(|r| (r.get(0), r.get(1))).collect();
            for item in &mut items {
                if let Some(sids) = st_map.remove(&item.group.id) {
                    item.group.storage_ids = sids;
                }
                if let Some(&cnt) = uc_map.get(&item.group.id) {
                    item.user_count = cnt;
                }
            }
        }
        Ok((items, total))
    }

    async fn upsert_group(&self, eid: OptS<'_>, mut r: GroupUpsertInput) -> Res<Group> {
        let (nm, intr) = (r.name.trim(), r.intro.trim());
        chk(!nm.is_empty(), "group name is required")?;
        r.options.handle_driver_id = r.options.handle_driver_id.trim().into();
        let (rc, mut h_ids) = clean_uuids(&r.options.rehandle_driver_ids, "rehandle_driver_id")?;
        r.options.rehandle_driver_ids = rc;
        if let Some(h) = normalize_optional_uuid(&r.options.handle_driver_id)?
            && !h_ids.contains(&h)
        {
            h_ids.insert(0, h);
        }
        let (sc, s_ids) = clean_uuids(&r.options.scan_driver_ids, "scan_driver_id")?;
        r.options.scan_driver_ids = sc;
        let st_ids = r
            .storage_ids
            .as_ref()
            .map(|s| clean_uuids(s, "storage_id").map(|(_, u)| u))
            .transpose()?;
        let (ov, nf, dup): (_, ErrFn, ErrFn) = (
            to_json_val(&r.options)?,
            AppError::group_not_found,
            AppError::duplicate_group,
        );
        let pk = eid.map(|id| parse_uuid_or(id, nf)).transpose()?;
        let (def, gst) = (r.is_default, r.is_guest);
        let row = try_tx!(self.pool, |tx| {
            if let Some(g) = pk {
                let x = sql!(req tx, nf, GRP_FLAG_CHK, g)?;
                let b = |i| x.get::<_, bool>(i);
                chk(
                    !(b(0) && !def && !b(2)),
                    "cannot unset sole is_default group",
                )?;
                chk(!(b(1) && !gst && !b(3)), "cannot unset sole is_guest group")?;
            }
            if def || gst {
                sql!(exec tx, GRP_FLAG_CLR, pk, def, gst)?;
            }
            let row = upsert_by_id(
                &tx,
                pk,
                GRP_SPEC,
                args!(nm, intr, ov, def, gst),
                (Some(dup), nf),
            )
            .await?;
            let gid: Uuid = row.get(0);
            if let Some(ref sids) = st_ids {
                let stmt = tx.prepare_cached(GRP_ST_SYNC).await?;
                tx.execute(&stmt, args!(gid, sids))
                    .await
                    .map_err(|e| map_pg_err(e, dup, "invalid storage_id"))?;
            }
            sql!(exec tx, GRP_DRV_SYNC, gid, h_ids, CAT_HDL, s_ids, CAT_SCAN)?;
            Ok(row)
        })?;
        let id_u: Uuid = row.get(0);
        notify_st(&self.settings, &format!("group:{id_u}")).await;
        Ok(
            from_row!(Group, &row, 1; name, intro, is_default, is_guest, created_at, updated_at; id: id_u.to_string(), options: r.options, storage_ids: r.storage_ids.unwrap_or_default()),
        )
    }

    pub async fn delete_group(&self, id: &str) -> Res {
        let nf = AppError::group_not_found;
        let gid = parse_uuid_or(id, nf)?;
        let sys_e = || AppError::cannot_delete_system_group("cannot delete default or guest group");
        let used = |_| AppError::group_in_use("group is still in use");
        try_tx!(self.pool, |tx| {
            let sys = sql!(req_val bool; tx, nf, "SELECT is_default OR is_guest FROM groups WHERE id = $1 FOR UPDATE", gid)?;
            ensure!(!sys, sys_e());
            sql!(exec tx, "DELETE FROM groups WHERE id = $1", gid).map_err(used)?;
            Ok(())
        })?;
        notify_st(&self.settings, &format!("group:{gid}")).await;
        Ok(())
    }
}

fn st_row(r: &Row, enc: Vec<u8>, opts: OptM) -> Storage {
    from_row!(Storage, r, 0; id, name, intro, prefix, provider, naming_rule, enable_thumbnail, is_enabled, created_at, updated_at; options_encrypted: enc, options: opts)
}
async fn test_drv(d: Arc<dyn StorageDriver>) -> Res<StorageTestResult> {
    d.test_connection().await.map_err(map_storage_err)?;
    Ok(StorageTestResult {
        connected: true,
        provider: d.provider().into(),
    })
}

impl AdminStorageService {
    pub fn new(pool: PgPool, cipher: Cipher) -> Self {
        Self {
            pool,
            cipher,
            storage_loader: None,
            settings: None,
            allowed_local_roots: vec![PathBuf::from("./data/uploads")],
            site_url: String::new(),
            allow_filename_naming_rule: false,
        }
    }
    with_opt!(
        with_storage_loader(storage_loader: Arc<StorageFactory>),
        with_settings(settings: Arc<SettingsStore>)
    );
    pub fn with_allowed_local_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.allowed_local_roots = roots;
        self
    }
    pub fn with_site_url(mut self, site_url: impl Into<String>) -> Self {
        self.site_url = trim_site_url(site_url);
        self
    }
    pub fn with_allow_filename_naming_rule(mut self, allow: bool) -> Self {
        self.allow_filename_naming_rule = allow;
        self
    }
    async fn validate_storage_policy(&self, provider: &str, opts: &JMap) -> Res {
        let p = normalize_target(provider);
        if p == "local" {
            let root_dir = opts
                .get("root_dir")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("./data/uploads");
            omi_core::config::ensure_path_under_bases(
                Path::new(root_dir),
                &self.allowed_local_roots,
                false,
            )
            .map_err(|m| verr(format!("local storage root_dir rejected: {m}")))?;
        } else if let Some(prefix) = opts
            .get("url_prefix")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let eff_site = resolve_base_url(self.settings.as_deref(), &self.site_url).await;
            if (!eff_site.is_empty() && omi_core::config::same_http_origin(prefix, &eff_site))
                || (!self.site_url.is_empty()
                    && omi_core::config::same_http_origin(prefix, &self.site_url))
            {
                return Err(verr(
                    "remote storage url_prefix must not share the site origin",
                ));
            }
        }
        Ok(())
    }
    crud_fwd!(self: get_storage => "storages s", ST_BASE, AppError::storage_not_found; create_storage, update_storage => upsert_storage(StorageUpsertInput) -> Storage);

    async fn inv(&self, id: &str) {
        if let Some(ref l) = self.storage_loader {
            l.invalidate(id);
        }
        notify_st(&self.settings, &format!("storage:{id}")).await;
    }
    fn scan(&self, r: &Row) -> Storage {
        let e: Vec<u8> = r.get(10);
        let opts = decrypt_masked_options(Some(&self.cipher), &e, mask_storage_options);
        st_row(r, e, opts)
    }
    async fn get_storage_raw(&self, id: &str) -> Res<Storage> {
        static SQL: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| format!("SELECT {ST_BASE} FROM storages s WHERE id = $1"));
        sql!(
            req_map self.pool,
            AppError::storage_not_found,
            |r| {
                let e: Vec<u8> = r.get(10);
                st_row(r, e, None)
            },
            SQL.as_str(),
            parse_uuid_or(id, AppError::storage_not_found)?
        )
    }
    pub async fn list_storages(&self, q: &str, pr: &str, pg: i64, pp: i64) -> Page<StItem> {
        let mut p = SqlParams::new();
        push_ilike(&mut p, q, &["s.name", "s.prefix"]);
        p.push_nonempty(pr, |i| format!("s.provider = ${i}"));
        paged(&self.pool, ST_LIST_Q, &mut p, (pg, pp), |r| StItem {
            storage: self.scan(r),
            photo_count: r.get(11),
            used_bytes: r.get(12),
        })
        .await
    }
    async fn upsert_storage(&self, eid: OptS<'_>, mut r: StorageUpsertInput) -> Res<Storage> {
        let (nf, dup): (ErrFn, ErrFn) = (
            AppError::storage_not_found,
            AppError::duplicate_storage_prefix,
        );
        let (defs, opts, pk) = match eid {
            None => {
                (r.name, r.prefix, r.provider) = (
                    r.name.trim().into(),
                    r.prefix.trim().into(),
                    normalize_target(&r.provider),
                );
                let ok = !r.name.is_empty()
                    && !r.prefix.is_empty()
                    && valid_storage_provider(&r.provider);
                chk(ok, "name, prefix, and valid provider required")?;
                r.naming_rule = str_or(&r.naming_rule, DEFAULT_NAMING_RULE);
                ((true, true), r.options.unwrap_or_default(), None)
            }
            Some(id) => {
                let ex = self.get_storage_raw(id).await?;
                r.provider = str_or(&normalize_target(&r.provider), &ex.provider);
                chk(
                    valid_storage_provider(&r.provider),
                    "invalid storage provider",
                )?;
                r.name = str_or(&r.name, &ex.name);
                r.prefix = str_or(&r.prefix, &ex.prefix);
                r.naming_rule = str_or(&r.naming_rule, &ex.naming_rule);
                let (e, o) = (&ex.options_encrypted, r.options.as_ref());
                let m = merge_opts(&self.cipher, e, o, merge_storage_secrets);
                (
                    (ex.enable_thumbnail, ex.is_enabled),
                    m,
                    Some(parse_uuid_or(id, nf)?),
                )
            }
        };
        if !self.allow_filename_naming_rule
            && omi_core::policy::naming_rule_uses_filename(&r.naming_rule)
        {
            return Err(verr(
                "naming_rule placeholder '{filename}' is disabled by server policy",
            ));
        }
        validate_storage_options(&r.provider, &opts).map_err(|e| verr(e.to_string()))?;
        self.validate_storage_policy(&r.provider, &opts).await?;
        let enc = self.cipher.encrypt_json(&opts)?;
        let (intr, th, en) = (
            r.intro.trim(),
            r.enable_thumbnail.unwrap_or(defs.0),
            r.is_enabled.unwrap_or(defs.1),
        );
        let (nm, px, pr, nr) = (&r.name, &r.prefix, &r.provider, &r.naming_rule);
        let row = pool_upsert(
            &self.pool,
            pk,
            ST_SPEC,
            args!(nm, intr, px, pr, enc, nr, th, en),
            (Some(dup), nf),
        )
        .await?;
        if let Some(id) = eid {
            self.inv(id).await;
        }
        Ok(st_row(&row, enc, Some(mask_storage_options(&opts))))
    }
    pub async fn delete_storage(&self, id: &str) -> Res {
        let nf = AppError::storage_not_found;
        let sid = parse_uuid_or(id, nf)?;
        let busy = sql!(val bool; self.pool, "SELECT EXISTS(SELECT 1 FROM file_blobs WHERE storage_id = $1)", sid)?;
        ensure!(
            !busy,
            AppError::storage_in_use("storage has existing files")
        );
        sql!(exec_req self.pool, nf, "DELETE FROM storages WHERE id = $1", sid)?;
        self.inv(id).await;
        Ok(())
    }
    pub async fn test_connection(&self, id: &str) -> Res<StorageTestResult> {
        let st = self.get_storage_raw(id).await?;
        let raw_opts: JMap = self.cipher.decrypt_json(&st.options_encrypted)?;
        self.validate_storage_policy(&st.provider, &raw_opts)
            .await?;
        let drv = match &self.storage_loader {
            Some(l) => l.for_storage_id_fresh(id).await?.0,
            None => build_from_map(&st.provider, &raw_opts).map_err(map_storage_err)?,
        };
        test_drv(drv).await
    }
    pub async fn test_ad_hoc_connection(
        &self,
        eid: OptS<'_>,
        pr: &str,
        inc: &JMap,
    ) -> Res<StorageTestResult> {
        let opts = match opt_trim(eid) {
            Some(id) => {
                let st = self.get_storage_raw(id).await?;
                merge_storage_secrets(&self.cipher.decrypt_json(&st.options_encrypted)?, inc)
            }
            None => inc.clone(),
        };
        self.validate_storage_policy(pr, &opts).await?;
        let bad = |e: omi_storage::StorageError| {
            AppError::unprocessable("INVALID_STORAGE_OPTIONS", e.to_string())
        };
        test_drv(build_from_map(pr, &opts).map_err(bad)?).await
    }
    pub async fn list_available_for_ids(
        &self,
        allowed: &[String],
    ) -> Res<Vec<AvailableStorageItem>> {
        let u = parse_uuids(allowed);
        ret_if!(u.is_empty(), Ok(Vec::new()));
        sql!(map self.pool, |r| from_row!(AvailableStorageItem, r, 0; id, name, intro, prefix, provider, enable_thumbnail), ST_AVAIL, u)
    }
}

fn drv_row(r: &Row, enc: Vec<u8>, opts: OptM) -> Driver {
    let mut d = from_row!(Driver, r, 0; id, category, provider, name, is_enabled, is_default, created_at, updated_at; options_encrypted: enc, options: opts, webhook_url: String::new(), return_url: String::new());
    if d.category == CAT_PAY && !d.id.is_empty() {
        d.webhook_url = format!("/api/v1/payments/notify/{}", d.id);
        d.return_url = format!("/api/v1/payments/return/{}", d.id);
    }
    d
}

impl AdminDriverService {
    pub fn new(pool: PgPool, cipher: Cipher) -> Self {
        Self {
            pool,
            cipher,
            settings: None,
            driver_factory: None,
            watermark_allowed_dirs: vec![PathBuf::from("./data/watermarks")],
        }
    }
    with_opt!(
        with_settings(settings: Arc<SettingsStore>),
        with_driver_factory(driver_factory: Arc<DriverFactory>)
    );
    pub fn with_watermark_allowed_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.watermark_allowed_dirs = dirs;
        self
    }
    crud_fwd!(self: get_driver => "drivers", DRV_BASE, AppError::driver_not_found; create_driver, update_driver => upsert_driver(DriverUpsertInput) -> Driver);

    fn ldr(&self) -> Arc<DriverFactory> {
        self.driver_factory
            .clone()
            .unwrap_or_else(|| Arc::new(DriverFactory::new(self.pool.clone(), self.cipher.clone())))
    }
    async fn notify(&self, cat: &str) {
        if let Some(ref df) = self.driver_factory {
            df.invalidate_all();
        }
        notify_st(&self.settings, &format!("driver:{cat}")).await;
    }
    fn scan(&self, r: &Row) -> Driver {
        let e: Vec<u8> = r.get(8);
        let opts = decrypt_masked_options(Some(&self.cipher), &e, mask_driver_options);
        drv_row(r, e, opts)
    }
    async fn get_driver_raw(&self, id: &str) -> Res<Driver> {
        static SQL: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| format!("SELECT {DRV_BASE} FROM drivers WHERE id = $1"));
        sql!(
            req_map self.pool,
            AppError::driver_not_found,
            |r| {
                let e: Vec<u8> = r.get(8);
                drv_row(r, e, None)
            },
            SQL.as_str(),
            parse_uuid_or(id, AppError::driver_not_found)?
        )
    }
    pub async fn list_drivers(&self, cat: &str, q: &str, pg: i64, pp: i64) -> Page<Driver> {
        let mut p = SqlParams::new();
        push_ilike(&mut p, q, &["name", "provider"]);
        p.push_nonempty(cat, |i| format!("category = ${i}"));
        paged(&self.pool, DRV_LIST_Q, &mut p, (pg, pp), |r| self.scan(r)).await
    }
    async fn upsert_driver(&self, eid: OptS<'_>, mut r: DriverUpsertInput) -> Res<Driver> {
        let nf: ErrFn = AppError::driver_not_found;
        let (def_en, opts, pk) = match eid {
            None => {
                r.category = normalize_target(&r.category);
                r.provider = normalize_target(&r.provider);
                r.name = r.name.trim().into();
                let ok = valid_driver_category(&r.category)
                    && !r.provider.is_empty()
                    && !r.name.is_empty();
                chk(ok, "valid category, provider, and name required")?;
                (true, r.options.unwrap_or_default(), None)
            }
            Some(id) => {
                let ex = self.get_driver_raw(id).await?;
                r.category = str_or(&normalize_target(&r.category), &ex.category);
                r.provider = str_or(&normalize_target(&r.provider), &ex.provider);
                r.name = str_or(&r.name, &ex.name);
                let (e, o) = (&ex.options_encrypted, r.options.as_ref());
                let m = merge_opts(&self.cipher, e, o, merge_driver_secrets);
                (ex.is_enabled, m, Some(parse_uuid_or(id, nf)?))
            }
        };
        validate_driver_config(&r.category, &r.provider, &opts).map_err(|e| verr(e.to_string()))?;
        if r.category == "oauth"
            && let Some(icon) = opts.get("icon_url").and_then(Value::as_str)
            && !icon.trim().is_empty()
        {
            crate::theme::validate_safe_href(icon, "oauth.icon_url", false, verr)?;
        }
        if r.category == "handle"
            && let Some(wp) = opts.get("watermark_image_path").and_then(Value::as_str)
            && !wp.trim().is_empty()
        {
            let p = Path::new(wp.trim());
            chk(
                p.is_absolute(),
                "watermark_image_path must be an absolute path",
            )?;
            omi_core::config::ensure_path_under_bases(p, &self.watermark_allowed_dirs, false)
                .map_err(|m| verr(format!("watermark_image_path rejected: {m}")))?;
        }
        let enc = self.cipher.encrypt_json(&opts)?;
        let (en, def) = (
            r.is_enabled.unwrap_or(def_en),
            r.category != CAT_SCAN && r.is_default,
        );
        let row = try_tx!(self.pool, |tx| {
            if def {
                sql!(exec tx, DRV_CLR, r.category, pk)?;
            }
            let a = args!(r.category, r.provider, r.name, enc, en, def);
            upsert_by_id(&tx, pk, DRV_SPEC, a, (Some(dup_default_driver), nf)).await
        })?;
        let out = drv_row(&row, enc, Some(mask_driver_options(&opts)));
        self.notify(&out.category).await;
        Ok(out)
    }
    pub async fn delete_driver(&self, id: &str) -> Res {
        let nf = AppError::driver_not_found;
        let cat = sql!(req_val String; self.pool, nf, "DELETE FROM drivers WHERE id = $1 RETURNING category", parse_uuid_or(id, nf)?)?;
        self.notify(&cat).await;
        Ok(())
    }
    pub async fn test_driver(&self, id: &str, to: &str, sub: OptS<'_>) -> Res<DriverTestResult> {
        self.ldr().test_driver(id, to, sub).await
    }
    pub async fn lookup_enabled_oauth_provider(&self, id: &str) -> String {
        self.ldr().lookup_enabled_oauth_provider(id).await
    }
}

impl AdminQueueService {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
    pub async fn list_failed_jobs(
        &self,
        qf: &str,
        q: &str,
        pg: i64,
        pp: i64,
    ) -> Page<FailedJobDTO> {
        let mut p = SqlParams::new();
        push_ilike(&mut p, q, &["job_type", "exception"]);
        p.push_nonempty(qf, |i| format!("queue = ${i}"));
        paged(&self.pool, FAIL_Q, &mut p, (pg, pp), |r| {
            let pl = omi_core::worker::sanitize_failed_job_payload(&r.get::<_, Value>(5));
            from_row!(FailedJobDTO, r, 0; id, queue, job_type, exception, failed_at; payload: pl)
        })
        .await
    }
    async fn requeue(&self, cond: &str, arg: &(dyn ToSql + Sync)) -> Res<Vec<(String, i64, i64)>> {
        let allowed: &[&str] = omi_core::worker::ALL_QUEUES;
        let rows = self
            .pool
            .q_all(&REQUEUE_CTE.replace("$W", cond), &[arg, &allowed])
            .await?;
        Ok(rows
            .iter()
            .map(|r| (r.get(0), r.get(1), r.get(2)))
            .collect())
    }
    pub async fn retry_failed_job(&self, id: i64) -> Res<(i64, String)> {
        let nf = AppError::failed_job_not_found;
        let (q, nid, _) = self
            .requeue("id = $1", &id)
            .await?
            .into_iter()
            .next()
            .ok_or_else(nf)?;
        Ok((nid, q))
    }
    pub async fn retry_all_failed_jobs(&self, qf: &str) -> Res<i64> {
        Ok(self
            .requeue("($1 = '' OR queue = $1)", &qf.trim())
            .await?
            .into_iter()
            .map(|(_, _, c)| c)
            .sum())
    }
    pub async fn delete_failed_job(&self, id: i64) -> Res {
        try_tx!(self.pool, |tx| {
            let rows = sql!(
                all tx,
                "DELETE FROM failed_jobs WHERE id = $1 RETURNING job_type, COALESCE(payload->>'batch_id', ''), COALESCE(payload->>'photo_id', ''), COALESCE(exception, '')",
                id
            )?;
            ensure!(!rows.is_empty(), AppError::failed_job_not_found());
            preserve_cleared_rehandle_failures_tx(&tx, &rows).await
        })
    }
    pub async fn clear_failed_jobs(&self, qf: &str) -> Res<i64> {
        try_tx!(self.pool, |tx| {
            let rows = sql!(
                all tx,
                "DELETE FROM failed_jobs WHERE ($1 = '' OR queue = $1) RETURNING job_type, COALESCE(payload->>'batch_id', ''), COALESCE(payload->>'photo_id', ''), COALESCE(exception, '')",
                qf.trim()
            )?;
            let count = rows.len() as i64;
            preserve_cleared_rehandle_failures_tx(&tx, &rows).await?;
            Ok(count)
        })
    }
}

/// M11: When failed `photo_rehandle` queue records are deleted/cleared, fold their distinct
/// failure counts and error messages into `rehandle_batch` metadata so batch progress/outcome
/// never reverts to false "completed".
async fn preserve_cleared_rehandle_failures_tx(tx: &PgTx<'_>, rows: &[tokio_postgres::Row]) -> Res {
    let mut by_batch: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for r in rows {
        let (jt, bid, pid, exc): (String, String, String, String) =
            row_get!(r; String, String, String, String);
        if jt == "photo_rehandle" && !bid.trim().is_empty() {
            by_batch
                .entry(bid.trim().to_string())
                .or_default()
                .push((pid.trim().to_string(), exc));
        }
    }
    for (bid, items) in by_batch {
        let Some(raw_opt): Option<Option<Value>> = sql!(
            opt_val tx,
            "SELECT response_json FROM idempotency_keys WHERE scope = 'rehandle_batch' AND actor_key = 'batch' AND idempotency_key = $1 FOR UPDATE",
            bid
        )?
        else {
            continue;
        };
        let Some(Value::Object(mut obj)) = raw_opt else {
            continue;
        };
        let mut errs: Vec<String> = obj
            .get("inline_errors")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        const SKIP_PIDS_SQL: &str = "SELECT result_json->>'photo_id' FROM job_effect_ledger \
            WHERE effect_scope = 'photo_rehandle' AND result_json->>'batch_id' = $1 AND result_json->>'photo_id' = ANY($2::text[]) \
            UNION \
            SELECT payload->>'photo_id' FROM failed_jobs \
            WHERE job_type = 'photo_rehandle' AND payload->>'batch_id' = $1 AND payload->>'photo_id' = ANY($2::text[])";
        let mut seen = HashSet::with_capacity(items.len());
        let mut dedup: Vec<(String, String)> = Vec::with_capacity(items.len());
        let mut pids: Vec<&str> = Vec::with_capacity(items.len());
        for (pid, exc) in items {
            if pid.is_empty() || seen.insert(pid.clone()) {
                dedup.push((pid, exc));
            }
        }
        for (pid, _) in &dedup {
            if !pid.is_empty() {
                pids.push(pid.as_str());
            }
        }
        let skip: HashSet<String> = if pids.is_empty() {
            HashSet::new()
        } else {
            sql!(col tx, SKIP_PIDS_SQL, bid, pids)?
                .into_iter()
                .collect()
        };
        let mut add_count = 0usize;
        for (pid, exc) in dedup {
            if !pid.is_empty() && skip.contains(&pid) {
                continue;
            }
            add_count += 1;
            if errs.len() < 50 {
                errs.push(format!("{pid}: {exc}"));
            }
        }
        if add_count > 0 {
            let total = obj.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
            let cur = obj
                .get("inline_failed")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let next_failed = cur.saturating_add(add_count).min(total);
            obj.insert("inline_failed".into(), json!(next_failed));
            obj.insert("inline_errors".into(), json!(errs));
            sql!(
                exec tx,
                "UPDATE idempotency_keys SET response_json = $2 WHERE scope = 'rehandle_batch' AND actor_key = 'batch' AND idempotency_key = $1",
                bid,
                Value::Object(obj)
            )?;
        }
    }
    Ok(())
}

fn scan_wm(r: &Row) -> WmDto {
    from_row!(TieringWatermarkDTO, r, 0; table_name, retention_days, cold_before, ducklake_enabled, last_archived_at, cold_row_count, cold_bytes)
}
fn req_tbl(t: &str) -> Res<ManagedTable> {
    lookup_table(t).ok_or_else(|| AppError::not_found("TIERING_TABLE_NOT_FOUND", "unknown table"))
}

impl AdminTieringService {
    pub fn new(pool: PgPool, lh: impl Into<String>) -> Self {
        Self {
            pool,
            lakehouse_path: str_or(&lh.into(), "/var/lib/lakehouse"),
            data_dir: "./data".into(),
        }
    }
    pub fn with_data_dir(mut self, data_dir: impl Into<String>) -> Self {
        self.data_dir = str_or(&data_dir.into(), "./data");
        self
    }
    fn arch(&self) -> Archiver {
        let bases = omi_core::config::lakehouse_allowed_bases(&self.data_dir, &self.lakehouse_path);
        Archiver::new(self.pool.clone(), self.lakehouse_path.clone()).with_allowed_bases(bases)
    }
    pub async fn get_watermarks(&self) -> Res<TieringStatusResult> {
        let lh_raw = {
            let c = self.pool.get().await?;
            match c.query_opt(LH_SEL, &[]).await {
                Ok(Some(r)) => r.get::<_, String>(0),
                Ok(None) => String::new(),
                Err(ref e) if is_missing_relation_or_schema(e) => String::new(),
                Err(e) => return Err(e.into()),
            }
        };
        let lh = str_or(&lh_raw, &self.lakehouse_path);
        let pf = tokio::time::timeout(Dur::from_secs(3), probe_server(&self.pool, &lh));
        let (pr, wms) = tokio::join!(pf, self.pool.q_all(WM_SEL, &[]));
        let watermarks: Vec<_> = wms?.iter().map(scan_wm).collect();
        let pg_duckdb_available = pr
            .ok()
            .and_then(Result::ok)
            .is_some_and(|p| p.pg_duckdb_available);
        let ducklake_enabled = watermarks.iter().any(|w| w.ducklake_enabled);
        Ok(TieringStatusResult {
            ducklake_enabled,
            pg_duckdb_available,
            lakehouse_path: lh,
            watermarks,
        })
    }
    pub async fn update_retention(&self, tbl: &str, days: i32) -> Res<WmDto> {
        req_tbl(tbl)?;
        chk(
            (1..=3650).contains(&days),
            "retention_days must be 1..=3650",
        )?;
        let nf = || AppError::not_found("TIERING_TABLE_NOT_FOUND", "watermark not found");
        sql!(req_map self.pool, nf, scan_wm, WM_UPD, tbl, days)
    }
    pub async fn list_partitions(&self, tbl: &str) -> Res<Vec<PartDto>> {
        let ps = list_monthly_partitions(&self.pool, req_tbl(tbl)?.hot_table).await?;
        Ok(ps
            .into_iter()
            .map(|p| PartDto {
                name: p.name,
                from: p.from,
                to: p.to,
            })
            .collect())
    }
    pub async fn run_all(&self) -> Res<Vec<ArchiveReport>> {
        Ok(self.arch().run_all(Utc::now()).await?)
    }
    pub async fn archive_table(&self, tbl: &str) -> Res<ArchiveReport> {
        req_tbl(tbl)?;
        Ok(self.arch().archive_table(tbl, Utc::now()).await?)
    }
}
