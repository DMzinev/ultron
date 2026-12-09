# Ultron v2.1 — Human-First Experience SDD Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn Ultron v2 into a 1-command, zero-jargon human workspace (`ultron`) where developers immediately understand their codebase, let AI/Ultron propose framed steps (with automatic smart context scoping instead of manual token budgets), and review plain-English summaries of what the AI built before accepting or discarding changes.

**Architecture:** Keep the 7-crate Rust engine intact; add one focused comprehension/proposer module (`ultron-harness::human`), update `context.rs` for Auto Smart Scoping (`token_budget == 0` means complete minimal neighborhood signatures without mid-task truncation), make bare `ultron` auto-init + launch on an open port, expose 5 clean human-first REST endpoints in `ultron-web`, and replace the 3-column jargon cockpit with a focused 4-tab UI (`Understand`, `Plan`, `Review`, `Rules & AI Tools`) using plain verb-first copy.

**Tech Stack:** Existing Rust workspace (`ultron-core`, `ultron-parser`, `ultron-store`, `ultron-harness`, `ultron-mcp`, `ultron-web`, `ultron-cli`), zero new runtime dependencies, vanilla embedded HTML/CSS/JS (< 1,200 total lines).

**Spec:** `docs/superpowers/specs/2026-12-09-ultron-v2-1-human-ux-design.md`

## Global Constraints
- Preserve 100% backward compatibility with all existing v2.0 CLI subcommands (`init`, `vision`, `plan`, `context`, `run`, `gate`, `approve`, `rollback`, `abort`, `hook`, `connect`, `mcp`, `ui`, `status`, `scan`) and all 7 MCP tools.
- Zero new third-party dependencies in `Cargo.toml`.
- Zero internal jargon in human-facing UI labels (no "Worktree Diff", "Guardrail Gate", "Neighborhood Baseline", "Surgical Packet", "Token Budget", or "Abort" buttons in the web UI).
- Auto Smart Scoping never truncates target or direct caller signatures unless an explicit hard `--budget` cap is requested by a CLI power user.
- Embedded frontend stays strictly `< 1,200` total lines across `index.html`, `style.css`, and `app.js`, with XSS-safe rendering (`esc()` / `textContent`), sentence-case verb-first labels, and forward-pointing empty states.
- Never delete, modify, or stage personal files (`New Text Document (2).txt`, `opps.txt`) or `.cargo/config.toml`.
- Every commit keeps `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` green.

## Review Focus
1. **Bare `ultron` launched on an uninitialized non-git or fresh git repo when default port `8000` is occupied** (must auto-initialize `.ultron/` cleanly without crashing on missing vision, and automatically pick the next free loopback port `8000..8020`) — pinned in Task 1 (`test_bare_ultron_auto_inits_and_picks_free_port`).
2. **Auto Smart Scoping (`token_budget = 0`) on large files vs explicit `--budget` cap** (auto mode must include ALL target + direct caller signatures without mid-task truncation while still excluding full file bodies and reporting honest compression; explicit `--budget N` still respects `N`) — pinned in Task 1 (`test_auto_smart_scoping_keeps_all_target_and_caller_signatures`).
3. **Offline plan proposer (`propose_steps_from_goal`) on empty/vague goals or repos with no matching filenames** (must never return 0-file broken steps or panic; falls back cleanly to top non-protected source files with clear plain-English rationale) — pinned in Task 2 (`test_propose_steps_handles_vague_goal_and_skips_protected_files`).
4. **AST change summary (`summarize_diff_changes`) on deleted files, new files, binary files, and non-AST files (e.g. `.md`, `.toml`)** (must return clean line-count summaries without panicking or showing empty gibberish) — pinned in Task 2 (`test_summarize_diff_changes_handles_new_deleted_and_non_ast_files`).
5. **1-click `Protect file` toggle while vision is locked or unlocked, plus editing/deleting only `Draft` steps** (protecting a file must update `.ultron/vision.md` + DB hash atomically without tripping tamper-dirty state; attempting to edit/delete a `Merged` or `Running` step returns `409 Conflict`) — pinned in Task 3 (`test_web_protect_file_toggle_preserves_lock_and_draft_step_crud`).

---

### Task 1: One-Command Launch (`ultron` Auto-Init + Free Port) & Auto Smart Context Scoping

