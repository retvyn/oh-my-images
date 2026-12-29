#!/usr/bin/env python3
"""Formal SMT verification suite (Z3) for Oh-My-Images invariants.

Covers six domains complementing the 23 TLA+ specs in `specs/`:
  1. Policy merge algebra & quota conservation (`omi-core/src/policy.rs`, `omi-svc-media/src/upload.rs`)
  2. Order / coupon / FX rounding, capture_state monotonicity & refund non-overdraft
     (`omi-core/src/policy.rs`, `omi-drivers/src/payment.rs`, `migrations/0015_integrity_and_idempotency.sql`)
  3. RBAC / AuthRule lattice & PAT ability containment
     (`omi-server/src/middleware.rs`, `omi-svc-media/src/token.rs`)
  4. Global PostgreSQL lock-order DAG acyclicity & single-connection xact_lock depth
     (`specs/lock_order_deadlock_freedom.tla`, `omi-core/src/db.rs`, `omi-svc-admin/src/order.rs`)
  5. `0012` pages placement uniqueness & valid enum partition
     (`migrations/0001_tier1_core.sql`, `migrations/0012_pages_placement.sql`, `omi-svc-admin/src/ops.rs`)
  6. `0016` Admin RBAC roles, wildcard subsumption, impersonation revocation & PAT isolation
     (`omi-svc-admin/src/governance.rs`, `omi-server/src/middleware.rs`, `web/src/lib/admin-permissions.ts`)

Each suite includes:
  - PROVED theorems (asserted UNSAT on negation, or SAT for DAG rank synthesis)
  - SANITY checks (intentionally broken claims / historical regressions asserted SAT/UNSAT to prove non-vacuity)
  - DEFECT witnesses (asserted SAT on remaining open gaps in Rust/SQL, tracked explicitly)

Exit code 0 iff all checks match their expected verdict.
"""

from __future__ import annotations

import sys
import time
from dataclasses import dataclass, field

import z3
from z3 import (
    And,
    BitVec,
    BitVecVal,
    Bool,
    BoolVal,
    EnumSort,
    Extract,
    Float64,
    If,
    Implies,
    Int,
    IntVal,
    Not,
    Or,
    RNE,
    Real,
    RealVal,
    SignExt,
    Solver,
    Sum,
    ToInt,
    ToReal,
    fpSignedToFP,
    sat,
    unsat,
)


I64_MAX = (1 << 63) - 1
I64_MIN = -(1 << 63)


@dataclass
class CheckResult:
    suite: str
    kind: str  # PROVED | SANITY | DEFECT | SYNTH
    name: str
    ok: bool
    ms: float
    detail: str = ""


@dataclass
class Runner:
    results: list[CheckResult] = field(default_factory=list)
    current_suite: str = ""

    def begin(self, suite: str) -> None:
        self.current_suite = suite
        print(f"\n=== {suite} ===")

    def _record(self, kind: str, name: str, ok: bool, ms: float, detail: str = "") -> None:
        self.results.append(CheckResult(self.current_suite, kind, name, ok, ms, detail))
        tag = "PASS" if ok else "FAIL"
        suffix = f" :: {detail}" if detail else ""
        print(f"  [{tag}] [{kind:6s}] {name} ({ms:.1f} ms){suffix}")

    def prove(self, name: str, claim: z3.BoolRef, *assumptions: z3.BoolRef) -> None:
        s = Solver()
        for a in assumptions:
            s.add(a)
        s.add(Not(claim))
        t0 = time.perf_counter()
        res = s.check()
        ms = (time.perf_counter() - t0) * 1000.0
        if res == unsat:
            self._record("PROVED", name, True, ms)
        else:
            self._record("PROVED", name, False, ms, f"unexpected {res}: {s.model() if res == sat else ''}")

    def expect_sat(
        self,
        name: str,
        *constraints: z3.BoolRef,
        kind: str = "SANITY",
        show: list[tuple[str, z3.ExprRef]] | None = None,
    ) -> None:
        s = Solver()
        for c in constraints:
            s.add(c)
        t0 = time.perf_counter()
        res = s.check()
        ms = (time.perf_counter() - t0) * 1000.0
        if res == sat:
            m = s.model()
            if show:
                detail = ", ".join(f"{lbl}={m.evaluate(e, model_completion=True)}" for lbl, e in show)
            else:
                detail = "SAT witness found"
            self._record(kind, name, True, ms, detail)
        else:
            self._record(kind, name, False, ms, f"expected sat, got {res}")

    def expect_unsat(self, name: str, *constraints: z3.BoolRef, kind: str = "SANITY") -> None:
        s = Solver()
        for c in constraints:
            s.add(c)
        t0 = time.perf_counter()
        res = s.check()
        ms = (time.perf_counter() - t0) * 1000.0
        if res == unsat:
            self._record(kind, name, True, ms, "UNSAT as expected")
        else:
            self._record(kind, name, False, ms, f"expected unsat, got {res}")


