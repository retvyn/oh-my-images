use super::*;

fn idem_in_progress() -> AppError {
    AppError::conflict("IDEMPOTENCY_IN_PROGRESS", IDEM_INPROG_MSG)
}
fn decode_idem_row<T: DeserializeOwned>(
    r: &Row,
    expected_hash: &str,
    msg: &str,
) -> Res<Option<(T, i16)>> {
    let (hash, raw, status, http_status, active_lease) =
        row_get!(r; String, Option<Value>, String, i16, bool);
    match status.as_str() {
        "failed" => Ok(None),
        "in_flight" if !active_lease => Ok(None),
        "in_flight" => {
            ensure!(
                hash.trim() == expected_hash,
                AppError::conflict("IDEMPOTENCY_CONFLICT", msg)
            );
            Err(idem_in_progress())
        }
        "completed" => {
            ensure!(
                hash.trim() == expected_hash,
                AppError::conflict("IDEMPOTENCY_CONFLICT", msg)
            );
            let v = raw.ok_or_else(|| {
                AppError::internal(
                    "IDEMPOTENCY_REPLAY_UNSERIALIZABLE",
                    "completed idempotency key is missing response payload",
                )
            })?;
            let val = serde_json::from_value(v).map_err(|e| {
                AppError::internal(
                    "IDEMPOTENCY_REPLAY_UNSERIALIZABLE",
                    format!("corrupt idempotency replay payload: {e}"),
                )
            })?;
            Ok(Some((val, http_status)))
        }
        _ => Err(AppError::internal(
            "IDEMPOTENCY_REPLAY_UNSERIALIZABLE",
            "unexpected idempotency key status",
        )),
    }
}