**Files:**
- Modify: `crates/ultron-harness/src/context.rs`, `crates/ultron-store/src/steps.rs`, `crates/ultron-cli/src/main.rs`, `crates/ultron-cli/src/commands.rs`, `crates/ultron-web/src/lib.rs`
- Test: `crates/ultron-harness/tests/context_and_gate_tests.rs`, `crates/ultron-cli/tests/cli_e2e_tests.rs`

**Interfaces:**
- Consumes: `SqliteStore`, `compile_surgical_context`, `WebAppState::open_repo`.
- Produces:
  - `compile_surgical_context`: treats `step.token_budget == 0` as **Auto Smart Scoping** (includes all target, direct caller, and direct dependency signatures without arbitrary cutoff; still strips function bodies & unrelated files and computes honest compression vs full neighborhood files). `NewStep` default `token_budget` becomes `0` (auto); explicit `budget > 0` still enforces the hard ceiling.
  - `ultron_web::bind_available_port(preferred: u16) -> Result<(tokio::net::TcpListener, u16)>` scanning `preferred..=preferred.saturating_add(20)` on `127.0.0.1`.
  - `ultron` bare invocation (no subcommand) and `ultron ui` automatically ensure `.ultron/harness.db` + starter `.ultron/vision.md` exist (reusing `ensure_initialized`) before starting the UI server on an available port and opening the browser (unless `--no-open`).