# ---------------------------------------------------------------------------
# Suite 1: Policy merge algebra & quota conservation
# ---------------------------------------------------------------------------
def suite_policy_merge(r: Runner) -> None:
    r.begin("1. Policy merge algebra & quota conservation")

    def mk_opts(pfx: str):
        return {
            "max_size": Int(f"{pfx}_max_size"),
            "conc": Int(f"{pfx}_conc"),
            "rpm": Int(f"{pfx}_rpm"),
            "rph": Int(f"{pfx}_rph"),
            "rpd": Int(f"{pfx}_rpd"),
            "ret_h": Int(f"{pfx}_ret_h"),
            "max_photos": Int(f"{pfx}_max_photos"),
            "monthly_traffic": Int(f"{pfx}_monthly_traffic"),
            "ai_daily": Int(f"{pfx}_ai_daily"),
            "ai_monthly": Int(f"{pfx}_ai_monthly"),
            "allow_rehandle": Bool(f"{pfx}_rehandle"),
            "allow_pwd": Bool(f"{pfx}_pwd"),
            "skip_handle": Bool(f"{pfx}_skip"),
            "del_expiry": Bool(f"{pfx}_del_exp"),
            "keep_orig": Bool(f"{pfx}_keep_orig"),
            "recycle_days": Int(f"{pfx}_recycle_days"),
            "tier": Int(f"{pfx}_tier"),
            "driver": Int(f"{pfx}_driver"),  # 0 = empty, >0 = driver id
            "exts": BitVec(f"{pfx}_exts", 4),  # 0 = empty ("all allowed")
        }

    def dom(o):
        return And(
            o["max_size"] >= 0,
            o["conc"] >= 0,
            o["rpm"] >= 0,
            o["rph"] >= 0,
            o["rpd"] >= 0,
            o["ret_h"] >= 0,
            o["max_photos"] >= 0,
            o["monthly_traffic"] >= 0,
            o["ai_daily"] >= 0,
            o["ai_monthly"] >= 0,
            o["recycle_days"] >= 0,
            o["tier"] >= 0,
            o["driver"] >= 0,
        )

    def imax(x, y):
        return If(x >= y, x, y)

    # Exact current `policy.rs::merge_limit` / `merge_limit_i64` (0 = unlimited absorbs finite caps)
    def merge_limit(x, y):
        return If(Or(x <= 0, y <= 0), IntVal(0), imax(x, y))

    # Exact current `policy.rs::merge_iter` empty-absorbing allowed_extensions merge
    def merge_exts(x, y):
        return If(Or(x == BitVecVal(0, 4), y == BitVecVal(0, 4)), BitVecVal(0, 4), x | y)

    def merge_rust(a, b):
        return {
            "max_size": merge_limit(a["max_size"], b["max_size"]),
            "conc": merge_limit(a["conc"], b["conc"]),
            "rpm": merge_limit(a["rpm"], b["rpm"]),
            "rph": merge_limit(a["rph"], b["rph"]),
            "rpd": merge_limit(a["rpd"], b["rpd"]),
            "ret_h": imax(a["ret_h"], b["ret_h"]),
            "max_photos": merge_limit(a["max_photos"], b["max_photos"]),
            "monthly_traffic": merge_limit(a["monthly_traffic"], b["monthly_traffic"]),
            "ai_daily": merge_limit(a["ai_daily"], b["ai_daily"]),
            "ai_monthly": merge_limit(a["ai_monthly"], b["ai_monthly"]),
            "allow_rehandle": Or(a["allow_rehandle"], b["allow_rehandle"]),
            "allow_pwd": Or(a["allow_pwd"], b["allow_pwd"]),
            "skip_handle": Or(a["skip_handle"], b["skip_handle"]),
            "del_expiry": And(a["del_expiry"], b["del_expiry"]),
            "keep_orig": Or(a["keep_orig"], b["keep_orig"]),
            "recycle_days": imax(a["recycle_days"], b["recycle_days"]),
            "tier": imax(a["tier"], b["tier"]),
            "driver": If(a["driver"] != 0, a["driver"], b["driver"]),
            "exts": merge_exts(a["exts"], b["exts"]),
        }

    def eq_all(a, b):
        return And(*[a[k] == b[k] for k in a])

    a, b, c = mk_opts("a"), mk_opts("b"), mk_opts("c")
    d_abc = And(dom(a), dom(b), dom(c))

    r.prove(
        "merge_iter associativity (all 19 modeled fields)",
        eq_all(merge_rust(merge_rust(a, b), c), merge_rust(a, merge_rust(b, c))),
        d_abc,
    )
    r.prove("merge_iter idempotency (all 19 modeled fields)", eq_all(merge_rust(a, a), a), dom(a))

    comm_keys = [k for k in a if k != "driver"]
    ab, ba = merge_rust(a, b), merge_rust(b, a)
    r.prove(
        "merge_iter commutativity (excluding handle_driver_id)",
        And(*[ab[k] == ba[k] for k in comm_keys]),
        dom(a),
        dom(b),
    )
    r.expect_sat(
        "handle_driver_id is NOT commutative (first-non-empty-wins)",
        dom(a), dom(b), ab["driver"] != ba["driver"],
        kind="SANITY", show=[("a.driver", a["driver"]), ("b.driver", b["driver"]), ("merge(a,b)", ab["driver"]), ("merge(b,a)", ba["driver"])],
    )

    # Semantics of limits in policy.rs::check_upload_limits & check_rates: 0 = unlimited.
    def permits_limit(limit, count):
        return Or(limit <= 0, count < limit)

    def permits_max_size(limit, size):
        return Or(limit <= 0, size <= limit)

    def permits_ext(mask, ext_bit):
        return Or(mask == BitVecVal(0, 4), (mask & ext_bit) != BitVecVal(0, 4))

    cnt = Int("cnt")
    ext_bit = BitVec("ext_bit", 4)
    r.prove(
        "policy.rs merge_iter preserves unlimited (0-absorbing) caps & empty allowed_extensions without downgrade",
        And(
            Implies(Or(permits_max_size(a["max_size"], cnt), permits_max_size(b["max_size"], cnt)), permits_max_size(ab["max_size"], cnt)),
            Implies(Or(permits_limit(a["conc"], cnt), permits_limit(b["conc"], cnt)), permits_limit(ab["conc"], cnt)),
            Implies(Or(permits_limit(a["rpm"], cnt), permits_limit(b["rpm"], cnt)), permits_limit(ab["rpm"], cnt)),
            Implies(Or(permits_limit(a["max_photos"], cnt), permits_limit(b["max_photos"], cnt)), permits_limit(ab["max_photos"], cnt)),
            Implies(Or(permits_limit(a["monthly_traffic"], cnt), permits_limit(b["monthly_traffic"], cnt)), permits_limit(ab["monthly_traffic"], cnt)),
            Implies(Or(permits_limit(a["ai_daily"], cnt), permits_limit(b["ai_daily"], cnt)), permits_limit(ab["ai_daily"], cnt)),
            Implies(Or(permits_ext(a["exts"], ext_bit), permits_ext(b["exts"], ext_bit)), permits_ext(ab["exts"], ext_bit)),
        ),
        dom(a), dom(b), cnt >= 0,
    )
    # Regression sanity: naive max(0, k) or naive bitmask union WOULD downgrade unlimited groups
    r.expect_sat(
        "regression sanity: naive max(0, k) downgrades unlimited limit to finite cap",
        dom(a), dom(b), cnt >= 0,
        a["max_size"] == 0, b["max_size"] == 20,
        permits_max_size(a["max_size"], cnt),
        Not(permits_max_size(imax(a["max_size"], b["max_size"]), cnt)),
        kind="SANITY", show=[("a.max_size", a["max_size"]), ("b.max_size", b["max_size"]), ("cnt", cnt)],
    )
    r.expect_sat(
        "regression sanity: naive union restricts empty allowed_extensions when paired with non-empty",
        dom(a), dom(b), ext_bit != BitVecVal(0, 4),
        a["exts"] == BitVecVal(0, 4), b["exts"] == BitVecVal(0b0011, 4),
        permits_ext(a["exts"], ext_bit),
        Not(permits_ext(a["exts"] | b["exts"], ext_bit)),
        kind="SANITY", show=[("a.exts", a["exts"]), ("b.exts", b["exts"]), ("ext_bit", ext_bit)],
    )

    # Quota conservation & non-negative floor
    used, total, sz = Int("used"), Int("total"), Int("sz")
    admit = used + sz <= total
    used_after_debit = If(admit, used + sz, used)
    used_after_credit = If(used >= sz, used - sz, IntVal(0))
    r.prove(
        "quota debit preserves [0, total] & debit+credit restores exact used",
        And(
            used_after_debit >= 0,
            used_after_debit <= total,
            used_after_credit >= 0,
            Implies(admit, If(used_after_debit >= sz, used_after_debit - sz, IntVal(0)) == used),
        ),
        used >= 0, used <= total, sz >= 0,
    )
    r.expect_sat(
        "unguarded quota debit allows overflow past total",
        used >= 0, used <= total, sz > 0, used + sz > total,
        kind="SANITY", show=[("used", used), ("total", total), ("sz", sz)],
    )


