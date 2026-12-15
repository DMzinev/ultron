---
name: verify-ultron
description: Repeatable local verification gate for the Ultron workspace (Rust workspace tests, AST health scan, oxlint frontend lint, SPA line budget, and silent-catch check). Run before claiming any Ultron build or refactor complete.
---

# Verify Ultron Gate

Run the deterministic verification pipeline from the repository root (`c:\Users\This PC\Desktop\cost accounting\ultron-live`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\verify-ultron.ps1
```

## What the Gate Enforces

1. **Full Rust Workspace Tests (`-D warnings`, offline):**
   - `cargo test --workspace --offline --no-fail-fast` must exit `0` with zero failures.
2. **Ultron AST Architectural Health Scan:**
   - Runs `target\release\ultron.exe` (or `$env:USERPROFILE\.cargo\bin\ultron.exe`) `scan --format json`.
   - Enforces `cycles_count == 0`, `health_score >= 80.0`, and `anti_patterns_count <= 4`.
3. **Frontend Static Analysis (`oxlint`):**
   - `npx --yes oxlint -c .oxlintrc.json crates/ultron-web/frontend/app.js` must exit `0` with `0` warnings and `0` errors.
4. **Embedded SPA Line Budget:**
   - Total lines across `crates/ultron-web/frontend/{index.html,style.css,app.js}` must remain strictly `< 1200`.
5. **Silent-Failure Guard:**
   - Zero empty `catch {}` or silent `.catch(() => {})` blocks in `crates/ultron-web/frontend/app.js`.

## Frozen Rubric Check (for GUSI-v1 Audits)

When evaluating user satisfaction changes against `docs/gusi-v1-rubric.md`, confirm the rubric file was not altered:

```powershell
(Get-FileHash docs\gusi-v1-rubric.md -Algorithm SHA256).Hash
# Expected: DB1143B906EE3F8E435A87C61CA6D8FCA143CA41093590C5693F88C1A6012297
```
