# FROZEN GUSI-v1 RUBRIC (Immutable Evaluation Contract)

The **General User Satisfaction Index (GUSI-v1)** evaluates local AI coding harnesses through the combined lens of **Hard Objective Engineering Telemetry (45 pts)** and **Simulated Non-Troll Developer Perception — GUSI-Sim (55 pts)**.

> **Epistemic Boundary:** All persona and Block B scores are explicitly **GUSI-Sim (Simulated Non-Troll Developer Proxy)** derived from observable code, CLI/MCP telemetry, and rendered UI artifacts. They are **NOT** human survey respondents and must never be cited as empirical human user data.

### 1. Four Non-Troll Developer Personas (GUSI-Sim Proxy Panel)

| ID | Persona | Grounded Archetype | What Earns Respect | Instant Dealbreakers |
|---|---|---|---|---|
| **P1** | **Skeptical Architect** | Staff/Principal Engineer (HN, r/ExperiencedDevs) | Fast deterministic AST physics, fail-closed safety, explicit writable scopes, honest verification | Blind approval buttons, false-green test badges, 300+ LOC god functions, noisy heuristics blocking valid code |
| **P2** | **Context-Budget Pragmatist** | Daily Aider / Claude Code Power User (r/ClaudeAI, r/LocalLLaMA) | Fast edit-verify loops, surgical focus without starvation, keyboard ergonomics, reliable step queues | Hidden/vanishing steps, silent file truncation, MCP/UI state drift, missing `Ctrl/Cmd+Enter` or `@` nav |
| **P3** | **Craft Maximalist** | Design-Conscious Indie Builder (Impeccable / Krehel / Kowalski) | Intentional surface/type hierarchy, dense above-the-fold layout, clear affordances, zero visual bugs | Default Tailwind-slate/blue AI slop, >30% dead whitespace voids, broken hover semantics, clipped chrome |
| **P4** | **Cold-Clone Evaluator** | Impatient First-Time OSS Adopter (GitHub first-5-min test) | Self-explanatory zero-doc workflow, predictable modes, clear error/disconnect states | Orphaned UI states, confusing modes (`Build` creating hidden drafts), accidental 1-click unlock, silent failures |

---

### 2. Seven Scored Dimensions (100 Points Total)

#### BLOCK A — HARD OBJECTIVE SIGNALS (45 Points — Raw Measured Artifacts Only; Zero Prose Credit)

1. **D1. Codebase Structural Health & Complexity Discipline (`15 pts`)**
   - *Measured from:* `ultron scan --format json` (`health_score`, `cycles_count`, `anti_patterns_count`, `scan_duration_ms`), `get_codebase_overview` complexity warnings (`> 20`), peak single-file cyclomatic complexity, `cargo test --workspace`.
   - *Anchors:* `13–15`: 0 cycles, 100% tests pass, `health_score ≥ 85`, `≤ 3` warnings (`> 20`), max file cx `≤ 35`. `8–12`: 0 cycles, 100% tests pass, `health_score 70–84`, `4–6` warnings, max file cx `≤ 50`. `0–7`: `health_score < 70` OR `> 6` warnings OR max cx `> 50` OR cycles/test failures.
2. **D2. Static Hygiene, Linting & Frontend Budget Compliance (`10 pts`)**
   - *Measured from:* `oxlint` (or strict JS linter) error/warning count on `crates/ultron-web/frontend/app.js`; total embedded SPA lines (`index.html + style.css + app.js`) vs `.ultron/vision.md` `< 1,200` budget; count of silent `catch {}` / `.catch(() => {})` swallows in client JS; redundant serialization/recomputation in hot endpoints.
   - *Anchors:* `9–10`: `oxlint` configured & 0 warnings, `< 1,200` LOC, 0 silent catch swallows, clean payload. `0–5`: unlinted JS OR silent error swallows.
3. **D3. Observable Functional Integrity & Zero-Dead-State Count (`12 pts`)**
   - *Mechanical formula (strictly applied, floor `0`):* Start at `12.0 pts`.
     - **`-3.0 pts`** per **Critical** defect (persisted DB state silently invisible in UI; false-green verification check; false-positive gate misclassification from naive substring matching; broken API↔UI JSON contract dropping created steps).
     - **`-1.5 pts`** per **Major** defect (silent list truncation hiding >10% of items with no count; modal state clobber on poll; half-wired backend feature with dead/missing UI; broken re-upload).
     - **`-0.5 pts`** per **Minor** defect (wrong hover semantics; poll scroll-hijack; end-of-string-only `@` trigger; MCP/UI focus pin drift).
4. **D4. Live Dogfood & Self-Improvement Execution Friction (`8 pts`)**
   - *Measured from:* Real execution of Ultron on `ultron-live`: scan speed, MCP↔Cockpit parity (pins, strict gate, step queue), offline fallback usefulness, full step lifecycle reliability.

#### BLOCK B — GUSI-SIM PERCEIVED QUALITY & CRAFT (55 Points — Simulated Proxy, Evidence-Cited)

5. **D5. Mental-Model Clarity & Zero Hidden State (`18 pts`)** *(P1, P2, P4)*
   - Complete visibility of all pending/draft/approved/active steps; explicit writable `allowed_files`, `intent`, and `verify_cmd` shown *before* approval; unmistakable separation of Read-Only Focus vs writable scope; predictable `Challenge` / `Plan` / `Build` semantics; unambiguous interactive vs status controls.