# ---------------------------------------------------------------------------
# Suite 2: Order / coupon / FX rounding, capture_state & refund non-overdraft
# ---------------------------------------------------------------------------
def suite_order_coupon_fx(r: Runner) -> None:
    r.begin("2. Order / coupon / FX rounding, capture_state & refunds")

    bv0 = BitVecVal(0, 64)
    bv100 = BitVecVal(100, 64)
    bv_max = BitVecVal(I64_MAX, 64)
    bv_min = BitVecVal(I64_MIN, 64)

    def s64_sat_mul(x: z3.BitVecRef, y: z3.BitVecRef) -> z3.BitVecRef:
        p = SignExt(64, x) * SignExt(64, y)
        return If(p > SignExt(64, bv_max), bv_max, If(p < SignExt(64, bv_min), bv_min, Extract(63, 0, p)))

    def s64_clamp(v: z3.BitVecRef, lo: z3.BitVecRef, hi: z3.BitVecRef) -> z3.BitVecRef:
        return If(v < lo, lo, If(v > hi, hi, v))

    amt = BitVec("amt", 64)
    val = BitVec("val", 64)
    pct1 = BitVec("pct1", 64)

    # FIXED coupon (Z3 BitVec comparisons <, <=, >, >= are signed)
    d_fix = If(amt <= bv0, bv0, s64_clamp(val, bv0, amt))
    pay_fix = amt - d_fix
    r.prove(
        "FIXED coupon: 0 <= discount <= amt & conservation (i64)",
        Implies(
            amt >= bv0,
            And(d_fix >= bv0, d_fix <= amt, pay_fix >= bv0, d_fix + pay_fix == amt),
        ),
    )

    # Exact current `policy.rs::compute_coupon_discount` uses i128 intermediate multiplication
    ia, ip1, ip2 = Int("ia"), Int("ip1"), Int("ip2")
    p128_1 = (ia * ip1) / IntVal(100)
    r.prove(
        "policy.rs i128 PERCENT coupon: bounds, conservation & zero i64 overflow",
        And(
            p128_1 >= 0,
            p128_1 < ia,
            ia - p128_1 > 0,
            p128_1 + (ia - p128_1) == ia,
            ia * ip1 <= ((1 << 127) - 1),
        ),
        ia > 0, ia <= I64_MAX, ip1 >= 1, ip1 <= 99,
    )
    # Prove monotonicity in percentage: let p2 = p1 + d (d >= 0), so ia*p2 = ia*p1 + ia*d >= ia*p1
    d = Int("ip_delta")
    r.prove(
        "policy.rs i128 PERCENT coupon: monotonicity in percentage (for all ia > 0)",
        ((ia * ip1) / IntVal(100)) <= ((ia * ip1 + ia * d) / IntVal(100)),
        ia > 0, ip1 >= 1, d >= 0, ip1 + d <= 99,
    )

    # Regression sanity: naive i64::saturating_mul loses precision near i64::MAX
    d_bv = s64_clamp(s64_sat_mul(amt, pct1) / bv100, bv0, amt)
    exact_128 = Extract(63, 0, (SignExt(64, amt) * SignExt(64, pct1)) / BitVecVal(100, 128))
    r.expect_sat(
        "regression sanity: naive i64 saturating_mul loses accuracy near i64::MAX",
        amt == bv_max, pct1 == BitVecVal(99, 64), d_bv != exact_128,
        kind="SANITY", show=[("amt", amt), ("pct", pct1), ("naive_disc", d_bv), ("exact_i128", exact_128)],
    )

    # FX rounding (`convert_cents_with_exchange_rate`)
    def round_half_away_pos(x: z3.ArithRef) -> z3.ArithRef:
        return ToInt(x + RealVal("0.5"))

    def convert_fx(cents: z3.ArithRef, rate: z3.ArithRef) -> z3.ArithRef:
        scaled = ToReal(cents) * rate
        rounded = round_half_away_pos(scaled)
        capped = If(rounded < 1, IntVal(1), If(rounded > I64_MAX, IntVal(I64_MAX), rounded))
        return If(cents <= 0, IntVal(0), If(rate <= 0, cents, capped))

    c1, c2 = Int("c1"), Int("c2")
    rt1, rt2 = Real("rt1"), Real("rt2")
    r.prove(
        "FX conversion: non-pos -> 0, pos -> [1, i64::MAX], identity & monotonicity",
        And(
            Implies(c1 <= 0, convert_fx(c1, rt1) == 0),
            Implies(And(c1 > 0, rt1 > 0), And(convert_fx(c1, rt1) >= 1, convert_fx(c1, rt1) <= I64_MAX)),
            Implies(And(c1 >= 0, c1 <= I64_MAX), convert_fx(c1, RealVal(1)) == c1),
            Implies(And(0 < c1, c1 <= c2, 0 < rt1, rt1 <= rt2), convert_fx(c1, rt1) <= convert_fx(c2, rt2)),
        ),
    )
    # Defect #2b: .max(1.0) floor breaks round-trip invertibility on micro-amounts
    fwd = convert_fx(IntVal(1), RealVal("0.01"))
    back = convert_fx(fwd, RealVal(100))
    r.expect_sat(
        "payment.rs FX .max(1.0) floor breaks micro-amount round-trip (1 -> 1 -> 100)",
        fwd == 1, back != 1,
        kind="DEFECT", show=[("fwd", fwd), ("back", back)],
    )
    # Defect #2c: IEEE-754 f64 loses integer precision above 2^53
    big1 = BitVecVal((1 << 53), 64)
    big2 = BitVecVal((1 << 53) + 1, 64)
    r.expect_sat(
        "payment.rs f64 cast aliases distinct i64 cents above 2^53",
        big1 != big2, fpSignedToFP(RNE(), big1, Float64()) == fpSignedToFP(RNE(), big2, Float64()),
        kind="DEFECT", show=[("p1", big1), ("p2", big2)],
    )

    # Refund non-overdraft (0015 order_refunds, up to 4 refunds)
    paid = Int("paid")
    amts = [Int(f"ref_{i}") for i in range(4)]
    # 0=none, 1=pending, 2=succeeded, 3=failed
    sts = [Int(f"rst_{i}") for i in range(4)]
    committed = Sum(*[If(Or(sts[i] == 1, sts[i] == 2), amts[i], IntVal(0)) for i in range(4)])
    succeeded = Sum(*[If(sts[i] == 2, amts[i], IntVal(0)) for i in range(4)])
    pending = Sum(*[If(sts[i] == 1, amts[i], IntVal(0)) for i in range(4)])
    r_new = Int("r_new")
    base_ok = And(
        paid >= 0,
        *[And(amts[i] > 0, sts[i] >= 0, sts[i] <= 3) for i in range(4)],
        committed <= paid,
        r_new > 0,
    )
    r.prove(
        "refund guard (pending+succeeded <= paid) preserves non-overdraft & conservation",
        Implies(
            committed + r_new <= paid,
            And(
                succeeded + pending + r_new <= paid,
                succeeded + pending + (paid - committed) == paid,
            ),
        ),
        base_ok,
    )
    r.expect_sat(
        "refund guard ignoring pending allows concurrent overdraft",
        base_ok, succeeded + r_new <= paid, committed + r_new > paid,
        kind="SANITY", show=[("paid", paid), ("succeeded", succeeded), ("pending", pending), ("r_new", r_new)],
    )

    # 0015 omi_order_payments_capture_state_guard FSM
    # 0=NULL, 1=capturing, 2=capture_uncertain, 3=capture_failed, 4=captured
    def allow_cap_step(old, new):
        return And(
            old >= 0, old <= 4, new >= 0, new <= 4,
            Or(
                new == old,
                old == 0,
                And(
                    new != 0,
                    old != 4,
                    Not(And(old == 2, new == 1)),
                ),
            ),
        )

    s0, s1 = Int("cs0"), Int("cs1")
    r.prove(
        "0015 capture_state guard: captured is terminal, non-NULL never clears, uncertain !-> capturing",
        And(
            Implies(allow_cap_step(IntVal(4), s1), s1 == 4),
            Implies(And(s0 != 0, allow_cap_step(s0, s1)), s1 != 0),
            Not(allow_cap_step(IntVal(2), IntVal(1))),
        ),
    )
    r.expect_sat(
        "capture_uncertain -> capture_failed -> capturing 2-step retry is permitted",
        allow_cap_step(IntVal(2), s1), allow_cap_step(s1, IntVal(1)),
        kind="SANITY", show=[("mid", s1)],
    )


