use omi_core::db::clamp_page;
use omi_core::model::{PLAN_TYPE_CAPACITY, PLAN_TYPE_GROUP, Plan, PlanPrice};
use omi_drivers::payment::ChannelSummary;
use omi_svc_media::factory::DriverFactory;

use crate::util::*;

sql_consts!(
    PLAN_COLS = "p.id::text, p.type, p.name, p.intro, p.is_renewable, p.is_enabled, p.sort_order, p.created_at, p.features, COALESCE((SELECT json_agg(json_build_object('id', pp.id::text, 'plan_id', pp.plan_id::text, 'name', pp.name, 'duration_days', pp.duration_days, 'price_cents', pp.price_cents, 'currency', pp.currency) ORDER BY pp.price_cents ASC, pp.id ASC) FROM plan_prices pp WHERE pp.plan_id = p.id), '[]'::json), COALESCE(ARRAY(SELECT pg.group_id::text FROM plan_groups pg WHERE pg.plan_id = p.id ORDER BY pg.group_id ASC), ARRAY[]::text[]), COALESCE((SELECT pc.capacity_bytes FROM plan_capacities pc WHERE pc.plan_id = p.id), 0)::bigint",
    PENDING_SQL =
        "SELECT EXISTS(SELECT 1 FROM orders_hot WHERE plan_id = $1 AND status = 'pending')",
    PRICE_BULK_UPD = "UPDATE plan_prices p SET name = v.name, duration_days = v.duration_days, price_cents = v.price_cents, currency = v.currency, promo_price_cents = v.promo_price_cents, promo_starts_at = v.promo_starts_at, promo_ends_at = v.promo_ends_at, trial_days = v.trial_days FROM unnest($2::uuid[], $3::text[], $4::int[], $5::bigint[], $6::text[], $7::bigint[], $8::timestamptz[], $9::timestamptz[], $10::int[]) AS v(id, name, duration_days, price_cents, currency, promo_price_cents, promo_starts_at, promo_ends_at, trial_days) WHERE p.plan_id = $1 AND p.id = v.id RETURNING p.id",
    PRICE_BULK_INS = "INSERT INTO plan_prices (plan_id, name, duration_days, price_cents, currency, promo_price_cents, promo_starts_at, promo_ends_at, trial_days) SELECT $1, v.name, v.duration_days, v.price_cents, v.currency, v.promo_price_cents, v.promo_starts_at, v.promo_ends_at, v.trial_days FROM unnest($2::text[], $3::int[], $4::bigint[], $5::text[], $6::bigint[], $7::timestamptz[], $8::timestamptz[], $9::int[]) AS v(name, duration_days, price_cents, currency, promo_price_cents, promo_starts_at, promo_ends_at, trial_days) RETURNING id",
    PG_SYNC = "WITH dg AS (DELETE FROM plan_groups WHERE plan_id = $1 AND NOT (group_id = ANY($2))), dc AS (DELETE FROM plan_capacities WHERE plan_id = $1) INSERT INTO plan_groups (plan_id, group_id) SELECT $1, x FROM unnest($2::uuid[]) AS x ON CONFLICT DO NOTHING",
    PC_SYNC = "WITH dg AS (DELETE FROM plan_groups WHERE plan_id = $1) INSERT INTO plan_capacities (plan_id, capacity_bytes) VALUES ($1, $2) ON CONFLICT (plan_id) DO UPDATE SET capacity_bytes = EXCLUDED.capacity_bytes",
    PR_DEL = "DELETE FROM plan_prices WHERE plan_id = $1 AND NOT (id = ANY($2))",
);
const PLAN_SPEC: UpsertSpec = (
    "plans",
    "type, name, intro, features, is_renewable, is_enabled, sort_order",
    "id",
    false,
);

err_fns!(
    plan_nf => AppError::plan_not_found("plan not found"),
    plan_pending => AppError::conflict("PLAN_HAS_PENDING_ORDERS", "cannot modify or delete plan while pending orders exist"),
);

