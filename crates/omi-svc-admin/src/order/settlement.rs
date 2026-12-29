use super::*;

impl OrderService {
    pub async fn handle_payment_webhook(&self, did_s: &str, req: &WebhookRequest) -> Res<WhRes> {
        let duid = parse_uuid_or(did_s, bad_driver)?;
        let (gw, prov, _) = self.drivers.payment_gateway_for_driver_id(did_s).await?;
        let v = gw.verify_webhook(req).await.map_err(map_driver_err)?;
        // PAY-05: Ignored events (e.g. charge.updated / charge.refunded) ack 200 without lookup or DB mutation.
        if v.status == V_IGN && !v.needs_capture {
            return Ok(WhRes {
                ack_body: v.ack_body,
                ack_content_type: v.ack_content_type,
                order_status: String::new(),
                payment_status: String::new(),
                trade_no: String::new(),
                payment_no: v.payment_no,
            });
        }
        let pa = self.find_att(&v.payment_no, &v.gateway_trade_no).await?;
        ensure!(pa.att.driver_id == did_s, AppError::driver_mismatch());
        if !v.payment_no.trim().is_empty() && v.payment_no.trim() != pa.att.payment_no {
            let rv = Value::Object(v.raw.clone());
            return pa
                .fail_locked(&self.pool, "webhook_payment_no_mismatch", &rv, bind_err())
                .await;
        }
        let eid = ["notify_id", "event_id", "id"]
            .iter()
            .find_map(|k| opt_trim(v.raw.get(*k).and_then(Value::as_str)))
            .or_else(|| {
                ["paypal-transmission-id", "x-webhook-id", "x-event-id"]
                    .iter()
                    .find_map(|h| opt_trim(req.header(h)))
            });
        let sha = |s: &str| format!("sha256:{}", crypto::sha256_hex(s.as_bytes()));
        let raw_dk = match eid {
            Some(e) => format!("evt:{prov}:{e}:{}", v.status),
            None => sha(&format!(
                "{prov}|{}|{}|{}|{}",
                pa.att.payment_no.trim(),
                v.status.trim(),
                v.gateway_trade_no.trim(),
                v.needs_capture
            )),
        };
        let dkey = if raw_dk.len() <= 192 {
            raw_dk
        } else {
            sha(&raw_dk)
        };
        if let Some(c) = self.find_wh(duid, &dkey).await? {
            return Ok(c);
        }
        let (ack_body, ack_ct) = (v.ack_body.clone(), v.ack_content_type.clone());
        let mut v_mut = v;
        let (ost, pst) = self
            .process_webhook_event(&prov, gw.as_ref(), &pa, &mut v_mut)
            .await?;
        let res = WhRes {
            ack_body,
            ack_content_type: ack_ct,
            order_status: ost,
            payment_status: pst,
            trade_no: pa.att.trade_no.clone(),
            payment_no: pa.att.payment_no.clone(),
        };
        self.record_wh(duid, &dkey, &res).await;
        Ok(res)
    }