# ---------------------------------------------------------------------------
# Suite 3: RBAC / AuthRule lattice & PAT ability containment
# ---------------------------------------------------------------------------
def suite_rbac_lattice(r: Runner) -> None:
    r.begin("3. RBAC / AuthRule lattice & PAT ability containment")

    # Granted ability bit positions:
    # 0: "*", 1: "photos:*", 2: "photos:read", 3: "photos:write",
    # 4: "albums:*", 5: "albums:read", 6: "photos:a:b"
    AB_STAR, AB_PH_STAR, AB_PH_R, AB_PH_W, AB_AL_STAR, AB_AL_R, AB_PH_DEEP = range(7)
    # Required ability enum (0..8; 7 = "", 8 = "admin:users")
    REQ_EMPTY = 7
    REQ_ADMIN = 8

    def bit(mask: z3.BitVecRef, idx: int) -> z3.BoolRef:
        return (mask & BitVecVal(1 << idx, 7)) != BitVecVal(0, 7)

    # Exact current `token.rs::has_ability` & `middleware.rs::Principal::has_ability`:
    # empty required ability -> false; admin:* -> false even if '*' is present.
    def token_has_ability(mask: z3.BitVecRef, req: int) -> z3.BoolRef:
        if req in (REQ_EMPTY, REQ_ADMIN):
            return BoolVal(False)
        if req == AB_STAR:
            return bit(mask, AB_STAR)
        if req in (AB_PH_STAR, AB_PH_R, AB_PH_W, AB_PH_DEEP):
            # req.find(':') gives "photos:" even for "photos:a:b"
            return Or(bit(mask, AB_STAR), bit(mask, req), bit(mask, AB_PH_STAR))
        if req in (AB_AL_STAR, AB_AL_R):
            return Or(bit(mask, AB_STAR), bit(mask, req), bit(mask, AB_AL_STAR))
        raise ValueError(req)

    # AuthRule variants encoded as tuples: ("cookie", None), ("admin", None), ("ability", req), ("pat_if_auth", req)
    rules = [("cookie", -1), ("admin", -1)]
    for req in range(9):
        rules.append(("ability", req))
        rules.append(("pat_if_auth", req))

    def allows(is_auth, is_cookie, is_admin, mask, rule):
        kind, req = rule
        if kind == "pat_if_auth":
            if req == REQ_EMPTY:
                return Or(Not(is_auth), BoolVal(False))
            p_has = Or(is_cookie, token_has_ability(mask, req))
            return Or(Not(is_auth), is_cookie, p_has)
        if kind == "cookie":
            return And(is_auth, is_cookie)
        if kind == "admin":
            return And(is_auth, is_admin, is_cookie)
        if kind == "ability":
            if req == REQ_EMPTY:
                return BoolVal(False)
            p_has = Or(is_cookie, token_has_ability(mask, req))
            return And(is_auth, p_has)
        raise ValueError(kind)

    m1 = BitVec("m1", 7)
    m2 = BitVec("m2", 7)
    zero = BitVecVal(0, 7)
    all_m = BitVecVal(0x7F, 7)

    # Core lattice on auth-required rules: guest <= user_pat <= user_cookie <= admin_cookie
    core_rules = [rl for rl in rules if rl[0] != "pat_if_auth"]
    r.prove(
        "lattice guest <= user_pat(m) <= user_cookie <= admin_cookie on core AuthRules",
        And(*[
            And(
                Implies(allows(BoolVal(False), BoolVal(False), BoolVal(False), zero, rl),
                        allows(BoolVal(True), BoolVal(False), BoolVal(False), m1, rl)),
                Implies(allows(BoolVal(True), BoolVal(False), BoolVal(False), m1, rl),
                        allows(BoolVal(True), BoolVal(True), BoolVal(False), zero, rl)),
                Implies(allows(BoolVal(True), BoolVal(True), BoolVal(False), zero, rl),
                        allows(BoolVal(True), BoolVal(True), BoolVal(True), zero, rl)),
            )
            for rl in core_rules
        ]),
    )
    r.prove(
        "admin PAT is NEVER accepted by Admin, CookieSession, or admin:* ability (even with all abilities)",
        And(
            Not(allows(BoolVal(True), BoolVal(False), BoolVal(True), m1, ("admin", -1))),
            Not(allows(BoolVal(True), BoolVal(False), BoolVal(True), m1, ("cookie", -1))),
            Not(allows(BoolVal(True), BoolVal(False), BoolVal(True), all_m, ("ability", REQ_ADMIN))),
        ),
    )
    r.prove(
        "admin PAT and user PAT have identical access across all AuthRules",
        And(*[
            allows(BoolVal(True), BoolVal(False), BoolVal(True), m1, rl)
            == allows(BoolVal(True), BoolVal(False), BoolVal(False), m1, rl)
            for rl in rules
        ]),
    )
    r.prove(
        "PAT ability monotonicity (m1 subseteq m2 => allows1 => allows2)",
        Implies(
            (m1 & ~m2) == zero,
            And(*[
                Implies(
                    allows(BoolVal(True), BoolVal(False), BoolVal(False), m1, rl),
                    allows(BoolVal(True), BoolVal(False), BoolVal(False), m2, rl),
                )
                for rl in rules
            ]),
        ),
    )
    r.prove(
        "wildcard '*' subsumes non-admin user scopes; excludes empty & admin:*; 'photos:*' subsumes photos subtree only",
        And(
            *[token_has_ability(BitVecVal(1 << AB_STAR, 7), req) for req in range(7)],
            Not(token_has_ability(BitVecVal(1 << AB_STAR, 7), REQ_EMPTY)),
            Not(token_has_ability(BitVecVal(1 << AB_STAR, 7), REQ_ADMIN)),
            token_has_ability(BitVecVal(1 << AB_PH_STAR, 7), AB_PH_R),
            token_has_ability(BitVecVal(1 << AB_PH_STAR, 7), AB_PH_W),
            token_has_ability(BitVecVal(1 << AB_PH_STAR, 7), AB_PH_DEEP),
            Not(token_has_ability(BitVecVal(1 << AB_PH_STAR, 7), AB_AL_R)),
        ),
    )
    r.prove(
        "PatAbilityIfAuth allows guest & cookie; denies empty PAT on non-empty ability & denies empty ability string",
        And(
            allows(BoolVal(False), BoolVal(False), BoolVal(False), zero, ("pat_if_auth", AB_PH_R)),
            allows(BoolVal(True), BoolVal(True), BoolVal(False), zero, ("pat_if_auth", AB_PH_R)),
            Not(allows(BoolVal(True), BoolVal(False), BoolVal(False), zero, ("pat_if_auth", AB_PH_R))),
            Not(allows(BoolVal(True), BoolVal(False), BoolVal(False), all_m, ("ability", REQ_EMPTY))),
            Not(allows(BoolVal(True), BoolVal(False), BoolVal(False), all_m, ("pat_if_auth", REQ_EMPTY))),
        ),
    )
    # Sanity #3b: PatAbilityIfAuth intentionally allows guest while rejecting scoped PAT lacking ability
    r.expect_sat(
        "PatAbilityIfAuth('photos:read') allows guest but denies empty PAT",
        allows(BoolVal(False), BoolVal(False), BoolVal(False), zero, ("pat_if_auth", AB_PH_R)),
        Not(allows(BoolVal(True), BoolVal(False), BoolVal(False), all_m & ~BitVecVal((1 << AB_STAR) | (1 << AB_PH_STAR) | (1 << AB_PH_R), 7), ("pat_if_auth", AB_PH_R))),
        kind="SANITY",
    )