pub_dto! {
    #[derive(Default)] #[serde(default)] pub struct PlanPriceInput { pub id: String, pub name: String, pub duration_days: Option<i32>, pub price_cents: i64, pub currency: String, pub promo_price_cents: Option<i64>, pub promo_starts_at: Option<Ts>, pub promo_ends_at: Option<Ts>, pub trial_days: i32 }
    #[derive(Default)] #[serde(default)] pub struct PlanUpsertInput { #[serde(rename = "type")] pub plan_type: String, pub name: String, pub intro: String, pub features: Vec<String>, pub is_renewable: Option<bool>, pub is_enabled: Option<bool>, pub sort_order: i32, pub group_ids: Vec<String>, pub capacity_bytes: i64, pub prices: Vec<PlanPriceInput> }
}
const PUBLIC_PLANS_TTL: Dur = Dur::from_secs(30);
data_structs! { #[derive(Clone)] pub struct PlanService { pool: PgPool, drivers: Option<Arc<DriverFactory>>, public_cache: Arc<SnapCache<Vec<Plan>>> } }
impl_opaque_debug!(PlanService);

impl PlanService {
    pub fn new(pool: PgPool, drivers: Option<Arc<DriverFactory>>) -> Self {
        Self {
            pool,
            drivers,
            public_cache: Arc::new(SnapCache::new(PUBLIC_PLANS_TTL)),
        }
    }
    crud_fwd!(get_plan => "plans p", PLAN_COLS, plan_nf, scan_plan; create_plan, update_plan => upsert_plan(PlanUpsertInput) -> Plan);

    pub async fn list_public_plans(&self) -> Res<(Vec<Plan>, Vec<ChannelSummary>)> {
        static PUB_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            format!(
                "SELECT {PLAN_COLS} FROM plans p WHERE p.is_enabled = true ORDER BY p.sort_order ASC, p.created_at ASC LIMIT 200"
            )
        });
        let pl = self.public_cache.get_or_load(false, || async {
            sql!(map self.pool, scan_plan, PUB_SQL.as_str())
        });
        let ch = async {
            match &self.drivers {
                Some(l) => l.list_enabled_payment_channels().await.unwrap_or_default(),
                None => Vec::new(),
            }
        };
        let (pr, chs) = tokio::join!(pl, ch);
        Ok(((*pr?).clone(), chs))
    }
    pub async fn list_admin_plans(&self, page: i64, pp: i64) -> Page<Plan> {
        let (page, pp) = clamp_page(page, pp, 20, 100);
        self.list_plans(false, page, pp).await
    }
    async fn list_plans(&self, en: bool, page: i64, pp: i64) -> Page<Plan> {
        let mut p = SqlParams::new();
        if en {
            p.push_raw("p.is_enabled = true");
        }
        let fw = format!("plans p {}", p.where_sql());
        let ord = "p.sort_order ASC, p.created_at ASC";
        paged_query_ok(
            &self.pool, &fw, PLAN_COLS, ord, &mut p, page, pp, 20, 200, scan_plan,
        )
        .await
    }

    async fn upsert_plan(&self, eid: OptS<'_>, mut r: PlanUpsertInput) -> Res<Plan> {
        let pk = eid.map(|id| parse_uuid_or(id, plan_nf)).transpose()?;
        let (gc, gu) = clean_uuids(&r.group_ids, "group_id")?;
        let pid: Uuid = try_tx!(self.pool, |tx| {
            let ex = match pk {
                Some(id) => {
                    let q = format!("SELECT {PLAN_COLS} FROM plans p WHERE p.id = $1 FOR UPDATE");
                    Some(sql!(req_map tx, plan_nf, scan_plan, &q, id)?)
                }
                None => None,
            };
            let (def_ren, def_en) = ex.as_ref().map_or((true, true), |e| {
                r.plan_type = str_or(&r.plan_type, &e.plan_type);
                (e.is_renewable, e.is_enabled)
            });
            r.plan_type = normalize_target(&r.plan_type);
            (r.name, r.intro) = (r.name.trim().into(), r.intro.trim().into());
            let ok = !r.name.is_empty()
                && !r.prices.is_empty()
                && ((r.plan_type == PLAN_TYPE_GROUP && !gu.is_empty())
                    || (r.plan_type == PLAN_TYPE_CAPACITY && r.capacity_bytes > 0));
            chk(ok, "invalid plan fields or price options")?;
            for pr in &mut r.prices {
                pr.name = pr.name.trim().into();
                let ok_p = !pr.name.is_empty()
                    && pr.price_cents >= 0
                    && !pr.duration_days.is_some_and(|d| d <= 0);
                chk(ok_p, "invalid plan price option")?;
                pr.currency = str_or(&pr.currency.to_ascii_uppercase(), "CNY");
            }
            let mut seen_price_ids = HashSet::with_capacity(r.prices.len());
            for pr in &r.prices {
                let t = pr.id.trim();
                if t.is_empty() {
                    continue;
                }
                let norm = match Uuid::parse_str(t) {
                    Ok(u) => u.to_string(),
                    Err(_) => t.to_ascii_lowercase(),
                };
                if !seen_price_ids.insert(norm) {
                    return Err(verr("duplicate plan price id"));
                }
            }
            let (ren, en) = (
                r.is_renewable.unwrap_or(def_ren),
                r.is_enabled.unwrap_or(def_en),
            );
            if let (Some(e), Some(id)) = (&ex, pk)
                && mutates_terms(e, &r, ren, &gc)
                && sql!(val bool; tx, PENDING_SQL, id)?
            {
                return Err(plan_pending());
            }
            let ft = to_json_val(&r.features)?;
            let v = args!(r.plan_type, r.name, r.intro, ft, ren, en, r.sort_order);
            let pid: Uuid = upsert_by_id(&tx, pk, PLAN_SPEC, v, (None, plan_nf))
                .await?
                .get(0);
            if r.plan_type == PLAN_TYPE_GROUP {
                sql!(exec tx, PG_SYNC, pid, gu).map_err(|_| verr("invalid group_id"))?;
            } else {
                sql!(exec tx, PC_SYNC, pid, r.capacity_bytes)?;
            }
            let mut upd_by_id: HashMap<Uuid, &PlanPriceInput> = HashMap::new();
            let mut upd_order: Vec<Uuid> = Vec::new();
            let mut ins_prices: Vec<&PlanPriceInput> = Vec::new();
            for pr in &r.prices {
                if let Ok(id) = Uuid::parse_str(pr.id.trim()) {
                    if upd_by_id.insert(id, pr).is_none() {
                        upd_order.push(id);
                    }
                } else {
                    ins_prices.push(pr);
                }
            }
            let mut keep = Vec::with_capacity(r.prices.len());
            if !upd_order.is_empty() {
                let mut u_ids = Vec::with_capacity(upd_order.len());
                let mut u_names = Vec::with_capacity(upd_order.len());
                let mut u_durs = Vec::with_capacity(upd_order.len());
                let mut u_cents = Vec::with_capacity(upd_order.len());
                let mut u_curs = Vec::with_capacity(upd_order.len());
                let mut u_promo = Vec::with_capacity(upd_order.len());
                let mut u_pstart = Vec::with_capacity(upd_order.len());
                let mut u_pend = Vec::with_capacity(upd_order.len());
                let mut u_trial = Vec::with_capacity(upd_order.len());
                for &id in &upd_order {
                    let pr = upd_by_id[&id];
                    u_ids.push(id);
                    u_names.push(pr.name.as_str());
                    u_durs.push(pr.duration_days);
                    u_cents.push(pr.price_cents);
                    u_curs.push(pr.currency.as_str());
                    u_promo.push(pr.promo_price_cents);
                    u_pstart.push(pr.promo_starts_at);
                    u_pend.push(pr.promo_ends_at);
                    u_trial.push(pr.trial_days.max(0));
                }
                let updated: HashSet<Uuid> =
                    sql!(col tx, PRICE_BULK_UPD, pid, u_ids, u_names, u_durs, u_cents, u_curs, u_promo, u_pstart, u_pend, u_trial)?
                        .into_iter()
                        .collect();
                for &id in &upd_order {
                    if updated.contains(&id) {
                        keep.push(id);
                    } else {
                        ins_prices.push(upd_by_id[&id]);
                    }
                }
            }
            if !ins_prices.is_empty() {
                let mut i_names = Vec::with_capacity(ins_prices.len());
                let mut i_durs = Vec::with_capacity(ins_prices.len());
                let mut i_cents = Vec::with_capacity(ins_prices.len());
                let mut i_curs = Vec::with_capacity(ins_prices.len());
                let mut i_promo = Vec::with_capacity(ins_prices.len());
                let mut i_pstart = Vec::with_capacity(ins_prices.len());
                let mut i_pend = Vec::with_capacity(ins_prices.len());
                let mut i_trial = Vec::with_capacity(ins_prices.len());
                for pr in &ins_prices {
                    i_names.push(pr.name.as_str());
                    i_durs.push(pr.duration_days);
                    i_cents.push(pr.price_cents);
                    i_curs.push(pr.currency.as_str());
                    i_promo.push(pr.promo_price_cents);
                    i_pstart.push(pr.promo_starts_at);
                    i_pend.push(pr.promo_ends_at);
                    i_trial.push(pr.trial_days.max(0));
                }
                let inserted: Vec<Uuid> = sql!(col tx, PRICE_BULK_INS, pid, i_names, i_durs, i_cents, i_curs, i_promo, i_pstart, i_pend, i_trial)?;
                keep.extend(inserted);
            }
            sql!(exec tx, PR_DEL, pid, keep)?;
            Ok(pid)
        })?;
        self.public_cache.invalidate();
        self.get_plan(&pid.to_string()).await
    }

    /// CE-C5: Lock `plans` FOR UPDATE before checking pending orders (fences `create_order`'s FOR SHARE).
    pub async fn delete_plan(&self, id: &str) -> Res {
        let pid = parse_uuid_or(id, plan_nf)?;
        try_tx!(self.pool, |tx| {
            sql!(req tx, plan_nf, "SELECT id FROM plans WHERE id = $1 FOR UPDATE", pid)?;
            ensure!(!sql!(val bool; tx, PENDING_SQL, pid)?, plan_pending());
            sql!(exec_req tx, plan_nf, "DELETE FROM plans WHERE id = $1", pid)
        })?;
        self.public_cache.invalidate();
        Ok(())
    }
}

