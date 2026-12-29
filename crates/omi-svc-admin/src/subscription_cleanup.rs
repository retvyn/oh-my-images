use omi_core::model::PhotoCleaner;
use tracing::info;

use crate::util::*;

pub_dto! {
    #[derive(Default, PartialEq, Eq)] pub struct SubscriptionCleanupReport { pub expired_pairs_scanned: usize, pub photos_deleted: usize }
}
data_structs! { #[derive(Clone)] pub struct SubscriptionCleanupService { pool: PgPool, photo_cleaner: Arc<dyn PhotoCleaner> } }
impl_opaque_debug!(SubscriptionCleanupService);

const PAIR_BATCH: usize = 500;
const PHOTO_BATCH: usize = 1000;

macro_rules! expired_tail {
    ($now:literal) => {
        concat!(
            "COALESCE((g.options->>'delete_photos_on_expiry')::boolean, false) = true AND ug.expired_at IS NOT NULL ",
            "AND NOT EXISTS (SELECT 1 FROM user_groups a WHERE a.user_id = ug.user_id AND a.group_id = ug.group_id AND (a.expired_at IS NULL OR a.expired_at > ",
            $now,
            ")) GROUP BY ug.user_id, ug.group_id, g.options ",
            "HAVING MAX(ug.expired_at) + (COALESCE((g.options->>'expiry_retention_hours')::int, 168) * interval '1 hour') <= ",
            $now
        )
    };
}

const SCAN_SQL: &str = concat!(
    "SELECT ug.user_id, ug.group_id FROM user_groups ug JOIN groups g ON g.id = ug.group_id WHERE ",
    "($2::uuid IS NULL OR (ug.user_id, ug.group_id) > ($2, $3)) AND ",
    expired_tail!("$1"),
    " ORDER BY ug.user_id ASC, ug.group_id ASC LIMIT 500"
);
const LOCKED_SQL: &str = concat!(
    "SELECT id::text FROM photo_routes WHERE user_id = $1 AND group_id = $2 AND is_deleted = false ",
    "AND EXISTS (SELECT 1 FROM user_groups ug JOIN groups g ON g.id = ug.group_id WHERE ug.user_id = $1 AND ug.group_id = $2 AND ",
    expired_tail!("$3"),
    ") ORDER BY id ASC LIMIT 1000"
);

impl SubscriptionCleanupService {
    pub fn new(pool: PgPool, photo_cleaner: Arc<dyn PhotoCleaner>) -> Self {
        Self {
            pool,
            photo_cleaner,
        }
    }

    pub async fn run_once(&self, now: Option<Ts>) -> Res<SubscriptionCleanupReport> {
        let now = now.unwrap_or_else(Utc::now);
        let mut rep = SubscriptionCleanupReport::default();
        let mut cursor: Option<(Uuid, Uuid)> = None;
        loop {
            let (cu, cg) = cursor.unzip();
            let rows = sql!(all self.pool, SCAN_SQL, now, cu, cg)?;
            if rows.is_empty() {
                break;
            }
            let fetched_pairs = rows.len();
            rep.expired_pairs_scanned += fetched_pairs;
            for row in rows {
                let (uid, gid): (Uuid, Uuid) = (row.get(0), row.get(1));
                cursor = Some((uid, gid));
                let uid_s = uid.to_string();
                let mut user_del = 0usize;
                loop {
                    let (fetched, del) =
                        with_advisory_lock_key(&self.pool, sub_lock_key(uid), || async {
                            let ids: Vec<String> = sql!(col self.pool, LOCKED_SQL, uid, gid, now)?;
                            let n = ids.len();
                            ret_if!(n == 0, Ok((0, 0)));
                            let d = self.photo_cleaner.delete_photos(&ids, &uid_s, true).await?;
                            Ok((n, d))
                        })
                        .await?;
                    user_del += del;
                    if del == 0 || fetched < PHOTO_BATCH {
                        break;
                    }
                }
                if user_del > 0 {
                    rep.photos_deleted += user_del;
                    info!(user_id = %uid, group_id = %gid, deleted = user_del, "cleaned up photos for expired subscription");
                }
            }
            if fetched_pairs < PAIR_BATCH {
                break;
            }
        }
        Ok(rep)
    }
}
