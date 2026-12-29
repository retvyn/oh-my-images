use super::*;

impl OrderService {
    pub async fn preview_order(&self, pid: &str, ppid: &str, code: &str) -> Res<OrderPreview> {
        self.preview_order_for_user(pid, ppid, code, None).await
    }

    pub async fn preview_order_for_user(
        &self,
        pid: &str,
        ppid: &str,
        code: &str,
        uid_opt: OptS<'_>,
    ) -> Res<OrderPreview> {
        let (pu, ppu) = (parse_uuid_or(pid, plan_nf)?, parse_uuid_or(ppid, price_nf)?);
        let (plan, pr) = load_plan_price(&self.pool, pu, ppu, true, false).await?;
        let (mut valid, mut cc, mut disc, mut msg) = (false, String::new(), 0, String::new());
        if !code.trim().is_empty() {
            match self
                .coupons
                .evaluate_coupon_for_user(
                    code.trim(),
                    &plan.id,
                    pr.price_cents,
                    uid_opt,
                    Utc::now(),
                )
                .await?
            {
                (Some(c), d, _) => (valid, cc, disc) = (true, c.code, d),
                (None, _, m) => msg = m,
            }
        }
        let pay = (pr.price_cents - disc).max(0);
        Ok(OrderPreview {
            plan_id: plan.id,
            plan_price_id: pr.id,
            amount_cents: pr.price_cents,
            discount_cents: disc,
            payable_cents: pay,
            currency: pr.currency,
            coupon_valid: valid,
            coupon_code: cc,
            message: msg,
        })
    }

    pub async fn create_order(&self, u: &str, p: &str, pp: &str, c: &str) -> Res<Order> {
        self.create_order_with_idempotency(u, p, pp, c, None).await
    }

    /// CE-C1/C2/C3/C5: `L1a(idem) -> L1b(sub_lifecycle) -> plans(FOR SHARE) -> L4(coupons) -> L7(users)`.
    pub async fn create_order_with_idempotency(
        &self,
        u: &str,
        p: &str,
        pp: &str,
        c: &str,
        k: OptS<'_>,
    ) -> Res<Order> {
        // PAY-01: normalize coupon_code (trim + uppercase) before hashing for idempotency.
        let (uid, now, p, pp, code_norm) = (
            user_uuid(u)?,
            Utc::now(),
            p.trim(),
            pp.trim(),
            c.trim().to_ascii_uppercase(),
        );
        let idem = if k.is_some() {
            let body = json!({ "plan_id": p, "plan_price_id": pp, "coupon_code": code_norm });
            IdemCtx::parse("create_order", uid.to_string(), k, &body, now)?
        } else {
            None
        };
        ensure_months(&self.pool, now, &["orders_hot"]).await?;
        let (order, notif) = try_tx!(self.pool, |tx| {
            if let Some(c) =
                IdemCtx::lock_tx::<Order>(idem.as_ref(), &tx, sub_lock_key(uid), IDEM_CONFLICT_MSG)
                    .await?
            {
                return Ok((c, None));
            }
            let (pid, ppid) = (parse_uuid_or(p, plan_nf)?, parse_uuid_or(pp, price_nf)?);
            let (plan, pr) = load_plan_price(&tx, pid, ppid, true, true).await?;
            ensure!(
                plan.is_renewable || !has_active_sub(&tx, uid, &plan, now, true).await?,
                non_renew()
            );
            let (mut cid, mut disc) = (None, 0i64);
            if !code_norm.is_empty() {
                let q = format!(
                    "SELECT {COUPON_COLS}, target_user_ids FROM coupons WHERE UPPER(code) = $1 FOR UPDATE"
                );
                let cu_nf = || AppError::coupon_invalid("coupon not found");
                let cr = sql!(opt tx, &q, code_norm)?.ok_or_else(cu_nf)?;
                let cp = scan_coupon(&cr);
                let targets = decode_string_slice_json(cr.get::<_, Option<Value>>(11).as_ref());
                if !targets.is_empty() && !targets.iter().any(|t| t == &uid.to_string()) {
                    return Err(AppError::coupon_invalid(
                        "coupon is restricted to targeted users",
                    ));
                }
                let (d, why) = compute_coupon_discount(&cp, &plan.id, pr.price_cents, now);
                if let Some(why) = why {
                    return Err(AppError::coupon_invalid(format!("coupon invalid: {why}")));
                }
                let cu = parse_uuid_or(&cp.id, || AppError::coupon_not_found("coupon not found"))?;
                sql!(exec tx, CP_INC, cu)?;
                (cid, disc) = (Some(cu), d);
            }
            sql!(exec tx, USER_LK, uid)?;
            let (amt, cur, pay) = (pr.price_cents, &pr.currency, (pr.price_cents - disc).max(0));
            let tno = generate_prefixed_no("OMI", now, "%Y%m%d%H%M%S", 5);
            let (exp, st, paid) = (
                now + Duration::minutes(30),
                if pay == 0 { ST_PAID } else { ST_PEND },
                (pay == 0).then_some(now),
            );
            let r = sql!(one tx, ORDER_INS, tno, uid, pid, ppid, cid, amt, disc, pay, cur, st, paid, exp, now)?;
            let order = scan_order(&r, Vec::new());
            let mut notif = None;
            if pay == 0 {
                let oid = parse_uuid_or(&order.id, order_nf)?;
                grant_entitlements_tx(&tx, oid, uid, &plan, &pr, now).await?;
                notif = Some((
                    uid,
                    json!({ "trade_no": order.trade_no, "plan_name": plan.name, "amount": 0, "currency": cur }),
                ));
            }
            if let Some(ref idc) = idem {
                IdemCtx::store_opt(Some(idc), &tx, &to_json_val(&order)?).await?;
            }
            Ok((order, notif))
        })?;
        if let Some((nu, payload)) = notif {
            insert_notification_best_effort(&self.pool, nu, "order_paid", &payload, now).await;
        }
        Ok(order)
    }