impl IdemCtx {
    pub fn parse(
        sc: &'static str,
        act: impl Into<String>,
        k: Option<&str>,
        req: &Value,
        _now: Ts,
    ) -> Res<Option<Self>> {
        let Some(k) = k.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        chk(
            k.len() <= 192,
            "Idempotency-Key must be at most 192 characters",
        )?;
        let hash = crypto::sha256_hex(serde_json::to_string(req).unwrap_or_default().as_bytes());
        Ok(Some(Self {
            scope: sc,
            actor: act.into(),
            key: k.into(),
            hash,
        }))
    }
    pub fn lock_key_i64(&self) -> i64 {
        fnv1a_64(&format!(
            "omi:idem:{}:{}:{}",
            self.scope, self.actor, self.key
        ))
    }
    pub async fn peek_key(db: &impl DbExt, scope: &str, actor: &str, key: &str) -> Res<IdemPeek> {
        let k = key.trim();
        ret_if!(
            k.is_empty() || actor.trim().is_empty(),
            Ok(IdemPeek::Missing)
        );
        chk(
            k.len() <= 192,
            "Idempotency-Key must be at most 192 characters",
        )?;
        let Some(r) = sql!(opt db, IDEM_PEEK_Q, scope, actor.trim(), k)? else {
            return Ok(IdemPeek::Missing);
        };
        let (status, active_lease) = row_get!(r; String, bool);
        Ok(match status.as_str() {
            "completed" => IdemPeek::Completed,
            "in_flight" if active_lease => IdemPeek::InFlight,
            _ => IdemPeek::Missing,
        })
    }
    pub async fn peek(&self, db: &impl DbExt) -> Res<IdemPeek> {
        Self::peek_key(db, self.scope, &self.actor, &self.key).await
    }
    pub async fn lookup_with_status<T: DeserializeOwned>(
        &self,
        db: &impl DbExt,
        lock: bool,
        msg: &str,
    ) -> Res<Option<(T, i16)>> {
        let qs = if lock { IDEM_SEL_LK_Q } else { IDEM_SEL_Q };
        let Some(r) = sql!(opt db, qs, self.scope, self.actor, self.key)? else {
            return Ok(None);
        };
        decode_idem_row(&r, &self.hash, msg)
    }
    pub async fn lookup<T: DeserializeOwned>(
        &self,
        db: &impl DbExt,
        lock: bool,
        msg: &str,
    ) -> Res<Option<T>> {
        Ok(self
            .lookup_with_status(db, lock, msg)
            .await?
            .map(|(v, _)| v))
    }
    /// IDEM-02/03: Atomically claims an `in_flight` lease (with microsecond-jittered monotonic
    /// fencing) without holding a DB transaction across external I/O.
    pub async fn claim_in_flight<T: DeserializeOwned>(
        &self,
        db: &impl DbExt,
        lease_secs: i64,
        msg: &str,
    ) -> Res<IdemClaim<T>> {
        let secs = lease_secs.clamp(5, 3600);
        for _ in 0..3 {
            if let Some(ts) = sql!(
                opt_val Ts;
                db,
                IDEM_CLAIM_Q,
                self.scope,
                self.actor,
                self.key,
                self.hash,
                secs
            )? {
                return Ok(IdemClaim::Claimed(IdemLease(ts)));
            }
            if let Some((val, st)) = self.lookup_with_status::<T>(db, false, msg).await? {
                return Ok(IdemClaim::Replayed(val, st));
            }
        }
        Err(idem_in_progress())
    }
    pub async fn store_with_status(
        &self,
        db: &impl DbExt,
        val: &Value,
        http_status: i16,
        lease: Option<IdemLease>,
    ) -> Res {
        let st = http_status.clamp(100, 599);
        if let Some(IdemLease(ts)) = lease {
            let n = sql!(
                exec db,
                IDEM_COMPLETE_LEASE_Q,
                self.scope,
                self.actor,
                self.key,
                val,
                st,
                self.hash,
                ts
            )?;
            if n == 0 {
                if let Some(r) = sql!(opt db, IDEM_SEL_Q, self.scope, self.actor, self.key)? {
                    let h: String = r.get(0);
                    ensure!(
                        h.trim() == self.hash,
                        AppError::conflict("IDEMPOTENCY_CONFLICT", IDEM_DEF_MSG)
                    );
                }
                return Err(idem_in_progress());
            }
            return Ok(());
        }
        if sql!(exec db, IDEM_INS_Q, self.scope, self.actor, self.key, self.hash, val, st)? == 0
            && let Some(r) = sql!(opt db, IDEM_SEL_Q, self.scope, self.actor, self.key)?
        {
            let h: String = r.get(0);
            ensure!(
                h.trim() == self.hash,
                AppError::conflict("IDEMPOTENCY_CONFLICT", IDEM_DEF_MSG)
            );
            let row_st: String = r.get(2);
            let active_lease: bool = r.get(4);
            if row_st == "in_flight" && active_lease {
                return Err(idem_in_progress());
            }
        }
        Ok(())
    }
    pub async fn store(&self, db: &impl DbExt, val: &Value) -> Res {
        self.store_with_status(db, val, 200, None).await
    }
    pub async fn release_in_flight(&self, db: &impl DbExt, lease: IdemLease) {
        sql!(
            exec db,
            IDEM_REL_LEASE_Q,
            self.scope,
            self.actor,
            self.key,
            lease.0
        )
        .ok();
    }
    pub async fn refresh_response(&self, db: &impl DbExt, val: &Value) -> Res {
        sql!(
            exec db,
            IDEM_REFRESH_Q,
            self.scope,
            self.actor,
            self.key,
            val,
            self.hash
        )?;
        Ok(())
    }
    /// CE-C2: Locks `(scope, actor, key)` BEFORE `target_lock`, then checks existing replay/conflict.
    pub async fn lock_tx<T: DeserializeOwned>(
        id: Option<&Self>,
        tx: &Tx<'_>,
        target_key: i64,
        msg: &str,
    ) -> Res<Option<T>> {
        if let Some(ic) = id {
            xact_lock_key(tx, ic.lock_key_i64()).await?;
        }
        xact_lock_key(tx, target_key).await?;
        match id {
            Some(ic) => ic.lookup(tx, true, msg).await,
            None => Ok(None),
        }
    }
    pub async fn store_opt(id: Option<&Self>, db: &impl DbExt, val: &Value) -> Res {
        match id {
            Some(ic) => ic.store(db, val).await,
            None => Ok(()),
        }
    }
    pub async fn delete(&self, db: &impl DbExt) {
        sql!(exec db, IDEM_DROP_Q, self.scope, self.actor, self.key).ok();
    }
    pub(crate) async fn begin(
        id: &Option<Self>,
        tx: &Tx<'_>,
        lk: &str,
        msg: &str,
    ) -> Res<Option<Value>> {
        Self::lock_tx(id.as_ref(), tx, fnv1a_64(lk), msg).await
    }
    pub(crate) async fn finish(id: &Option<Self>, tx: &Tx<'_>, val: &Value) -> Res {
        Self::store_opt(id.as_ref(), tx, val).await
    }
}