# ---------------------------------------------------------------------------
# Suite 4: Lock-order DAG acyclicity & pool-connection nesting depth
# ---------------------------------------------------------------------------
def suite_lock_dag_and_pool(r: Runner) -> None:
    r.begin("4. Lock-order DAG acyclicity & pool-connection nesting depth")

    locks = [
        # Advisory outer locks (L1)
        "omi:idem",
        "omi:webhook",
        "omi:paypal-capture",
        "omi:pay-init",
        "omi:sub_lifecycle",
        "omi:blob-mod",
        "omi:ticket",
        "omi:admin_export",
        "omi:admin_export_run",
        "omi:photo_export",
        "omi:photo_export_run",
        "omi:ai_enqueue",
        "omi:ai_task_run",
        "omi:verify_code",
        "omi:like",
        "omi:tiering",
        "omi:cleanup_expired_ledgers",
        "omi:nightly_invariant_reconciliation",
        "omi:installer_bootstrap",
        "omi:admin_role_assign",
        "omi:storage_migration",
        # Row/table locks (L2+)
        "idempotency_keys",
        "omi_meta.install_state",
        "user_admin_roles",
        "plans",
        "orders_hot",
        "order_payments_hot",
        "coupons",
        "tickets_hot",
        "photo_routes_1",
        "photo_routes_2",
        "file_blobs",
        "users",
        "photo_file_changes",
        "storage_migrations",
        "albums_1",
        "albums_2",
        "tags_1",
        "tags_2",
    ]
    ranks = {lk: Int(f"rk_{i}") for i, lk in enumerate(locks)}

    chains: dict[str, list[str]] = {
        "upload_fresh": ["omi:idem", "idempotency_keys", "users", "albums_1"],
        "upload_dedup": ["omi:idem", "idempotency_keys", "file_blobs", "users", "albums_1"],
        "delete_photos": ["photo_routes_1", "photo_routes_2", "file_blobs", "users", "albums_1", "albums_2", "tags_1", "tags_2"],
        "rehandle": ["omi:idem", "idempotency_keys", "photo_routes_1", "file_blobs", "users"],
        "moderation": ["omi:blob-mod", "photo_routes_1", "file_blobs"],
        "batch_vis": ["photo_routes_1", "photo_routes_2"],
        "tiering_cold": ["omi:tiering", "photo_routes_1", "photo_routes_2"],
        "add_photos": ["photo_routes_1", "photo_routes_2", "albums_1"],
        "move_photos": ["photo_routes_1", "albums_1", "albums_2"],
        "upsert_tags": ["tags_1", "tags_2"],
        "upsert_plan": ["plans", "orders_hot"],
        "create_order": ["omi:idem", "omi:sub_lifecycle", "idempotency_keys", "plans", "coupons", "users"],
        "initiate_payment": ["omi:idem", "omi:pay-init", "idempotency_keys", "orders_hot", "order_payments_hot"],
        "webhook_paypal_settle": ["omi:webhook", "omi:paypal-capture", "omi:sub_lifecycle", "orders_hot", "order_payments_hot", "users"],
        "cancel_order": ["orders_hot", "order_payments_hot", "coupons"],
        "delete_user": ["users", "albums_1", "albums_2", "tags_1", "tags_2"],
        "sub_cleanup": ["omi:sub_lifecycle", "photo_routes_1", "photo_routes_2", "file_blobs", "users", "albums_1", "albums_2", "tags_1", "tags_2"],
        "ticket_reply": ["omi:ticket", "tickets_hot"],
        "admin_export_enq": ["omi:idem", "omi:admin_export", "idempotency_keys"],
        "admin_export_run": ["omi:admin_export_run"],
        "photo_export_enq": ["omi:idem", "omi:photo_export", "idempotency_keys"],
        "photo_export_run": ["omi:photo_export_run", "photo_routes_1"],
        "ai_enqueue": ["omi:ai_enqueue", "photo_routes_1"],
        "ai_task_run": ["omi:ai_task_run", "photo_routes_1", "file_blobs"],
        "verify_code": ["omi:verify_code"],
        "like": ["omi:like", "photo_routes_1"],
        "installer": ["omi:installer_bootstrap", "omi_meta.install_state", "users"],
        "assign_admin_roles": ["omi:admin_role_assign", "user_admin_roles"],
        "storage_migration_step": ["omi:storage_migration", "file_blobs", "photo_file_changes", "storage_migrations"],
        "photo_replace": ["photo_routes_1", "file_blobs", "users", "photo_file_changes"],
        "cleanup_ledgers": ["omi:cleanup_expired_ledgers", "idempotency_keys"],
        "nightly_reconcile": ["omi:nightly_invariant_reconciliation"],
    }

    edges: set[tuple[str, str]] = set()
    for ch in chains.values():
        for u, v in zip(ch, ch[1:]):
            assert u != v, f"self-loop on {u}"
            edges.add((u, v))

    dag_constraints = [And(ranks[lk] >= 0, ranks[lk] < len(locks)) for lk in locks]
    dag_constraints.extend(ranks[u] < ranks[v] for u, v in sorted(edges))

    s = Solver()
    s.add(*dag_constraints)
    t0 = time.perf_counter()
    res = s.check()
    ms = (time.perf_counter() - t0) * 1000.0
    if res == sat:
        m = s.model()
        max_rk = max(m[ranks[lk]].as_long() for lk in locks)
        r._record("SYNTH", f"lock-order DAG strict topological rank ({len(locks)} nodes, {len(edges)} edges, {len(chains)} chains)", True, ms, f"max_rank={max_rk}/{len(locks)-1}")
    else:
        r._record("SYNTH", "lock-order DAG strict topological rank", False, ms, f"got {res}")

    r.expect_unsat("CE-B4 reversed edge (users -> file_blobs) creates cycle", *dag_constraints, ranks["users"] < ranks["file_blobs"])
    r.expect_unsat("CE-C3 reversed edge (orders_hot -> omi:sub_lifecycle) creates cycle", *dag_constraints, ranks["orders_hot"] < ranks["omi:sub_lifecycle"])
    r.expect_unsat("unordered batch edge (photo_routes_2 -> photo_routes_1) creates cycle", *dag_constraints, ranks["photo_routes_2"] < ranks["photo_routes_1"])

    # Pool-connection nesting depth (X7): k workers each hold h_i >= 1 conn and wait for 1 more (h_i < depth_i)
    def deadlock_exists(pool_max_val: int, n_workers: int, max_depth: int):
        h = [Int(f"h_{i}") for i in range(n_workers)]
        d = [Int(f"d_{i}") for i in range(n_workers)]
        # At least one active worker; every holding worker waits for another conn; pool is exhausted
        return And(
            *[And(d[i] >= 1, d[i] <= max_depth, h[i] >= 1, h[i] < d[i]) for i in range(n_workers)],
            Sum(*h) == pool_max_val,
        ), h

    # Regression sanity: nested session-level advisory locks (depth=3) would deadlock on small pools
    c_x7_1, h_x7_1 = deadlock_exists(pool_max_val=2, n_workers=1, max_depth=3)
    r.expect_sat("regression sanity: depth=3 nested pool conns deadlock when pool_max=2", c_x7_1, kind="SANITY", show=[(f"h_{i}", v) for i, v in enumerate(h_x7_1)])
    c_x7_2, h_x7_2 = deadlock_exists(pool_max_val=4, n_workers=4, max_depth=3)
    r.expect_sat("regression sanity: depth=3 4 workers deadlock even when pool_max=4", c_x7_2, kind="SANITY", show=[(f"h_{i}", v) for i, v in enumerate(h_x7_2)])
    # Actual current `order.rs`: single-connection xact_lock (max_depth = 1)
    pm = Int("pm")
    for nw in (1, 2, 4, 8):
        h = [Int(f"hf_{nw}_{i}") for i in range(nw)]
        r.expect_unsat(
            f"order.rs single-connection xact_lock (max_depth=1) is pool-deadlock-free for n={nw} workers & any pool_max>=1",
            pm >= 1,
            *[And(h[i] >= 1, h[i] < 1) for i in range(nw)],
            Sum(*h) == pm,
            kind="PROVED",
        )
    # Single worker with depth=3 is deadlock-free once pool_max >= 3
    h1 = Int("h_single")
    r.expect_unsat(
        "single worker depth=3 is pool-deadlock-free when pool_max>=3",
        pm >= 3, h1 >= 1, h1 < 3, h1 == pm,
        kind="PROVED",
    )