    /// CE-C3 & CE-C4: `L2(orders_hot) -> L3(order_payments_hot) -> L4(coupons)`.
    /// PAY-10/13: Idempotent when already `cancelled`.
    pub async fn cancel_order(&self, uid: &str, tno: &str, is_admin: bool) -> Res {
        let now = Utc::now();
        try_tx!(self.pool, |tx| {
            let ho = load_hot_tno(&tx, tno).await?;
            ensure!(
                is_admin || ho.user_id.to_string() == uid,
                AppError::order_forbidden()
            );
            ret_if!(ho.status == ST_CANC, Ok(()));
            ensure!(can_trans(&ho.status, OrderStatus::Cancelled), not_payable());
            ensure!(!sql!(val bool; tx, CAP_BUSY, ho.id, now)?, cap_busy());
            close_hot(&tx, &ho, ST_CANC, true).await
        })
    }

    pub async fn initiate_payment(
        &self,
        u: &str,
        t: &str,
        d: &str,
        r: &str,
        ip: &str,
        fb: &str,
    ) -> Res<PayInitResult> {
        let inp = InitiatePaymentInput {
            user_id: u,
            trade_no: t,
            driver_id: d,
            return_url: r,
            client_ip: ip,
            fallback_base_url: fb,
            idempotency_key: None,
        };
        self.initiate_payment_with_idempotency(inp).await
    }

    /// PAY-02 & CE-C2: Persists `'initiating'` with a deterministic `payment_no` in a short tx
    /// under `orders_hot FOR UPDATE`, then releases the PG connection before calling `gw.initiate`.
    pub async fn initiate_payment_with_idempotency(
        &self,
        inp: InitiatePaymentInput<'_>,
    ) -> Res<PayInitResult> {
        self.initiate_payment_with_channel(inp, None).await
    }