6. **D6. UI Craft, Visual Hierarchy & Ergonomics (`16 pts`)** *(P3, P2, P4 — Impeccable / Krehel / Kowalski)*
   - Cohesive intentional design language (no default Tailwind-blue/slate AI slop); tight above-the-fold density (<15% dead void); tabular numerals & typography discipline; semantic hover/focus (`:focus-visible`) & explicit loading states; inspector visible alongside selection; developer keyboard flow (`Ctrl/Cmd+Enter`, `@` arrow/Enter/Esc nav).
7. **D7. Anti-Slop Architecture & Verification Trustworthiness (`21 pts`)** *(P1, P2 — Deslop / Matt Pocock deep modules / Lauren Tan verification)*
   - Deep, single-responsibility modules without 250–400 LOC god functions or multi-pass redundant graph cloning / AST re-parsing; verification checks that NEVER misreport unexecuted tests as green or collide on filenames; abstraction heuristics with low false-positive rate on idiomatic Rust/TS code.

---

### 3. Hard Veto / Cap Rules (Non-Negotiable — Never Average Away a Dealbreaker)

- **VETO-1 (Hidden Persisted State):** Persisted steps in SQLite are invisible in UI OR >10% of files/warnings are silently truncated with no count/access → **Cap D5 ≤ 7/18** and **Cap Total GUSI ≤ 68/100**.
- **VETO-2 (Blind Approval):** UI offers an `Approve` action for a Draft step without displaying its writable `allowed_files` scope → **Cap D5 ≤ 8/18** and **Cap P1 & P4 ≤ 55/100**.
- **VETO-3 (False-Green / Corrupted Verification):** Any gate/humanizer can render `✓ Tests and checks passed` when `verify_exit_code != Some(0)` OR misclassifies a failure via naive substring collision (e.g., `lifecycle.rs` → `cycle`) → **Cap D7 ≤ 9/21** and **Cap Total GUSI ≤ 72/100**.
- **VETO-4 (Unlinted / Silent-Swallow Frontend):** No JS linter configured/passing OR client JS contains silent empty `catch {}` / `.catch(() => {})` hiding failures → **Cap D2 ≤ 5/10**.
- **VETO-5 (Dogfood Hypocrisy):** Repo `health_score < 70` OR `> 6` complexity warnings (`> 20`) OR any single file cx `> 50` → **Cap D1 ≤ 7/15**.
- **VETO-6 (AI-Slop Void / Broken Affordances):** Default viewport contains >30% dead empty void OR non-destructive interactive rows use destructive error styling / clickable controls look identical to inert badges → **Cap D6 ≤ 7/16**.

---

### 4. Six Repeatable Live Acceptance Probes (Required T1 Post-Fix Evidence)

1. **Probe 1 (AST Health & Complexity):** Run `ultron scan --format json`, `get_codebase_overview`, `cargo test --workspace`. Verify `cycles_count == 0`, `health_score ≥ 80`, complexity warnings (`> 20`) reduced from `12` to `≤ 4` with max file cx `≤ 35`, zero 250+ LOC god functions in `abstraction.rs`/`gate.rs`/`human.rs`/`cockpit.rs`/`steps.rs`, and 100% tests pass.
2. **Probe 2 (JS Static Hygiene & Budget):** Run `oxlint` on `frontend/app.js` (0 errors, 0 warnings); verify exact total LOC (`index.html + style.css + app.js`) `< 1,200`; grep `app.js` for empty `catch {}` / `.catch(() => {})` (must be 0 un-surfaced failures); verify `/api/v1/cockpit` JSON no longer duplicates `vision`.
3. **Probe 3 (Full Step Queue & Informed Approval — Live Browser + DB):** With ≥2 Draft steps (`step-1`, `step-2`) in `.ultron/harness.db` and empty/cleared chat, open Cockpit UI. Assert **all** steps are visible and selectable; assert each Draft step displays `allowed_files`, `intent`, and `verify_cmd` before clicking `Approve`; submit a `Build` prompt with no active step and verify its draft step renders immediately in both thread and step queue.
4. **Probe 4 (Verification Honesty & Abstraction False-Positive Tests):**
   - (a) `humanize_gate_verdict` with `verify_exit_code: None` (both `verify_cmd: Some(...)` and `None`) MUST NOT output `passed: true` / `"Verified with ..."` — must honestly show `Not run` / `Not configured`.
   - (b) Scope violation on `crates/ultron-cli/src/commands/lifecycle.rs` MUST fail `scope` ONLY (never `dependencies` / circular loops).
   - (c) `analyze_diff_abstraction` on a diff adding an idiomatic TypeScript `type Props = ...` or 3 small Rust `new()`/`default()` delegates MUST NOT trigger `OverAbstracted`.
5. **Probe 5 (Truncation Honesty, Doc Pinning & Offline Error Surface):** Open Cockpit on `ultron-live` (85 files). Verify file list shows all files or explicit `"Showing X of 85"` + load-more; warnings show total count and clicking a warning inspects that file; uploaded docs can be pinned/unpinned and re-uploaded with the same filename; simulate `/api/v1/revision` failure and verify visible disconnected banner (not silent green).
6. **Probe 6 (Visual Craft, Density & Ergonomics — Raw T1 Screenshots):** Inspect raw 1280×800 and 1440×900 T1 PNGs: intentional non-slop design system, `< 15%` dead whitespace void, selected file's inspector visible without burying under warnings, non-red hover on file rows, clear clickable vs status pill distinction, `:focus-visible` styling, `Ctrl/Cmd+Enter` submit, and `@` picker keyboard navigation (`ArrowDown`/`Enter`/`Escape`).
