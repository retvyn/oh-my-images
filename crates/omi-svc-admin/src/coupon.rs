use std::str::FromStr;

use omi_core::model::{Coupon, CouponDiscountType};
use omi_core::policy;

use crate::util::*;

pub(crate) const COUPON_COLS: &str = "id::text, code, discount_type, discount_value, max_uses, used_count, valid_from, valid_until, is_enabled, created_at, applicable_plans";
const COUPON_SPEC: UpsertSpec = (
    "coupons",
    "code, discount_type, discount_value, max_uses, applicable_plans, valid_from, valid_until, is_enabled, target_user_ids",
    COUPON_COLS,
    false,
);
const COUPON_BY_CODE: &str = "SELECT id::text, code, discount_type, discount_value, max_uses, used_count, valid_from, valid_until, is_enabled, created_at, applicable_plans FROM coupons WHERE UPPER(code) = $1";
const COUPON_Q: PageSpec = ("coupons", COUPON_COLS, "created_at DESC");

err_fns!(
    coupon_nf => AppError::coupon_not_found("coupon not found"),
    coupon_dup => AppError::coupon_exists("coupon code already exists"),
);

pub_dto! {
    #[derive(Default)] #[serde(default)] pub struct CouponUpsertInput { pub code: String, pub discount_type: String, pub discount_value: i64, pub max_uses: Option<i32>, pub applicable_plans: Option<Vec<String>>, pub target_user_ids: Option<Vec<String>>, pub valid_from: Option<Ts>, pub valid_until: Option<Ts>, pub is_enabled: Option<bool> }
}
data_structs! { #[derive(Clone)] pub struct CouponService { pool: PgPool } }
impl_opaque_debug!(CouponService);

impl CouponService {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
    crud_fwd!(get_coupon => "coupons", COUPON_COLS, coupon_nf, scan_coupon; create_coupon, update_coupon => upsert_coupon(CouponUpsertInput) -> Coupon; delete_coupon => "coupons");

    pub async fn list_coupons(&self, q: &str, page: i64, pp: i64) -> Page<Coupon> {
        let mut p = SqlParams::new();
        p.push_like(q, |i| format!("code ILIKE ${i}"));
        paged(&self.pool, COUPON_Q, &mut p, (page, pp), scan_coupon).await
    }
    pub async fn get_coupon_by_code(&self, code: &str) -> Res<Coupon> {
        let norm = code.trim().to_ascii_uppercase();
        ensure!(!norm.is_empty(), coupon_nf());
        sql!(req_map self.pool, coupon_nf, scan_coupon, COUPON_BY_CODE, norm)
    }

    async fn upsert_coupon(&self, eid: OptS<'_>, mut r: CouponUpsertInput) -> Res<Coupon> {
        let (mut def_en, mut pk) = (true, None);
        if let Some(id) = eid {
            let ex = self.get_coupon(id).await?;
            r.code = str_or(&r.code, &ex.code);
            r.discount_type = str_or(&r.discount_type, &ex.discount_type);
            if r.discount_value == 0 {
                r.discount_value = ex.discount_value;
            }
            r.applicable_plans.get_or_insert(ex.applicable_plans);
            (def_en, pk) = (ex.is_enabled, Some(parse_uuid_or(id, coupon_nf)?));
        }
        r.code = r.code.trim().to_ascii_uppercase();
        r.discount_type = normalize_target(&r.discount_type);
        let dtype = CouponDiscountType::from_str(&r.discount_type).ok();
        let bad_d = matches!((r.valid_from, r.valid_until), (Some(f), Some(u)) if u < f);
        let ok = !r.code.is_empty()
            && r.code.len() <= 64
            && dtype.is_some()
            && r.discount_value > 0
            && (dtype != Some(CouponDiscountType::Percent) || r.discount_value <= 99)
            && !r.max_uses.is_some_and(|m| m <= 0)
            && !bad_d;
        chk(ok, "invalid coupon parameters")?;
        let (app, en, targets) = (
            to_json_val(&r.applicable_plans.unwrap_or_default())?,
            r.is_enabled.unwrap_or(def_en),
            to_json_val(&r.target_user_ids.unwrap_or_default())?,
        );
        let v = args!(
            r.code,
            r.discount_type,
            r.discount_value,
            r.max_uses,
            app,
            r.valid_from,
            r.valid_until,
            en,
            targets
        );
        Ok(scan_coupon(
            &pool_upsert(
                &self.pool,
                pk,
                COUPON_SPEC,
                v,
                (Some(coupon_dup), coupon_nf),
            )
            .await?,
        ))
    }

    pub async fn evaluate_coupon(
        &self,
        code: &str,
        pid: &str,
        cents: i64,
        now: Ts,
    ) -> Res<(Option<Coupon>, i64, String)> {
        self.evaluate_coupon_for_user(code, pid, cents, None, now)
            .await
    }

    pub async fn evaluate_coupon_for_user(
        &self,
        code: &str,
        pid: &str,
        cents: i64,
        uid_opt: OptS<'_>,
        now: Ts,
    ) -> Res<(Option<Coupon>, i64, String)> {
        let norm = code.trim().to_ascii_uppercase();
        if norm.is_empty() {
            return Ok((None, 0, "coupon code not found".into()));
        }
        let q =
            format!("SELECT {COUPON_COLS}, target_user_ids FROM coupons WHERE UPPER(code) = $1");
        let Some(row) = sql!(opt self.pool, &q, norm)? else {
            return Ok((None, 0, "coupon code not found".into()));
        };
        let c = scan_coupon(&row);
        let targets = decode_string_slice_json(row.get::<_, Option<Value>>(11).as_ref());
        if !targets.is_empty() && !uid_opt.is_some_and(|u| targets.iter().any(|t| t == u.trim())) {
            return Ok((None, 0, "coupon is restricted to targeted users".into()));
        }
        let (d, why) = policy::compute_coupon_discount(&c, pid, cents, now);
        Ok(match why {
            None => (Some(c), d, String::new()),
            Some(w) => (None, 0, w),
        })
    }
}

pub(crate) fn scan_coupon(r: &Row) -> Coupon {
    from_row!(Coupon, r, 0; id, code, discount_type, discount_value, max_uses, used_count, valid_from, valid_until, is_enabled, created_at;
        applicable_plans: decode_string_slice_json(r.get::<_, Option<Value>>(10).as_ref()))
}