    async fn process_webhook_event(
        &self,
        prov: &str,
        gw: &dyn PaymentGateway,
        pa: &PayAtt,
        v: &mut WebhookVerification,
    ) -> Res<(String, String)> {
        if v.needs_capture {
            let ag = opt_trim(pa.att.gateway_trade_no.as_deref()).unwrap_or("");
            let cg = v.gateway_trade_no.trim();
            if !ag.is_empty() && !cg.is_empty() && !pa.matches_gw(cg) {
                let rv = Value::Object(v.raw.clone());
                return pa
                    .fail_locked(
                        &self.pool,
                        "webhook_gateway_order_mismatch",
                        &rv,
                        bind_err(),
                    )
                    .await;
            }
            let (_, ost, pst) = self
                .capture_paypal(gw, pa, &v.gateway_trade_no, "capture", Some(&v.raw))
                .await?;
            return Ok((ost, pst));
        }
        // F-03: Never allow an unmapped/late webhook payload to inject or overwrite capture_state.
        v.raw.remove("capture_state");
        if !pa.cur.is_empty() {
            v.raw
                .insert("expected_currency".into(), pa.cur.clone().into());
        }
        let rv = Value::Object(v.raw.clone());
        let gwn = &v.gateway_trade_no;
        match v.status.as_str() {
            V_CLOSED | V_FAIL => {
                let s = if v.status == V_FAIL {
                    PAY_FAIL
                } else {
                    PAY_CLOSED
                };
                pa.merge_safe(&self.pool, Some(s), gwn, &rv, true).await?;
                Ok((ST_PEND.into(), s.into()))
            }
            V_PEND => {
                // F-03 / PAY-05: JSONB merge, guarded so succeeded & active-capture rows are never overwritten.
                let patch = json!({ "last_pending_callback": rv });
                pa.merge_safe(&self.pool, None, gwn, &patch, true).await?;
                Ok((ST_PEND.into(), PAY_INIT.into()))
            }
            V_PAID => {
                let vr = pa
                    .verify(&self.pool, v.actual_cents, &v.currency, "webhook", &rv)
                    .await;
                if let Err(err) = vr {
                    if err.code == "AMOUNT_MISMATCH" {
                        warn!(provider = %prov, payment_no = %pa.att.payment_no, "amount mismatch");
                    }
                    return Err(err);
                }
                self.settle_order(pa, gwn, v.actual_cents, &rv).await
            }
            _ => Ok((String::new(), pa.att.status.clone())),
        }
    }

    pub async fn handle_payment_return(
        &self,
        did_s: &str,
        q: &BTreeMap<String, String>,
        fb: &str,
    ) -> Res<RetRes> {
        let (gw, prov, _) = self.drivers.payment_gateway_for_driver_id(did_s).await?;
        let g = |k: &str| q.get(k).map(|s| s.trim()).unwrap_or("");
        let (mut tno, tok, mut pno, base) = (
            g("trade_no").to_string(),
            g("token"),
            str_or(g("payment_no"), g("out_trade_no")),
            self.base_url(fb).await,
        );
        let (ost, captured) = if matches!(prov.as_str(), "paypal_v2" | "paypal") && !tok.is_empty()
        {
            let (duid, pa) = (
                parse_uuid_or(did_s, bad_driver)?,
                self.find_att(&pno, tok).await?,
            );
            ensure!(pa.att.driver_id == did_s, AppError::driver_mismatch());
            let dkey = format!("return:paypal:{}:{tok}", pa.att.payment_no);
            let (ost, cap) = if let Some(prev) = self.find_wh(duid, &dkey).await? {
                (str_or(&prev.order_status, ST_PAID), false)
            } else {
                if !pa.matches_gw(tok) {
                    let ag = opt_trim(pa.att.gateway_trade_no.as_deref()).unwrap_or("");
                    let b = json!({ "query_token": tok, "attempt_gateway": ag });
                    return pa
                        .fail_locked(&self.pool, "return_token_mismatch", &b, bind_err())
                        .await;
                }
                match self
                    .capture_paypal(gw.as_ref(), &pa, tok, "return_capture", None)
                    .await
                {
                    Ok((c, ost, pst)) => {
                        let w = WhRes {
                            order_status: ost.clone(),
                            payment_status: pst,
                            trade_no: pa.att.trade_no.clone(),
                            payment_no: pa.att.payment_no.clone(),
                            ..Default::default()
                        };
                        self.record_wh(duid, &dkey, &w).await;
                        (ost, c)
                    }
                    Err(err) => {
                        // Redirect cleanly with actual terminal status if the order is already closed.
                        let cur = sql!(opt_val String; self.pool, ORD_ST_SEL, pa.att.trade_no)?
                            .unwrap_or_default();
                        if matches!(cur.as_str(), ST_CANC | ST_EXP | ST_REFUND | ST_PAID) {
                            (cur, false)
                        } else {
                            return Err(err);
                        }
                    }
                }
            };
            (tno, pno) = (pa.att.trade_no, pa.att.payment_no);
            (ost, cap)
        } else {
            if tno.is_empty()
                && !pno.is_empty()
                && let Ok(pa) = self.find_att(&pno, "").await
            {
                tno = pa.att.trade_no;
            }
            let st = if tno.is_empty() {
                String::new()
            } else {
                sql!(opt_val String; self.pool, ORD_ST_SEL, tno)?.unwrap_or_default()
            };
            (str_or(&st, ST_PEND), false)
        };
        let redirect_url = format!("{base}/orders?trade_no={tno}&status={ost}");
        Ok(RetRes {
            redirect_url,
            trade_no: tno,
            payment_no: pno,
            order_status: ost,
            captured,
        })
    }