# ---------------------------------------------------------------------------
# Suite 5: 0012 pages placement uniqueness & valid enum partition
# ---------------------------------------------------------------------------
def suite_pages_placement(r: Runner) -> None:
    r.begin("5. 0012 pages placement uniqueness & valid enum partition")

    PageType, (PT_INT, PT_EXT) = EnumSort("PageType", ["internal", "external"])

    def mk_page(pfx: str):
        return {
            "id": Int(f"{pfx}_id"),
            "ptype": z3.Const(f"{pfx}_type", PageType),
            "slug": Int(f"{pfx}_slug"),
            "slug_len": Int(f"{pfx}_slug_len"),
            "name_ne": Bool(f"{pfx}_name_ne"),
            "is_show": Bool(f"{pfx}_show"),
            "nav": Bool(f"{pfx}_nav"),
            "footer": Bool(f"{pfx}_footer"),
            "fgrp_len": Int(f"{pfx}_fgrp_len"),
            "fgrp_script": Bool(f"{pfx}_fgrp_script"),
            "url_ne": Bool(f"{pfx}_url_ne"),
            "url_safe": Bool(f"{pfx}_url_safe"),
        }

    # Exact SQL DDL from migrations/0001_tier1_core.sql + 0012_pages_placement.sql
    def valid_sql(p):
        return And(p["slug_len"] >= 0, p["fgrp_len"] >= 0, p["fgrp_len"] <= 64)

    # Exact current ops.rs::upsert_page validation + normalization (clears url on internal & footer_group when !footer)
    def valid_upsert(p):
        return And(
            valid_sql(p),
            p["slug_len"] >= 1,
            p["slug_len"] <= 64,
            p["name_ne"],
            Implies(p["ptype"] == PT_EXT, p["url_ne"]),
            Implies(p["ptype"] == PT_INT, Not(p["url_ne"])),
            Implies(p["url_ne"], p["url_safe"]),
            Implies(Not(p["footer"]), p["fgrp_len"] == 0),
            Not(p["fgrp_script"]),
        )

    p, q = mk_page("p"), mk_page("q")
    s_req = Int("s_req")

    r.prove("ops.rs::upsert_page implies SQL DDL validity", Implies(valid_upsert(p), valid_sql(p)))

    # 4-way placement partition
    nav_only = And(p["nav"], Not(p["footer"]))
    footer_only = And(Not(p["nav"]), p["footer"])
    both = And(p["nav"], p["footer"])
    hidden_chrome = And(Not(p["nav"]), Not(p["footer"]))
    parts = [nav_only, footer_only, both, hidden_chrome]
    pairwise_disjoint = And(*[Not(And(parts[i], parts[j])) for i in range(4) for j in range(i + 1, 4)])
    r.prove("4-way placement partition is exhaustive & mutually exclusive", And(Or(*parts), pairwise_disjoint))

    # Public visibility & slug uniqueness
    def in_page_pub(x):
        return x["is_show"]

    def in_page_slug(x, s):
        return And(x["slug"] == s, x["is_show"])

    r.prove(
        "PAGE_PUB and PAGE_SLUG agree on is_show; !is_show hides regardless of nav/footer",
        And(
            in_page_pub(p) == in_page_slug(p, p["slug"]),
            Implies(Not(p["is_show"]), And(Not(in_page_pub(p)), Not(in_page_slug(p, s_req)))),
        ),
    )
    r.prove(
        "UNIQUE(slug) ensures distinct rows never both match PAGE_SLUG(s)",
        Implies(
            And(p["id"] != q["id"], Implies(p["slug"] == q["slug"], p["id"] == q["id"])),
            Not(And(in_page_slug(p, s_req), in_page_slug(q, s_req))),
        ),
    )
    r.prove(
        "external page accepted by upsert_page always has non-empty safe URL",
        Implies(And(valid_upsert(p), p["ptype"] == PT_EXT), And(p["url_ne"], p["url_safe"])),
    )

    r.prove(
        "ops.rs::upsert_page clears footer_group when !show_in_footer and clears url on type='internal'",
        Implies(
            valid_upsert(p),
            And(
                Implies(Not(p["footer"]), p["fgrp_len"] == 0),
                Implies(p["ptype"] == PT_INT, Not(p["url_ne"])),
            ),
        ),
    )
    r.expect_sat(
        "0001/0012 SQL DDL lacks CHECK(type <> 'external' OR url <> '') (caught at runtime by check_invariants)",
        valid_sql(p), p["ptype"] == PT_EXT, Not(p["url_ne"]), Not(valid_upsert(p)),
        kind="DEFECT", show=[("type", p["ptype"]), ("url_ne", p["url_ne"])],
    )
    r.expect_sat(
        "dropping is_show from PAGE_SLUG leaks hidden page",
        valid_upsert(p), Not(in_page_pub(p)), p["slug"] == s_req,
        kind="SANITY", show=[("is_show", p["is_show"]), ("slug", p["slug"])],
    )