- [ ] **Step 1: Write failing tests**
  - In `crates/ultron-harness/tests/context_and_gate_tests.rs`: add `test_auto_smart_scoping_keeps_all_target_and_caller_signatures` *(Review Focus #2)* verifying `token_budget = 0` keeps every target + caller signature on a 10-function module without truncation while compressing vs full file bodies, and explicit `token_budget = 250` still caps output.
  - In `crates/ultron-cli/tests/cli_e2e_tests.rs`: add `test_bare_ultron_auto_inits_and_picks_free_port` *(Review Focus #1)* binding a dummy `TcpListener` on a port, invoking `ultron_web::bind_available_port` (or testing `ensure_initialized` via CLI) to verify auto-init creates `.ultron/vision.md` + `.ultron/harness.db` cleanly and `bind_available_port` picks the next free port.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p ultron-harness --test context_and_gate_tests test_auto_smart_scoping; cargo test -p ultron-cli --test cli_e2e_tests test_bare_ultron`
  Expected: FAIL.

- [ ] **Step 3: Implement Auto Smart Scoping (`token_budget == 0`), `bind_available_port`, and bare `ultron` auto-init launch**
  - Update `crates/ultron-harness/src/context.rs`: skip budget trimming when `step.token_budget == 0`; keep trimming when `step.token_budget > 0`.
  - Update `crates/ultron-store/src/steps.rs` (`NewStep` default `token_budget = 0`).
  - Add `bind_available_port(preferred: u16)` in `crates/ultron-web/src/lib.rs` and auto-init helper in `crates/ultron-cli/src/commands.rs` wired into `None => handle_ui(...)` in `main.rs` (defaulting `ultron` with no args to launch the UI instead of printing `--help`, while `ultron --help` still prints help).

- [ ] **Step 4: Run tests and clippy**
  Run: `cargo fmt --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace`
  Expected: All PASS, 0 warnings.

- [ ] **Step 5: Commit**
  Run: `git add crates/ultron-harness crates/ultron-store crates/ultron-web crates/ultron-cli; git commit -m "feat(ux): add 1-command bare ultron auto-init launch and automatic smart context scoping"`

---

### Task 2: Codebase Comprehension, Plain-English AST Change Summary & Smart Plan Proposer (`ultron-harness::human`)

**Files:**
- Create: `crates/ultron-harness/src/human.rs`
- Modify: `crates/ultron-harness/src/lib.rs`
- Test: `crates/ultron-harness/tests/human_comprehension_tests.rs`

**Interfaces:**
- Consumes: `SystemGraph`, `VisionDoc`, `StructuralRule`, `GateVerdict`, `PosixPath` (`ultron-core`), `parse_source`, `ParserRegistry` (`ultron-parser`), `parse_unified_diff`, `extract_file_patch`, `apply_patch_in_memory`, `is_file_deleted_in_diff`, `detect_verify_command` (`ultron-harness`).
- Produces in `ultron_harness`:
  - `CodebaseOverview { total_files, total_edges, health_score, areas: Vec<AreaSummary>, shared_files: Vec<FileCard>, files: Vec<FileCard>, warnings: Vec<PlainWarning> }`
  - `AreaSummary { name, file_count, languages, protected_count }`
  - `FileCard { path, area, language, line_count, max_complexity, caller_count, callers, dependencies, symbols: Vec<String>, is_protected, risk_note: Option<String> }`
  - `PlainWarning { severity, title, explanation, files }`
  - `summarize_codebase(graph: &SystemGraph, vision: &VisionDoc) -> CodebaseOverview`
  - `FileChangeSummary { path, status: String, lines_added, lines_removed, added_symbols, modified_symbols, removed_symbols, headline }`
  - `summarize_diff_changes(repo_root: &Path, graph: &SystemGraph, diff_text: &str, diff_already_applied: bool) -> Vec<FileChangeSummary>`
  - `PlainCheck { id, label, passed, detail }`
  - `humanize_gate_verdict(verdict: &GateVerdict, step: &PlanStep) -> Vec<PlainCheck>` (4 plain checks: stayed in approved files, respected project rules, clean dependencies, tests passed)
  - `ProposedStep { title, intent, allowed_files, forbidden_files, verify_cmd, rationale }`
  - `propose_steps_from_goal(repo_root: &Path, graph: &SystemGraph, vision: &VisionDoc, goal: &str) -> Vec<ProposedStep>` (offline deterministic graph + symbol/path matcher; never includes protected files in `allowed_files`; groups multi-area matches into 1–3 crisp sequential steps with plain rationale).

- [ ] **Step 1: Write failing tests in `crates/ultron-harness/tests/human_comprehension_tests.rs`**
  - `test_summarize_codebase_groups_areas_marks_protected_and_explains_cycles`: asserts areas, `caller_count`, `is_protected == true` for files matching `ProtectedPath`, and plain-English circular loop warning.
  - `test_summarize_diff_changes_handles_new_deleted_and_non_ast_files` *(Review Focus #4)*: verifies Python/Rust diff detects `added_symbols` (`apply_discount`), `modified_symbols`, `removed_symbols`, plus clean non-panicking summaries for a new file, a deleted file, a binary file, and a `.md` file.
  - `test_propose_steps_handles_vague_goal_and_skips_protected_files` *(Review Focus #3)*: verifies goal `"add discount calculation to pricing without breaking auth"` proposes step targeting `src/pricing.py` (excluding protected `src/auth.py`), and vague goal `"clean things up"` still returns a sensible non-empty fallback step without panicking.
  - `test_humanize_gate_verdict_produces_four_plain_checks`: asserts clean verdict yields 4 passing plain checks and out-of-scope / rule-violation verdict marks the exact corresponding check `passed == false` with plain detail.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p ultron-harness --test human_comprehension_tests`
  Expected: FAIL.

- [ ] **Step 3: Implement `crates/ultron-harness/src/human.rs` and export from `crates/ultron-harness/src/lib.rs`**
  Keep concise, boring Ponytail Rust (~280–380 lines total), reusing `globset` + `parse_source` + `parse_unified_diff`.

- [ ] **Step 4: Run tests and clippy**
  Run: `cargo fmt --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test -p ultron-harness`
  Expected: All PASS, 0 warnings.

- [ ] **Step 5: Commit**
  Run: `git add crates/ultron-harness; git commit -m "feat(harness): add plain-English codebase overview, AST change summary, and offline plan proposer"`

---

### Task 3: Human-First REST APIs (`ultron-web` + `ultron-store` Draft Step Edit/Delete)

**Files:**
- Modify: `crates/ultron-store/src/steps.rs`, `crates/ultron-web/src/lib.rs`, `crates/ultron-web/src/routes.rs`
- Test: `crates/ultron-web/tests/web_api_tests.rs`

**Interfaces:**
- Consumes: `summarize_codebase`, `summarize_diff_changes`, `humanize_gate_verdict`, `propose_steps_from_goal`, `install_pre_commit_hook`, `uninstall_pre_commit_hook`, `pre_commit_hook_status` (`ultron-harness`), `McpInstaller` (`ultron-mcp`).
- Produces:
  - In `SqliteStore`: `update_draft_step(step_id, title, intent, allowed_files, forbidden_files, verify_cmd) -> Result<PlanStep>` and `delete_draft_step(step_id) -> Result<()>` (strictly rejecting non-`Draft` steps with `StoreError::InvalidStepTransition`).
  - New `ultron-web` routes (keeping all existing v2.0 routes intact):
    - `GET /api/v1/codebase` -> `CodebaseOverview`
    - `POST /api/v1/rules/protect` (`{ "path": "src/auth.py", "protected": true }`) -> toggles `StructuralRule::ProtectedPath` in `.ultron/vision.md` + DB atomically, preserving lock state cleanly (no tamper dirty state!).
    - `POST /api/v1/plan/propose` (`{ "goal": "..." }`) -> runs `propose_steps_from_goal`, persists proposed steps as `Draft` steps (with `token_budget = 0` auto-scoping), returns created steps + rationales.
    - `PUT /api/v1/steps/:id` & `DELETE /api/v1/steps/:id` -> edits or removes `Draft` steps (returns `409 Conflict` for non-`Draft` steps).
    - `GET /api/v1/integrations` & `POST /api/v1/connect` (`{ "client": "cursor", "global": false, "sync_instructions": true }`) & `POST /api/v1/hook` (`{ "enabled": true }`) -> 1-click AI tool connection + pre-commit safety toggle + ready-to-copy starter prompt for AI chats!
    - Enrich `GET /api/v1/steps/:id/diff` response with `change_summary: Vec<FileChangeSummary>` and `plain_checks: Vec<PlainCheck>` (plus ready-to-copy `agent_prompt` on step detail/status).

- [ ] **Step 1: Write failing tests in `crates/ultron-web/tests/web_api_tests.rs`**
  - `test_web_codebase_overview_and_propose_plan_flow`: asserts `GET /api/v1/codebase` returns areas, file cards, and callers; `POST /api/v1/plan/propose` creates draft step(s) with `token_budget == 0` and inferred `allowed_files`.
  - `test_web_protect_file_toggle_preserves_lock_and_draft_step_crud` *(Review Focus #5)*: locks vision, calls `POST /api/v1/rules/protect` to protect `src/auth.py` -> asserts vision stays `locked == true && dirty == false` and `GET /api/v1/codebase` marks `src/auth.py` `is_protected == true`; edits & deletes a `Draft` step via `PUT`/`DELETE`, and verifies `PUT`/`DELETE` on an `Approved` step returns `409 Conflict`.
  - `test_web_diff_includes_plain_change_summary_and_hook_connect_endpoints`: asserts `GET /api/v1/steps/:id/diff` includes `change_summary` + `plain_checks`, and `POST /api/v1/hook` toggles `.git/hooks/pre-commit` cleanly.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p ultron-web --test web_api_tests`
  Expected: FAIL.

- [ ] **Step 3: Implement `update_draft_step` / `delete_draft_step` in `ultron-store` and wire new routes in `crates/ultron-web/src/{lib.rs,routes.rs}`**

- [ ] **Step 4: Run tests and clippy**
  Run: `cargo fmt --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test -p ultron-store -p ultron-web`
  Expected: All PASS, 0 warnings.

- [ ] **Step 5: Commit**
  Run: `git add crates/ultron-store crates/ultron-web; git commit -m "feat(web,store): add codebase explorer, 1-click protect, plan proposer, draft CRUD, and plain review summaries"`

---

### Task 4: Human-First 4-Tab Web UI Redesign (`Understand` · `Plan` · `Review` · `Rules & AI Tools`)

**Files:**
- Modify: `crates/ultron-web/frontend/index.html`, `crates/ultron-web/frontend/style.css`, `crates/ultron-web/frontend/app.js`, `crates/ultron-web/tests/web_api_tests.rs`

**Interfaces:**
- Consumes: `GET /api/v1/status`, `GET /api/v1/codebase`, `POST /api/v1/rules/protect`, `GET/PUT /api/v1/vision`, `POST /api/v1/vision/{lock,unlock}`, `GET/POST /api/v1/steps`, `POST /api/v1/plan/propose`, `PUT/DELETE /api/v1/steps/:id`, `POST /api/v1/steps/:id/{approve-plan,run,gate,merge,rollback,abort}`, `GET /api/v1/steps/:id/diff`, `GET /api/v1/integrations`, `POST /api/v1/connect`, `POST /api/v1/hook`.
- Produces: Clean, calm, responsive, zero-jargon 4-tab SPA (`< 1,200` total lines across `index.html`, `style.css`, `app.js`):
  1. **`Understand`** (default tab): Repository summary strip, plain-English health alerts, Areas grid, File explorer & File Detail drawer (functions/classes, *"Used by"*, *"Depends on"*, 1-click **`Protect file`** toggle).
  2. **`Plan`**: One clear input (*"What do you want to build or fix?"* → **`Propose plan`**), sequential step list showing plain intent + editable file chips + **`Approve step`** / **`Edit`** / **`Remove`** (ZERO `Token Budget` input!). Collapsible "Add step manually" tucked cleanly out of sight for power users.
  3. **`Review`**: Contextual action bar showing ONLY relevant buttons (`Copy prompt for AI`, `Run step`, `Check changes`, `Accept changes`, `Discard changes`, `Cancel`), 4 plain green/red safety checks, plain-English AST Change Summary (*Added / Updated / Removed*), and expandable unified diff.
  4. **`Rules & AI Tools`**: Clean Vision editor + lock toggle, visual chips for Protected files & Forbidden connections (no raw DSL syntax needed!), and 1-click **Connect AI Tool** buttons + **Git commit safety check** toggle + ready-to-copy prompt.

- [ ] **Step 1: Update `test_embedded_spa_under_800_lines_and_zero_game_assets` in `crates/ultron-web/tests/web_api_tests.rs`**
  Update to `test_embedded_spa_lean_zero_jargon_and_zero_game_assets`: assert total lines across embedded `index.html`, `style.css`, `app.js` `< 1,200`, assert zero game strings (`simulator`, `audio.js`, `questline`, `playtest`), assert zero human-facing jargon strings (`Worktree Diff`, `Guardrail Gate`, `Neighborhood Baseline`, `Token Budget`), and assert the 4 tabs (`Understand`, `Plan`, `Review`, `Rules`) exist.

- [ ] **Step 2: Run test to verify failure**
  Run: `cargo test -p ultron-web --test web_api_tests test_embedded_spa`
  Expected: FAIL (current HTML contains `Worktree Diff`, `Guardrail Gate`, `Neighborhood Baseline`, `Token Budget`).

- [ ] **Step 3: Redesign `crates/ultron-web/frontend/{index.html,style.css,app.js}` following `better-writing` & Ponytail principles**
  - Sentence case consistently, verb-first buttons (`Propose plan`, `Approve step`, `Accept changes`, `Discard changes`, `Protect file`, `Copy prompt`), helpful forward-pointing empty states, `esc()` / `textContent` XSS safety, clean keyboard-accessible tabs (`role="tab"`, `aria-selected`).

- [ ] **Step 4: Run tests and clippy**
  Run: `cargo fmt --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test -p ultron-web`
  Expected: All PASS, 0 warnings.

- [ ] **Step 5: Commit**
  Run: `git add crates/ultron-web; git commit -m "feat(ui): redesign Control Room into zero-jargon 4-tab human workspace (Understand, Plan, Review, Rules)"`

---

### Task 5: End-to-End Verification, Live Browser UX Check, Updated `README.md` & `v2.1.0` Prep

**Files:**
- Modify: `README.md`, `Cargo.toml` (bump workspace version to `"2.1.0"` only if ready for release — otherwise keep `"2.0.0"` until user asks to cut `v2.1.0`)

**Interfaces:**
- Consumes: Full workspace (`ultron-core`, `ultron-parser`, `ultron-store`, `ultron-harness`, `ultron-mcp`, `ultron-web`, `ultron-cli`).
- Produces: Updated `README.md` leading with **1-command launch (`ultron`)**, full passing workspace verification (`fmt`, `clippy`, `test`, `harness_eval`, `cargo build --release --bin ultron`), and a live browser visual verification pass across all 4 tabs (`Understand`, `Plan`, `Review`, `Rules & AI Tools`) with zero console errors.

- [ ] **Step 1: Update `README.md` to lead with 1-command `ultron` launch and the 4-tab human workflow (`Understand` -> `Plan` -> `Review` -> `Rules & AI Tools`), keeping CLI/MCP reference cleanly underneath**

- [ ] **Step 2: Run full workspace verification**
  Run: `cargo fmt --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace; cargo test -p ultron-harness --test harness_eval -- --nocapture; cargo build --release --bin ultron`
  Expected: 100% PASS, 0 warnings.

- [ ] **Step 3: Live human-flow smoke check in browser on a fresh repo**
  Launch `ultron` against a clean temp repo, open in browser, verify `Understand` (file card + `Protect file`), `Plan` (`Propose plan` -> `Approve step`), `Review` (plain checks + AST change summary + `Accept`/`Discard`), and `Rules & AI Tools` render cleanly with zero console errors, then stop the temp server.

- [ ] **Step 4: Commit**
  Run: `git add README.md; git commit -m "docs(readme): lead with 1-command ultron launch and human-first v2.1 workflow"`