    /// F-04 / PAY-04 & CE-C4: Transitions dedicated `capture_state` column in a short tx
    /// (`NULL | 'capture_failed' -> 'capturing'`), releases PG conn across `gw.capture`,
    /// never re-calls `gw.capture` when `'captured'`, and fences ambiguous errors as `'capture_uncertain'`.
    async fn capture_paypal(
        &self,
        gw: &dyn PaymentGateway,
        pa: &PayAtt,
        gw_oid: &str,
        pfx: &str,
        extra: Option<&JMap>,
    ) -> Res<(bool, String, String)> {
        let oid = parse_uuid_or(&pa.att.order_id, order_nf)?;
        let did = Uuid::parse_str(&pa.att.driver_id).ok();
        ensure!(!gw_oid.trim().is_empty(), AppError::capture_failed());
        let cap_k = fnv1a_64(format!("omi:paypal-capture:{oid}").as_bytes()) as i64;
        let now = Utc::now();
        let plan = try_tx!(self.pool, |tx| {
            xact_lock(&tx, cap_k).await?;
            let ho = load_hot_id(&tx, oid, true).await?;
            ret_if!(ho.status == ST_PAID, Ok(CapturePlan::AlreadySettled));
            ensure!(ho.status == ST_PEND, not_payable());
            let rows = sql!(all tx, PAY_LK_ALL, oid)?;
            ret_if!(
                rows.iter().any(|r| r.get::<_, String>(1) == PAY_OK),
                Ok(CapturePlan::AlreadySettled)
            );
            let Some(mine) = rows.iter().find(|r| r.get::<_, Uuid>(0) == pa.uid) else {
                return Err(not_payable());
            };
            let mst: String = mine.get(1);
            ensure!(mst == PAY_INIT || mst == PAY_INITIATING, not_payable());
            let mcap: String = mine.get(5);
            let mraw: Value = mine.get(6);
            let mgw: String = mine.get(7);
            match mcap.as_str() {
                CAP_CAPTURED => {
                    let cents = mraw
                        .get("captured_cents")
                        .and_then(Value::as_i64)
                        .unwrap_or(pa.att.expected_cents);
                    let currency = mraw
                        .get("captured_currency")
                        .and_then(Value::as_str)
                        .unwrap_or(&pa.cur)
                        .to_string();
                    let eff_gw = mraw
                        .get("captured_gateway_trade_no")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| (!mgw.is_empty()).then_some(mgw.as_str()))
                        .unwrap_or(gw_oid)
                        .to_string();
                    return Ok(CapturePlan::SettleExisting {
                        cents,
                        currency,
                        eff_gw,
                        raw: mraw,
                    });
                }
                CAP_CAPTURING => {
                    let started =
                        parse_rfc3339_opt(mraw.get("capture_started_at")).unwrap_or(pa.ts);
                    if (now - started).num_seconds() >= CAPTURE_CLAIM_TTL_SECS {
                        let patch = json!({
                            "capture_state": CAP_UNCERTAIN,
                            "capture_timed_out_at": now.to_rfc3339(),
                        });
                        sql!(exec tx, PAY_SET_CAP, pa.uid, CAP_UNCERTAIN, "", Some(&patch), pa.ts)?;
                    }
                    return Err(cap_busy());
                }
                CAP_UNCERTAIN => return Err(cap_busy()),
                _ => {}
            }
            let patch = Value::Object(cap_meta(
                CAP_CAPTURING,
                gw_oid,
                "",
                json!({ "capture_started_at": now.to_rfc3339() }),
            ));
            sql!(exec tx, PAY_SET_CAP, pa.uid, CAP_CAPTURING, gw_oid, Some(&patch), pa.ts)?;
            Ok(CapturePlan::CallGateway)
        })?;
        match plan {
            CapturePlan::AlreadySettled => {
                let pst = sql!(opt_val String; self.pool, PAY_ST_SEL, pa.uid)?
                    .unwrap_or_else(|| PAY_OK.into());
                return Ok((false, ST_PAID.into(), pst));
            }
            CapturePlan::SettleExisting {
                cents,
                currency,
                eff_gw,
                raw,
            } => {
                pa.verify(&self.pool, cents, &currency, pfx, &raw).await?;
                let (ost, pst) = self.settle_order(pa, &eff_gw, cents, &raw).await?;
                return Ok((false, ost, pst));
            }
            CapturePlan::CallGateway => {}
        }
        // PG connection is released while invoking PayPal capture API.
        let cap = match gw.capture(gw_oid).await {
            Ok(c) if c.succeeded => c,
            Ok(c) => {
                let patch = json!({
                    "capture_state": CAP_FAILED,
                    "capture_failed_at": Utc::now().to_rfc3339(),
                    "capture_response": c.raw,
                });
                if let Err(e) = sql!(
                    exec self.pool,
                    PAY_SET_CAP,
                    pa.uid,
                    CAP_FAILED,
                    "",
                    Some(&patch),
                    pa.ts
                ) {
                    warn!(payment_id = %pa.uid, err = %e, "mark capture failed status failed");
                }
                return Err(AppError::capture_failed());
            }
            Err(err) if is_already_captured_err(&err) => {
                // Re-check whether an async webhook already settled the order.
                if let Ok(ho) = load_hot_id(&self.pool, oid, false).await
                    && ho.status == ST_PAID
                {
                    let pst = sql!(opt_val String; self.pool, PAY_ST_SEL, pa.uid)?
                        .unwrap_or_else(|| PAY_OK.into());
                    return Ok((false, ST_PAID.into(), pst));
                }
                let patch = json!({
                    "capture_state": CAP_UNCERTAIN,
                    "capture_error": "ORDER_ALREADY_CAPTURED",
                    "capture_updated_at": Utc::now().to_rfc3339(),
                });
                if let Err(e) = sql!(
                    exec self.pool,
                    PAY_SET_CAP,
                    pa.uid,
                    CAP_UNCERTAIN,
                    gw_oid,
                    Some(&patch),
                    pa.ts
                ) {
                    warn!(payment_id = %pa.uid, err = %e, "mark capture uncertain failed");
                }
                if let Err(e) = enqueue_reconciliation_tx(
                    &self.pool,
                    Some(oid),
                    &pa.att.trade_no,
                    &pa.att.payment_no,
                    did,
                    gw_oid,
                    "order_already_captured",
                    pa.att.expected_cents,
                    &pa.cur,
                    &patch,
                )
                .await
                {
                    warn!(payment_id = %pa.uid, err = %e, "enqueue capture reconciliation failed");
                }
                return Err(cap_busy());
            }
            Err(err) if is_ambiguous_driver_err(&err) => {
                let patch = json!({
                    "capture_state": CAP_UNCERTAIN,
                    "capture_error": err.to_string(),
                    "capture_updated_at": Utc::now().to_rfc3339(),
                });
                if let Err(e) = sql!(
                    exec self.pool,
                    PAY_SET_CAP,
                    pa.uid,
                    CAP_UNCERTAIN,
                    "",
                    Some(&patch),
                    pa.ts
                ) {
                    warn!(payment_id = %pa.uid, err = %e, "mark ambiguous capture uncertain failed");
                }
                return Err(AppError::capture_failed());
            }
            Err(err) => {
                let patch = json!({
                    "capture_state": CAP_FAILED,
                    "capture_error": err.to_string(),
                    "capture_failed_at": Utc::now().to_rfc3339(),
                });
                if let Err(e) = sql!(
                    exec self.pool,
                    PAY_SET_CAP,
                    pa.uid,
                    CAP_FAILED,
                    "",
                    Some(&patch),
                    pa.ts
                ) {
                    warn!(payment_id = %pa.uid, err = %e, "mark capture failure failed");
                }
                return Err(AppError::capture_failed());
            }
        };
        let eff = str_or(&cap.gateway_trade_no, gw_oid);
        let cm = json!({
            "captured_cents": cap.actual_cents,
            "captured_currency": cap.currency,
            "captured_at": Utc::now().to_rfc3339(),
        });
        let cmeta = Value::Object(cap_meta(CAP_CAPTURED, gw_oid, &eff, cm));
        sql!(exec self.pool, PAY_SET_CAP, pa.uid, CAP_CAPTURED, eff, Some(&cmeta), pa.ts)?;
        let craw = Value::Object(cap.raw.clone());
        if !cap.payment_no.trim().is_empty() && cap.payment_no.trim() != pa.att.payment_no {
            let ms = json!({
                "reconciliation_error": format!("{pfx}_payment_no_mismatch"),
                "callback": craw,
            });
            pa.merge_safe(&self.pool, None, &eff, &ms, false).await.ok();
            return Err(AppError::bad_request(
                "BINDING_MISMATCH",
                "captured payment_no mismatch",
            ));
        }
        pa.verify(&self.pool, cap.actual_cents, &cap.currency, pfx, &craw)
            .await?;
        let mut raw = extra.cloned().unwrap_or_default();
        if !cap.raw.is_empty() {
            if raw.is_empty() {
                raw = cap.raw;
            } else {
                raw.insert("capture".into(), Value::Object(cap.raw));
            }
        }
        if !pa.cur.is_empty() {
            raw.insert("expected_currency".into(), pa.cur.clone().into());
        }
        raw.extend(cap_meta(CAP_CAPTURED, gw_oid, &eff, Value::Null));
        let (ost, pst) = self
            .settle_order(pa, &eff, cap.actual_cents, &Value::Object(raw))
            .await?;
        Ok((ost == ST_PAID, ost, pst))
    }

    /// CE-C1 & CE-C3: `L1(sub_lifecycle) -> L2(orders_hot) -> L3(order_payments_hot) -> L7(users)`.
    /// PAY-01: Closes losing `initiating`/`initiated` payments on settlement.
    /// PAY-08: Enqueues late-paid / duplicate / non-renewable conflicts into `payment_reconciliation_queue`
    /// and returns `Ok` (200 ack) instead of erroring so gateways stop retrying.
    pub(super) async fn settle_order(
        &self,
        pa: &PayAtt,
        gw: &str,
        cents: i64,
        raw: &Value,
    ) -> Res<(String, String)> {
        let (now, oid) = (Utc::now(), parse_uuid_or(&pa.att.order_id, order_nf)?);
        let did = Uuid::parse_str(&pa.att.driver_id).ok();
        let uid: Uuid = sql!(req_val Uuid; self.pool, order_nf, ORD_UID_ID, oid)?;
        let outcome = try_tx!(self.pool, |tx| {
            xact_lock(&tx, sub_lock_key(uid)).await?;
            let ho = load_hot_id(&tx, oid, true).await?;
            let _ = sql!(opt tx, PAY_LK_ONE, pa.uid, pa.ts)?;
            if ho.status == ST_REFUND {
                return Ok(SettleOutcome::AlreadyPaid {
                    ost: ST_REFUND.into(),
                    pst: pa.att.status.clone(),
                });
            }
            if matches!(ho.status.as_str(), ST_CANC | ST_EXP) {
                let reason = if ho.status == ST_CANC {
                    "late_paid_cancelled"
                } else {
                    "late_paid_expired"
                };
                let detail = json!({ "order_status": ho.status, "callback": raw });
                pa.merge_safe(&tx, Some(PAY_CLOSED), gw, &json!({ "reconciliation_needed": true, "reconciliation_error": reason, "callback": raw }), false).await?;
                enqueue_reconciliation_tx(
                    &tx,
                    Some(ho.id),
                    &ho.trade_no,
                    &pa.att.payment_no,
                    did,
                    gw,
                    reason,
                    cents,
                    str_or(&pa.cur, &ho.currency).as_str(),
                    &detail,
                )
                .await?;
                return Ok(SettleOutcome::Reconcile {
                    ost: ho.status,
                    pst: PAY_CLOSED.into(),
                    reason,
                });
            }
            ensure!(ho.status == ST_PEND || ho.status == ST_PAID, not_payable());
            let okey = ho.id.to_string();
            let lp = json!({ "payment_no": pa.att.payment_no, "payment_id": pa.att.id, "gateway_trade_no": gw, "actual_cents": cents });
            let dup_win = if sql!(exec tx, LEDGER_INS, okey, lp)? == 0 {
                let w = sql!(opt_val String; tx, LEDGER_WIN, okey)?.unwrap_or_default();
                ret_if!(
                    w == pa.att.payment_no,
                    Ok(SettleOutcome::AlreadyPaid {
                        ost: ST_PAID.into(),
                        pst: PAY_OK.into(),
                    })
                );
                Some(w)
            } else if sql!(val bool; tx, PAY_DUP_OK, ho.id, pa.uid)? {
                Some(String::new())
            } else {
                None
            };
            if let Some(w) = dup_win {
                let detail = json!({ "duplicate_after_settlement": true, "winning_payment_no": w, "callback": raw });
                pa.merge_safe(&tx, Some(PAY_CLOSED), gw, &detail, false)
                    .await?;
                enqueue_reconciliation_tx(
                    &tx,
                    Some(ho.id),
                    &ho.trade_no,
                    &pa.att.payment_no,
                    did,
                    gw,
                    "duplicate_after_settlement",
                    cents,
                    str_or(&pa.cur, &ho.currency).as_str(),
                    &detail,
                )
                .await?;
                return Ok(SettleOutcome::Reconcile {
                    ost: ST_PAID.into(),
                    pst: PAY_CLOSED.into(),
                    reason: "duplicate_after_settlement",
                });
            }
            let plan = match mark_order_paid_tx(&tx, &ho, now).await {
                Ok(p) => p,
                Err(err) if err.code == "PLAN_NOT_RENEWABLE" => {
                    // Remove the optimistic ledger insert so the order is not marked settled.
                    sql!(exec tx, "DELETE FROM job_effect_ledger WHERE effect_scope = 'order_settled_payment' AND effect_key = $1 AND result_json->>'payment_no' = $2", okey, pa.att.payment_no)?;
                    let detail = json!({ "reconciliation_needed": true, "reconciliation_error": "PLAN_NOT_RENEWABLE", "callback": raw });
                    pa.merge_safe(&tx, Some(PAY_CLOSED), gw, &detail, false)
                        .await?;
                    enqueue_reconciliation_tx(
                        &tx,
                        Some(ho.id),
                        &ho.trade_no,
                        &pa.att.payment_no,
                        did,
                        gw,
                        "non_renewable_conflict",
                        cents,
                        str_or(&pa.cur, &ho.currency).as_str(),
                        &detail,
                    )
                    .await?;
                    if ho.status == ST_PEND {
                        close_hot(&tx, &ho, ST_CANC, true).await?;
                    }
                    let final_ost = if ho.status == ST_PEND {
                        ST_CANC.into()
                    } else {
                        ho.status
                    };
                    return Ok(SettleOutcome::Reconcile {
                        ost: final_ost,
                        pst: PAY_CLOSED.into(),
                        reason: "non_renewable_conflict",
                    });
                }
                Err(err) => return Err(err),
            };
            sql!(exec tx, PAY_SETTLE, pa.uid, PAY_OK, cents, gw, raw, pa.ts)?;
            sql!(exec tx, PAY_CLOSE_LOSERS, ho.id, pa.uid)?;
            let notif = plan.map(|p| {
                (
                    ho.user_id,
                    json!({ "trade_no": ho.trade_no, "plan_name": p.name, "amount_cents": cents, "currency": ho.currency }),
                )
            });
            Ok(SettleOutcome::Settled {
                ost: ST_PAID.into(),
                pst: PAY_OK.into(),
                notif,
            })
        })?;
        match outcome {
            SettleOutcome::Settled { ost, pst, notif } => {
                if let Some((nu, payload)) = notif {
                    insert_notification_best_effort(&self.pool, nu, "order_paid", &payload, now)
                        .await;
                }
                Ok((ost, pst))
            }
            SettleOutcome::AlreadyPaid { ost, pst } => Ok((ost, pst)),
            SettleOutcome::Reconcile { ost, pst, reason } => {
                warn!(trade_no = %pa.att.trade_no, payment_no = %pa.att.payment_no, reason, "payment queued for reconciliation");
                Ok((ost, pst))
            }
        }
    }

    /// PAY-12: Idempotent refund ledger (`order_refunds`) + `PaymentGateway::refund` + entitlement revocation.
    pub async fn refund_order(
        &self,
        key: &str,
        actor_id: OptS<'_>,
        inp: RefundOrderInput,
        idempotency_key: OptS<'_>,
    ) -> Res<(OrderRefund, bool)> {
        let now = Utc::now();
        let key_uuid = Uuid::parse_str(key).ok();
        let idem_k = opt_trim(idempotency_key);
        let created_by = actor_id.and_then(|s| Uuid::parse_str(s.trim()).ok());
        let uid: Uuid = if let Some(oid) = key_uuid {
            sql!(req_val Uuid; self.pool, order_nf, ORD_UID_ID, oid)?
        } else {
            sql!(req_val Uuid; self.pool, order_nf, ORD_UID_TNO, key)?
        };
        let reason = truncate_utf8(inp.reason.trim(), 512).to_string();
        let plan = try_tx!(self.pool, |tx| {
            xact_lock(&tx, sub_lock_key(uid)).await?;
            let ho = if let Some(oid) = key_uuid {
                load_hot_id(&tx, oid, true).await?
            } else {
                load_hot_tno(&tx, key).await?
            };
            if let Some(ik) = idem_k
                && let Some(row) = sql!(opt tx, REFUND_BY_IDEM, ho.id, ik)?
            {
                return Ok(RefundPlan::Replay(scan_refund(&row)));
            }
            ensure!(
                ho.status == ST_PAID,
                AppError::order_not_payable(format!(
                    "only paid orders can be refunded (status={})",
                    ho.status
                ))
            );
            let paid_row = sql!(opt tx, PAY_OK_SEL, ho.id, ho.currency)?;
            let (pay_id, pay_no, drv_id, gw_tno, total_cents, currency) = match paid_row {
                Some(r) => (
                    Some(r.get::<_, Uuid>(0)),
                    r.get::<_, String>(1),
                    Some(r.get::<_, Uuid>(2)),
                    r.get::<_, String>(3),
                    r.get::<_, i64>(4),
                    str_or(&r.get::<_, String>(5), &ho.currency),
                ),
                None => (
                    None,
                    String::new(),
                    None,
                    String::new(),
                    ho.payable_cents,
                    ho.currency.clone(),
                ),
            };
            let used: i64 = sql!(val tx, REFUND_SUM_ACTIVE, ho.id)?;
            let remaining = total_cents.saturating_sub(used);
            let amount = inp.amount_cents.unwrap_or(remaining);
            chk(
                amount > 0 && amount <= remaining,
                &format!("refund amount must be between 1 and {remaining}"),
            )?;
            let rno = generate_prefixed_no("RF", now, "%Y%m%d%H%M%S", 6);
            if let (Some(did), Some(_)) = (drv_id, pay_id) {
                let row = sql!(
                    one tx, REFUND_INS, rno, ho.id, pay_id, pay_no, drv_id, amount, currency,
                    reason, "pending", idem_k, created_by, Option::<Ts>::None, now
                )?;
                let refund = scan_refund(&row);
                let refund_id = parse_uuid_or(&refund.id, order_nf)?;
                Ok(RefundPlan::CallGateway {
                    refund,
                    refund_id,
                    order_id: ho.id,
                    driver_id: did.to_string(),
                    gateway_trade_no: gw_tno,
                    total_cents,
                })
            } else {
                // Manual admin-paid order with no gateway payment attempt: record local refund immediately.
                let row = sql!(
                    one tx, REFUND_INS, rno, ho.id, pay_id, pay_no, drv_id, amount, currency,
                    reason, "succeeded", idem_k, created_by, Some(now), now
                )?;
                let refund = scan_refund(&row);
                let total_ok: i64 = sql!(val tx, REFUND_SUM_OK, ho.id)?;
                if total_ok >= total_cents {
                    sql!(exec tx, ORD_SET_REFUNDED, ho.id, ho.created_at)?;
                    sql!(exec tx, PAY_CLOSE_ORD, ho.id)?;
                    revoke_entitlements_tx(&tx, ho.id, ho.user_id).await?;
                }
                Ok(RefundPlan::LocalDone(refund))
            }
        })?;
        let (refund, refund_id, order_id, driver_id, gateway_trade_no, total_cents) = match plan {
            RefundPlan::Replay(r) => return Ok((r, true)),
            RefundPlan::LocalDone(r) => return Ok((r, false)),
            RefundPlan::CallGateway {
                refund,
                refund_id,
                order_id,
                driver_id,
                gateway_trade_no,
                total_cents,
            } => (
                refund,
                refund_id,
                order_id,
                driver_id,
                gateway_trade_no,
                total_cents,
            ),
        };
        let gw_res = match self.drivers.payment_gateway_for_driver_id(&driver_id).await {
            Ok((gw, _, _)) => gw
                .refund(&RefundRequest {
                    refund_no: refund.refund_no.clone(),
                    payment_no: refund.payment_no.clone(),
                    gateway_trade_no,
                    refund_cents: refund.amount_cents,
                    total_cents,
                    currency: refund.currency.clone(),
                    reason: refund.reason.clone(),
                })
                .await
                .map_err(|e| (is_ambiguous_driver_err(&e), map_driver_err(e))),
            Err(err) => Err((
                err.status >= 500 || err.status == 408 || err.status == 429,
                err,
            )),
        };
        let done_at = Utc::now();
        match gw_res {
            Ok(res) if res.succeeded => {
                let updated = try_tx!(self.pool, |tx| {
                    xact_lock(&tx, sub_lock_key(uid)).await?;
                    let ho = load_hot_id(&tx, order_id, true).await?;
                    let row = sql!(
                        one tx, REFUND_UPD, refund_id, "succeeded", res.gateway_refund_no,
                        Value::Object(res.raw), "", Some(done_at), done_at
                    )?;
                    let total_ok: i64 = sql!(val tx, REFUND_SUM_OK, ho.id)?;
                    if total_ok >= total_cents {
                        sql!(exec tx, ORD_SET_REFUNDED, ho.id, ho.created_at)?;
                        sql!(exec tx, PAY_CLOSE_ORD, ho.id)?;
                        revoke_entitlements_tx(&tx, ho.id, ho.user_id).await?;
                    }
                    Ok(scan_refund(&row))
                })?;
                Ok((updated, false))
            }
            Ok(res) if res.pending => {
                let row = sql!(
                    one self.pool, REFUND_UPD, refund_id, "pending", res.gateway_refund_no,
                    Value::Object(res.raw), "", Option::<Ts>::None, done_at
                )?;
                Ok((scan_refund(&row), false))
            }
            Ok(res) => {
                if let Err(e) = sql!(
                    exec self.pool, REFUND_UPD, refund_id, "failed", res.gateway_refund_no,
                    Value::Object(res.raw), "gateway declined refund", Option::<Ts>::None, done_at
                ) {
                    warn!(refund_id = %refund_id, err = %e, "record declined refund failed");
                }
                Err(AppError::bad_gateway(
                    "REFUND_FAILED",
                    "gateway declined refund request",
                ))
            }
            Err((is_amb, err)) => {
                let st = if is_amb { "pending" } else { "failed" };
                if let Err(e) = sql!(
                    exec self.pool, REFUND_UPD, refund_id, st, "",
                    json!({ "error_code": err.code }), err.message, Option::<Ts>::None, done_at
                ) {
                    warn!(refund_id = %refund_id, err = %e, "record refund error status failed");
                }
                Err(err)
            }
        }
    }
}