fn mutates_terms(ex: &Plan, inp: &PlanUpsertInput, ren: bool, gclean: &[String]) -> bool {
    ret_if!(
        inp.plan_type != ex.plan_type || ren != ex.is_renewable,
        true
    );
    if inp.plan_type == PLAN_TYPE_GROUP {
        let (mut a, mut b) = (ex.group_ids.clone(), gclean.to_vec());
        a.sort();
        b.sort();
        ret_if!(a != b, true);
    } else if inp.capacity_bytes != ex.capacity_bytes {
        return true;
    }
    ex.prices.iter().any(|ep| {
        !inp.prices.iter().any(|ip| {
            ip.id.trim() == ep.id
                && ip.duration_days == ep.duration_days
                && ip.price_cents == ep.price_cents
                && ip.currency == ep.currency
        })
    })
}

fn scan_plan(r: &Row) -> Plan {
    let prices: Vec<PlanPrice> = serde_json::from_value(r.get::<_, Value>(9)).unwrap_or_default();
    from_row!(Plan, r, 0; id, plan_type, name, intro, is_renewable, is_enabled, sort_order, created_at;
        features: decode_string_slice_json(r.get::<_, Option<Value>>(8).as_ref()),
        group_ids: r.get(10), capacity_bytes: r.get(11), prices: prices)
}
