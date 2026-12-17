use chrono::NaiveDate;

use crate::util::*;

pub_dto! {
    #[derive(Default, PartialEq, Eq)] pub struct DashboardKPI { pub total_users: i64, pub total_photos: i64, pub total_storage_bytes: i64, pub total_requests: i64, pub total_bytes_out: i64, pub total_bytes_in: i64, pub paid_revenue_cents: i64, pub paid_orders_count: i64, pub pending_violations: i64, pub open_tickets: i64 }
    #[derive(Default, PartialEq, Eq)] pub struct DailyMetricPoint { pub date: String, pub uploads: i64, pub requests: i64, pub bytes_in: i64, pub bytes_out: i64, pub revenue_cents: i64 }
    #[derive(Default, PartialEq, Eq)] pub struct RefererStat { pub domain: String, pub requests: i64, pub bytes_out: i64, pub blocked_count: i64 }
    #[derive(Default, PartialEq, Eq)] pub struct StorageBreakdownItem { pub storage_id: String, pub name: String, pub provider: String, pub photo_count: i64, pub bytes: i64 }
    #[derive(PartialEq, Eq)] pub struct DashboardOverview { pub days: i32, pub ducklake_enabled: bool, pub kpi: DashboardKPI, pub daily_series: Vec<DailyMetricPoint>, pub top_referers: Vec<RefererStat>, pub storage_breakdown: Vec<StorageBreakdownItem> }
}
data_structs! { #[derive(Clone)] pub struct AnalyticsService { pool: PgPool, cache: Arc<[SnapCache<DashboardOverview>; 3]> } }
impl_opaque_debug!(AnalyticsService);

const OVERVIEW_TTL: Dur = Dur::from_secs(60);
const KPI_SQL: &str = "SELECT COALESCE((SELECT bool_or(ducklake_enabled) FROM tiering_watermarks), false), \
    (SELECT COUNT(*) FROM users), (SELECT COUNT(*) FROM photo_routes WHERE is_deleted = false), \
    (SELECT COALESCE(SUM(size_bytes), 0)::bigint FROM file_blobs WHERE ref_count > 0), \
    (SELECT COALESCE(SUM(bytes_in), 0)::bigint FROM v_billing_usage_rollups WHERE bucket_time >= $1), \
    (SELECT COUNT(*) FROM v_violations WHERE review_status = 'pending'), \
    (SELECT COUNT(*) FROM tickets_hot WHERE status IN ('open', 'replied'))";
const DAILY_SQL: &str = "SELECT 1, (pr.created_at AT TIME ZONE 'UTC')::date, COUNT(*), COALESCE(SUM(fb.size_bytes), 0)::bigint FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.is_deleted = false AND pr.created_at >= $1 GROUP BY 2 \
    UNION ALL SELECT 2, (bucket_time AT TIME ZONE 'UTC')::date, COALESCE(SUM(request_count), 0)::bigint, COALESCE(SUM(bytes_out), 0)::bigint FROM v_billing_usage_rollups WHERE bucket_time >= $1 GROUP BY 2 \
    UNION ALL SELECT 3, (COALESCE(paid_at, created_at) AT TIME ZONE 'UTC')::date, COUNT(*), COALESCE(SUM(payable_cents), 0)::bigint FROM v_orders WHERE status = 'paid' AND COALESCE(paid_at, created_at) >= $1 GROUP BY 2";
const REF_SQL: &str = "SELECT COALESCE(NULLIF(referer_domain, ''), '(direct)'), COUNT(*), COALESCE(SUM(bytes_sent), 0)::bigint, COUNT(*) FILTER (WHERE status_code = 403) FROM v_photo_access_logs WHERE accessed_at >= $1 GROUP BY 1 ORDER BY 2 DESC LIMIT 10";
const STORAGE_SQL: &str = "WITH st AS (SELECT storage_id, COALESCE(SUM(ref_count) FILTER (WHERE ref_count > 0), 0)::bigint AS cnt, COALESCE(SUM(size_bytes) FILTER (WHERE ref_count > 0), 0)::bigint AS bytes FROM file_blobs GROUP BY storage_id) \
    SELECT s.id::text, s.name, s.provider, COALESCE(st.cnt, 0), COALESCE(st.bytes, 0) FROM storages s LEFT JOIN st ON st.storage_id = s.id ORDER BY 5 DESC, s.name ASC";

impl AnalyticsService {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            cache: Arc::new(std::array::from_fn(|_| SnapCache::new(OVERVIEW_TTL))),
        }
    }

    pub async fn get_dashboard_overview(&self, days: i32) -> Res<DashboardOverview> {
        let (days, idx) = match days {
            7 => (7, 0),
            90 => (90, 2),
            _ => (30, 1),
        };
        let snap = self.cache[idx]
            .get_or_load(false, || self.load_overview(days))
            .await?;
        Ok((*snap).clone())
    }

    async fn load_overview(&self, days: i32) -> Res<DashboardOverview> {
        let sd = Utc::now().date_naive() - Duration::days(i64::from(days - 1));
        let since = sd
            .and_hms_opt(0, 0, 0)
            .map_or_else(Utc::now, |d| d.and_utc());
        let mut daily_series: Vec<_> = (0..days)
            .map(|i| DailyMetricPoint {
                date: (sd + Duration::days(i64::from(i)))
                    .format("%Y-%m-%d")
                    .to_string(),
                ..Default::default()
            })
            .collect();
        let sa = args!(since);
        let (kpi_r, daily_r, ref_r, st_r) = tokio::join!(
            self.pool.q_one(KPI_SQL, sa),
            self.pool.q_all(DAILY_SQL, sa),
            self.pool.q_all(REF_SQL, sa),
            self.pool.q_all(STORAGE_SQL, &[]),
        );
        let (mut ducklake_enabled, mut kpi, mut rollup_in, mut up_in) =
            (false, DashboardKPI::default(), 0i64, 0i64);
        if let Ok(r) = kpi_r {
            (ducklake_enabled, rollup_in) = (r.get(0), r.get(4));
            (
                kpi.total_users,
                kpi.total_photos,
                kpi.total_storage_bytes,
                kpi.pending_violations,
                kpi.open_tickets,
            ) = (r.get(1), r.get(2), r.get(3), r.get(5), r.get(6));
        }
        for r in daily_r.unwrap_or_default() {
            let (k, day, cnt, sum): (i32, NaiveDate, i64, i64) =
                (r.get(0), r.get(1), r.get(2), r.get(3));
            let pt = usize::try_from((day - sd).num_days())
                .ok()
                .and_then(|i| daily_series.get_mut(i));
            match k {
                1 => {
                    up_in += sum;
                    if let Some(p) = pt {
                        (p.uploads, p.bytes_in) = (cnt, sum);
                    }
                }
                2 => {
                    (kpi.total_requests, kpi.total_bytes_out) =
                        (kpi.total_requests + cnt, kpi.total_bytes_out + sum);
                    if let Some(p) = pt {
                        (p.requests, p.bytes_out) = (cnt, sum);
                    }
                }
                3 => {
                    (kpi.paid_orders_count, kpi.paid_revenue_cents) =
                        (kpi.paid_orders_count + cnt, kpi.paid_revenue_cents + sum);
                    if let Some(p) = pt {
                        p.revenue_cents = sum;
                    }
                }
                _ => {}
            }
        }
        kpi.total_bytes_in = up_in.max(rollup_in);
        let top_referers = ref_r
            .unwrap_or_default()
            .iter()
            .map(|r| from_row!(RefererStat, r, 0; domain, requests, bytes_out, blocked_count))
            .collect();
        let storage_breakdown = st_r.unwrap_or_default().iter().map(|r| from_row!(StorageBreakdownItem, r, 0; storage_id, name, provider, photo_count, bytes)).collect();
        Ok(DashboardOverview {
            days,
            ducklake_enabled,
            kpi,
            daily_series,
            top_referers,
            storage_breakdown,
        })
    }
}