    pub async fn initiate_payment_with_channel(
        &self,
        inp: InitiatePaymentInput<'_>,
        sub_channel: OptS<'_>,
    ) -> Res<PayInitResult> {
        let (tno, did, rurl, now) = (
            inp.trade_no.trim(),
            inp.driver_id.trim(),
            inp.return_url.trim(),
            Utc::now(),
        );
        let sub_ch = sub_channel.map(str::trim).filter(|s| !s.is_empty());
        let duid = parse_uuid_or(did, bad_driver)?;
        let idem = if inp.idempotency_key.is_some() {
            let body = json!({ "trade_no": tno, "driver_id": did, "return_url": rurl, "sub_channel": sub_ch.unwrap_or("") });
            IdemCtx::parse(
                "initiate_payment",
                inp.user_id.trim(),
                inp.idempotency_key,
                &body,
                now,
            )?
        } else {
            None
        };
        let (gw, prov, opts) = self.drivers.payment_gateway_for_driver_id(did).await?;
        let base = self.base_url(inp.fallback_base_url).await;
        ensure_months(&self.pool, now, &["order_payments_hot"]).await?;
        let pay_k = fnv1a_64(format!("omi:pay-init:{tno}").as_bytes()) as i64;
        let opts_ref = &opts;
        let prov_ref = &prov;
        let plan = try_tx!(self.pool, |tx| {
            if let Some(c) =
                IdemCtx::lock_tx::<PayInitResult>(idem.as_ref(), &tx, pay_k, IDEM_CONFLICT_MSG)
                    .await?
            {
                ret_if!(c.validate_invariants().is_ok(), Ok(InitPlan::Done(c)));
                return Err(AppError::internal(
                    "IDEMPOTENCY_CORRUPT_PAYLOAD",
                    "stored payment initiation response failed validation",
                ));
            }
            let ho = load_hot_tno(&tx, tno).await?;
            ensure!(
                ho.user_id.to_string() == inp.user_id,
                AppError::order_forbidden()
            );
            ret_if!(
                ho.status == ST_PAID,
                Ok(InitPlan::Done(PayInitResult::paid("", "", ho.expires_at)))
            );
            ensure!(can_trans(&ho.status, OrderStatus::Paid), not_payable());
            if now > ho.expires_at {
                if !sql!(val bool; tx, CAP_BUSY, ho.id, now)? {
                    close_hot(&tx, &ho, ST_EXP, true).await?;
                }
                return Err(AppError::order_expired("order has expired"));
            }
            let rows = sql!(all tx, PAY_LK_ALL, ho.id)?;
            let mut same_initiating: Option<(Uuid, Ts, String, bool, bool)> = None;
            let mut same_initiated_reuse: Option<Value> = None;
            let mut other_active_init = false;
            let mut prior_same_driver = 0usize;
            for r in &rows {
                let (rid, rst, rdrv, rpno, rts, rcap, rraw): (
                    Uuid,
                    String,
                    Uuid,
                    String,
                    Ts,
                    String,
                    Value,
                ) = (
                    r.get(0),
                    r.get(1),
                    r.get(2),
                    r.get(3),
                    r.get(4),
                    r.get(5),
                    r.get(6),
                );
                let eff_cap = if !rcap.is_empty() {
                    rcap.as_str()
                } else {
                    rraw.get("capture_state")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                };
                if rst == PAY_OK || is_active_capture_state(eff_cap) {
                    return Err(cap_busy());
                }
                if rdrv == duid {
                    prior_same_driver += 1;
                    if rst == PAY_INIT
                        && same_initiated_reuse.is_none()
                        && let Some(iv) = rraw.get("init_result")
                        && let Ok(reused) = serde_json::from_value::<PayInitResult>(iv.clone())
                        && reused.validate_invariants().is_ok()
                    {
                        same_initiated_reuse = Some(iv.clone());
                    } else if rst == PAY_INITIATING && same_initiating.is_none() {
                        let claimed_at =
                            parse_rfc3339_opt(rraw.get("init_claimed_at")).unwrap_or(rts);
                        let amb = rraw
                            .get("init_ambiguous")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let stale = (now - claimed_at).num_seconds() >= INIT_CLAIM_TTL_SECS;
                        same_initiating = Some((rid, rts, rpno, amb, stale));
                    }
                } else if rst == PAY_INITIATING {
                    let claimed_at = parse_rfc3339_opt(rraw.get("init_claimed_at")).unwrap_or(rts);
                    let amb = rraw
                        .get("init_ambiguous")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !amb && (now - claimed_at).num_seconds() < INIT_CLAIM_TTL_SECS {
                        other_active_init = true;
                    }
                }
            }
            ensure!(!other_active_init, init_busy());
            if let Some(iv) = same_initiated_reuse {
                IdemCtx::store_opt(idem.as_ref(), &tx, &iv).await?;
                let reused: PayInitResult =
                    serde_json::from_value(iv).map_err(ierr("JSON_ERROR"))?;
                return Ok(InitPlan::Done(reused));
            }
            let amt = compute_gateway_expected_cents(ho.payable_cents, opts_ref);
            let cur = opt_string(opts_ref, "currency", &ho.currency).to_ascii_uppercase();
            let subj = sql!(opt_val String; tx, PLAN_NAME_SEL, ho.plan_id)?
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Oh-My-Images Plan".into());
            // Close prior initiated / stale initiating rows for other drivers.
            sql!(exec tx, PAY_CLOSE_OTHER_DRV, ho.id, duid)?;
            let (aid, att_ts, pno) = if let Some((rid, rts, rpno, amb, stale)) = same_initiating {
                ensure!(amb || stale, init_busy());
                let patch = json!({
                    "expected_currency": cur.trim(),
                    "init_claimed_at": now.to_rfc3339(),
                    "init_ambiguous": false,
                });
                sql!(exec tx, PAY_INIT_RECLAIM, rid, patch, rts)?;
                (rid, rts, rpno)
            } else {
                let pno = deterministic_payment_no(ho.id, duid, prior_same_driver);
                let raw0 = json!({
                    "expected_currency": cur.trim(),
                    "init_claimed_at": now.to_rfc3339(),
                    "init_ambiguous": false,
                });
                let rid: Uuid = sql!(val tx, PAY_INS, ho.id, tno, pno, duid, prov_ref, amt, PAY_INITIATING, raw0, now)?;
                (rid, now, pno)
            };
            Ok(InitPlan::Call(InitClaim {
                aid,
                att_ts,
                pno,
                subj,
                expires_at: ho.expires_at,
                expected_cents: amt,
                currency: cur,
            }))
        })?;
        let claim = match plan {
            InitPlan::Done(res) => return Ok(res),
            InitPlan::Call(c) => c,
        };
        let ret = if rurl.is_empty() || matches!(prov.as_str(), "paypal_v2" | "paypal") {
            format!(
                "{base}/api/v1/payments/return/{did}?trade_no={tno}&payment_no={}",
                claim.pno
            )
        } else {
            rurl.into()
        };
        let df_n = format!("{base}/api/v1/payments/notify/{did}");
        let req = PayInitRequest {
            trade_no: tno.into(),
            payment_no: claim.pno.clone(),
            subject: claim.subj,
            currency: claim.currency.clone(),
            notify_url: opt_string(&opts, "notify_url", &df_n),
            return_url: ret,
            client_ip: inp.client_ip.into(),
            amount_cents: claim.expected_cents,
        };
        let r = match gw.initiate_for_channel(&req, sub_ch).await {
            Ok(r) => r,
            Err(e) => {
                let amb = is_ambiguous_driver_err(&e);
                let patch = json!({
                    "init_ambiguous": amb,
                    "init_error": e.to_string(),
                    "init_failed_at": Utc::now().to_rfc3339(),
                });
                if let Err(db_err) = sql!(
                    exec self.pool,
                    PAY_INIT_FAIL,
                    claim.aid,
                    "",
                    Some(&patch),
                    amb,
                    claim.att_ts
                ) {
                    warn!(attempt_id = %claim.aid, err = %db_err, "record payment init failure failed");
                }
                return Err(map_driver_err(e));
            }
        };
        let built = PayInitResult::try_from_gateway(
            claim.pno.clone(),
            prov,
            &r.pay_url,
            &r.qr_code,
            &r.form_html,
            claim.expires_at,
        );
        let res = match built {
            Ok(v) => v,
            Err(w) => {
                let patch = json!({ "init_ambiguous": false, "init_error": w });
                if let Err(db_err) = sql!(
                    exec self.pool,
                    PAY_INIT_FAIL,
                    claim.aid,
                    r.gateway_trade_no,
                    Some(&patch),
                    false,
                    claim.att_ts
                ) {
                    warn!(attempt_id = %claim.aid, err = %db_err, "record invalid checkout action failure failed");
                }
                return Err(AppError::bad_gateway("PAYMENT_INIT_INVALID_ACTION", w));
            }
        };
        let rval = to_json_val(&res)?;
        let meta = json!({
            "expected_currency": claim.currency.trim(),
            "init_result": rval,
            "init_ambiguous": false,
        });
        let gwn = r.gateway_trade_no;
        try_tx!(self.pool, |tx| {
            let updated = sql!(exec tx, PAY_INIT_DONE, claim.aid, gwn, Some(&meta), claim.att_ts)?;
            if updated == 0 {
                let cur_st = sql!(opt_val String; tx, PAY_ST_SEL, claim.aid)?.unwrap_or_default();
                ensure!(
                    cur_st == PAY_OK || cur_st == PAY_INIT,
                    AppError::internal(
                        "PAYMENT_ATTEMPT_PERSIST_FAILED",
                        "failed to persist initiated payment attempt",
                    )
                );
            }
            IdemCtx::store_opt(idem.as_ref(), &tx, &rval).await?;
            Ok(())
        })?;
        Ok(res)
    }
}