# ---------------------------------------------------------------------------
# Suite 6: 0016 Admin RBAC roles, impersonation revocation & PAT isolation
# ---------------------------------------------------------------------------
def suite_admin_rbac_impersonation(r: Runner) -> None:
    r.begin("6. 0016 Admin RBAC roles, impersonation revocation & PAT isolation")

    # 8-bit permission universe: bit 0 = "*", bits 1..7 = representative scoped admin perms
    # (dashboard:read, photos:read, photos:delete, users:manage, roles:manage, appearance:manage, audit:read)
    PERM_STAR = BitVecVal(1 << 0, 8)
    NON_STAR_MASK = BitVecVal(0xFE, 8)
    ZERO = BitVecVal(0, 8)

    role_is_admin = Bool("role_is_admin")
    is_cookie = Bool("is_cookie")
    is_impersonating = Bool("is_impersonating")
    assigned_mask = BitVec("assigned_mask", 8)
    assigned_mask2 = BitVec("assigned_mask2", 8)
    req_mask = BitVec("req_mask", 8)

    # Exact model of Principal::is_admin + AdminPermRule + GovernanceService RBAC
    def principal_is_admin(adm, ck, imp):
        return And(adm, ck, Not(imp))

    def effective_perms(adm, ck, imp, mask):
        return If(principal_is_admin(adm, ck, imp), mask, ZERO)

    def has_any_perm(eff, req):
        has_star = (eff & PERM_STAR) != ZERO
        return If(req == ZERO, BoolVal(True), Or(has_star, (eff & req) != ZERO))

    def has_all_perms(eff, req):
        has_star = (eff & PERM_STAR) != ZERO
        return Or(has_star, (req & ~eff) == ZERO)

    def admin_route_allowed(adm, ck, imp, mask, req, require_any_granted=False):
        eff = effective_perms(adm, ck, imp, mask)
        if require_any_granted:
            return And(principal_is_admin(adm, ck, imp), eff != ZERO)
        return And(principal_is_admin(adm, ck, imp), has_any_perm(eff, req))

    # Exact model of governance.rs::upsert_admin_role_checked / assign_user_admin_roles_checked:
    # non-system role creation forbids '*', and non-super_admin actor can only grant/modify subsets of own perms.
    def can_create_custom_role(actor_eff, role_mask):
        return And(
            role_mask != ZERO,
            (role_mask & PERM_STAR) == ZERO,
            has_all_perms(actor_eff, role_mask),
        )

    def can_assign_role_to_admin(actor_eff, target_eff, new_role_mask):
        actor_super = (actor_eff & PERM_STAR) != ZERO
        return Or(
            actor_super,
            And(
                (target_eff & PERM_STAR) == ZERO,
                has_all_perms(actor_eff, target_eff),
                (new_role_mask & PERM_STAR) == ZERO,
                has_all_perms(actor_eff, new_role_mask),
            ),
        )

    non_empty_req = And((req_mask & NON_STAR_MASK) != ZERO, (req_mask & PERM_STAR) == ZERO)

    r.prove(
        "non-admin user NEVER accesses any admin route (even with wildcard ['*'])",
        And(
            Not(admin_route_allowed(BoolVal(False), is_cookie, is_impersonating, assigned_mask, req_mask)),
            Not(admin_route_allowed(BoolVal(False), is_cookie, is_impersonating, assigned_mask, ZERO, require_any_granted=True)),
        ),
    )
    r.prove(
        "PAT NEVER accesses any admin route (even for super_admin user)",
        And(
            Not(admin_route_allowed(role_is_admin, BoolVal(False), is_impersonating, assigned_mask, req_mask)),
            Not(admin_route_allowed(role_is_admin, BoolVal(False), is_impersonating, assigned_mask, ZERO, require_any_granted=True)),
        ),
    )
    r.prove(
        "impersonating admin has empty effective permissions & NEVER accesses any admin route",
        And(
            effective_perms(role_is_admin, is_cookie, BoolVal(True), assigned_mask) == ZERO,
            Not(admin_route_allowed(role_is_admin, is_cookie, BoolVal(True), assigned_mask, req_mask)),
            Not(admin_route_allowed(role_is_admin, is_cookie, BoolVal(True), assigned_mask, ZERO, require_any_granted=True)),
        ),
    )
    r.prove(
        "zero-role admin (effective=[]) is denied by default for both scoped routes and AdminPermRule::any_granted()",
        And(
            Not(admin_route_allowed(BoolVal(True), BoolVal(True), BoolVal(False), ZERO, req_mask)),
            Not(admin_route_allowed(BoolVal(True), BoolVal(True), BoolVal(False), ZERO, ZERO, require_any_granted=True)),
        ),
        non_empty_req,
    )
    r.prove(
        "super_admin ('*') subsumes every non-empty required permission set and AdminPermRule::any_granted()",
        And(
            admin_route_allowed(BoolVal(True), BoolVal(True), BoolVal(False), PERM_STAR, req_mask),
            admin_route_allowed(BoolVal(True), BoolVal(True), BoolVal(False), PERM_STAR, ZERO, require_any_granted=True),
        ),
        non_empty_req,
    )
    r.prove(
        "admin RBAC permission monotonicity (assigned1 subseteq assigned2 => allowed1 => allowed2)",
        Implies(
            (assigned_mask & ~assigned_mask2) == ZERO,
            And(
                Implies(
                    admin_route_allowed(role_is_admin, is_cookie, is_impersonating, assigned_mask, req_mask),
                    admin_route_allowed(role_is_admin, is_cookie, is_impersonating, assigned_mask2, req_mask),
                ),
                Implies(
                    admin_route_allowed(role_is_admin, is_cookie, is_impersonating, assigned_mask, ZERO, require_any_granted=True),
                    admin_route_allowed(role_is_admin, is_cookie, is_impersonating, assigned_mask2, ZERO, require_any_granted=True),
                ),
            ),
        ),
    )
    role_mask = BitVec("role_mask", 8)
    target_mask = BitVec("target_mask", 8)
    r.prove(
        "governance.rs anti-privilege-escalation: non-super_admin cannot mint '*' or grant permissions outside own set",
        And(
            Implies(
                And((assigned_mask & PERM_STAR) == ZERO, can_create_custom_role(assigned_mask, role_mask)),
                And((role_mask & PERM_STAR) == ZERO, (role_mask & ~assigned_mask) == ZERO),
            ),
            Implies(
                And((assigned_mask & PERM_STAR) == ZERO, can_assign_role_to_admin(assigned_mask, target_mask, role_mask)),
                And(
                    (target_mask & PERM_STAR) == ZERO,
                    (role_mask & PERM_STAR) == ZERO,
                    (role_mask & ~assigned_mask) == ZERO,
                ),
            ),
        ),
    )
    # Sanity: forgetting `!is_impersonating` would let an impersonated session reach admin routes
    r.expect_sat(
        "regression sanity: dropping impersonation guard leaks admin privileges during impersonation",
        role_is_admin, is_cookie, is_impersonating, assigned_mask == PERM_STAR, non_empty_req,
        And(role_is_admin, is_cookie, has_any_perm(assigned_mask, req_mask)),
        Not(admin_route_allowed(role_is_admin, is_cookie, is_impersonating, assigned_mask, req_mask)),
        kind="SANITY",
    )


def main() -> int:
    t0 = time.perf_counter()
    print(f"Oh-My-Images Z3 Formal Verification Suite (z3 {z3.get_version_string()})")
    r = Runner()
    suite_policy_merge(r)
    suite_order_coupon_fx(r)
    suite_rbac_lattice(r)
    suite_lock_dag_and_pool(r)
    suite_pages_placement(r)
    suite_admin_rbac_impersonation(r)

    elapsed = (time.perf_counter() - t0) * 1000.0
    total = len(r.results)
    passed = sum(1 for x in r.results if x.ok)
    failed = total - passed
    by_kind = {k: sum(1 for x in r.results if x.kind == k) for k in ("PROVED", "SYNTH", "SANITY", "DEFECT")}
    print(
        f"\nSUMMARY: {passed}/{total} passed ({failed} failed) in {elapsed:.1f} ms | "
        f"PROVED={by_kind['PROVED']} SYNTH={by_kind['SYNTH']} "
        f"SANITY={by_kind['SANITY']} DEFECT={by_kind['DEFECT']}"
    )
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
