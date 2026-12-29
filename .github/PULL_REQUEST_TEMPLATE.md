## Summary

<!-- What changed and why? -->

## Judgment Checklist (Non-Mechanizable Checks)

CI already enforces formatting, Clippy/Biome/ast-grep/knip/cargo-deny, unit/integration/E2E tests, TLA+, Z3, and deploy parity. Confirm the following judgment items where applicable:

- [ ] **Threat model & authz**: New/modified endpoints enforce exact `AuthRule` + admin RBAC permission + impersonation/PAT isolation, and outbound requests use `omi-net` SSRF guards.
- [ ] **Lock order & crash recovery**: Multi-row/multi-table writes respect the global lock DAG (`specs/lock_order_deadlock_freedom.tla`), use single-connection `xact_lock`, and leave no orphaned storage objects on mid-flight failure.
- [ ] **Migration & invariant parity**: Any schema change is append-only (`0017+`), registered in `MIGRATIONS`, and accompanied by runtime `check_invariants` / SQL `CHECK` constraints where cross-row invariants exist.
- [ ] **Formal & contract co-evolution**: Changes to policy merge, billing/refunds, RBAC, or DTOs updated `scripts/verify_z3.py`, `specs/*.tla`, `testdata/contracts/api/*.json`, and `web/src/lib/schemas.ts`.
- [ ] **UX & module depth**: New UI fits the dual-mode design system without adding bloated god-components or redundant wrappers.
