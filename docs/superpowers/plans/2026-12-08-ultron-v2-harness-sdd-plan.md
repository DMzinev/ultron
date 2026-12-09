# Ultron v2 — Anti-Drift AI Coding Harness SDD Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Transform `DMzinev/ultron` into a clean, single-binary Rust AI coding harness (`ultron`) that locks product vision, frames work into strictly sequential steps, compiles zero-cost surgical context, enforces deterministic pre-commit/pre-merge guardrails, connects universally via MCP, and ships in two clean milestones with green multi-OS CI and GitHub Releases.

**Architecture:** Archive Python v1.5 under tag `v1.5-python-legacy`, reset onto branch `v2/harness`, consolidate the salvaged Rust workspace into deep crates (`ultron-core`, `ultron-parser`, `ultron-store`, `ultron-harness`, `ultron-mcp`, `ultron-web`, `ultron-cli`), deliver Milestone 1 (core vertical slice: Vision Lock, Sequential Steps, Surgical Context, Guardrail Gate, Git Pre-Commit Hook, Worktrees, Packet/CLI Runners, Multi-Repo MCP, CLI, CI) first, then layer Milestone 2 (`--runner api`, lean `<800` LOC `ultron ui`, deterministic `harness_eval` benchmark, and cross-platform Release workflow).

**Tech Stack:** Rust (2021 edition), `tree-sitter` (8 grammars), `petgraph`, `rusqlite` (bundled SQLite WAL), `ignore`, `globset`, `toml`, `clap`, `tokio`, `axum`, `rust-embed`, `reqwest` (`rustls-tls`, Milestone 2), GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-12-08-ultron-v2-harness-design.md`

## Global Constraints
- Single native zero-runtime-dependency Rust binary (`ultron`); never add Python/Node runtime requirements.
- Archive `release/1.5.0rc1-stabilization` (`0516354`) under annotated tag `v1.5-python-legacy`; do ALL v2 work on branch `v2/harness`.
- Never delete, modify, or stage unrelated loose personal files in workspace root (`New Text Document (2).txt`, `opps.txt`).
- Zero mocked/hardcoded production state (no fake sandboxes/missions, no `from ultron.`, no hardcoded `"core/models.py"` or `"cargo test --all"`).
- Fail-closed Vision Lock: `.ultron/vision.md` is unconditionally forbidden during steps; hash mismatch while locked marks vision `dirty`/`unlocked` and blocks execution.
- Strictly one active (`running` or `gated`) step per repository at a time, enforced in SQLite via partial unique index; crash recovery via `ultron abort`.
- External CLI runners (`claude`, `codex`, `aider`, `gemini`) require explicit `--auto-edit` or `allow_auto_edit = true` before passing auto-write flags.
- `ultron connect` writes repo-local configs only by default; user-global dotfiles require `--global`.
- All paths stored in `SystemGraph`, SQLite, and diffs normalize to POSIX forward slashes via `PosixPath` (Windows first-class).
- All tests run 100% offline and deterministically; every commit keeps `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` green.

## Review Focus
1. **Windows backslash paths in diffs, globs, and CLI arguments** (`src\auth.rs` must normalize via `PosixPath` and match `allowed_files` / `forbidden_files` / `SystemGraph` identically to `src/auth.rs`) — pinned in Task 4 (`test_gate_normalizes_windows_paths`).
2. **Empty diffs, `/dev/null` file additions/deletions, and binary file notices in unified diffs** (must never panic `parse_unified_diff` or skip boundary checks) — pinned in Task 4 (`test_gate_handles_empty_new_deleted_and_binary_diffs`).
3. **Non-git directory or git repository with unborn `HEAD` (zero commits)** (must return structured errors explaining git/commit prerequisite instead of panicking or leaving partial `.ultron/worktrees/` debris) — pinned in Task 5 (`test_worktree_and_hook_fail_cleanly_on_non_git_or_unborn_head`).
4. **Malformed or externally modified `.ultron/vision.md` while locked** (missing headings, empty file, or agent edit must never panic or silently unlock-and-run; hash mismatch fails closed) — pinned in Task 3 (`test_vision_tamper_fails_closed_and_malformed_md_errors_cleanly`).
5. **Crashed `running` step lock recovery & malformed JSON-RPC stdio frames in `ultron mcp`** (dead `runner_pid` detected and cleanly recoverable via `ultron abort`; invalid JSON frame returns JSON-RPC `-32700` without crashing the server loop) — pinned in Task 3 (`test_abort_recovers_stuck_running_step`) and Task 6 (`test_mcp_recovers_from_malformed_json_frame`).

---

## Milestone 1 — Core Vertical Slice (Shippable v2.0-alpha)

### Task 1: Safe Git Cutover, Legacy Tag, Workspace Consolidation & CI Baseline

**Files:**
- Modify: `Cargo.toml`, `.gitignore`, `.github/workflows/ci.yml`
- Delete (on `v2/harness` only, after tagging `v1.5-python-legacy`): `ultron/`, `umags/`, `synapse_project/`, `memory/`, `launcher/`, `scripts/`, `docs/` (except `docs/superpowers/`), `pyproject.toml`, `setup.py`, `ultron.spec`, `requirements.txt`, `uv.lock`, `launcher.py`, `start.py`, `start.bat`, `verify_release.py`, `benchmark_matrix.json`, `OSS_BENCHMARK_REPORT.md`, `PROJECT_LOG.md`, `ROADMAP.md`, `MANIFEST.in`, `.github/actions/`, `.github/workflows/test-action.yml`, `.github/workflows/release.yml`, `.agents/`, `crates/ultron-core/src/playtest.rs`, `crates/ultron-guardrail/`, `crates/ultron-synthesizer/`, `crates/ultron-web/` (rebuilt clean in Milestone 2 Task 9)
- Create: `crates/ultron-harness/Cargo.toml`, `crates/ultron-harness/src/lib.rs`

**Interfaces:**
- Consumes: Clean git state on `release/1.5.0rc1-stabilization` (`0516354`) and untracked Rust crates (`crates/ultron-core`, `crates/ultron-parser`, `crates/ultron-store`, `crates/ultron-mcp`, `crates/ultron-cli`, plus `crates/ultron-web/src/worktree.rs` preserved into `crates/ultron-harness/src/worktree.rs`).
- Produces: Annotated git tag `v1.5-python-legacy` on `0516354`; branch `v2/harness` containing the clean 6-crate Milestone 1 Rust workspace (`ultron-core`, `ultron-parser`, `ultron-store`, `ultron-harness`, `ultron-mcp`, `ultron-cli`), zero legacy Python/game bloat, `.gitignore` ignoring `target/`, `.ultron/harness.db*`, `.ultron/worktrees/`, `New Text Document (2).txt`, `opps.txt`, and cross-platform `.github/workflows/ci.yml`.

- [ ] **Step 1: Tag clean legacy baseline without touching untracked Rust crates or personal `.txt` files**
  Run: `git tag -a v1.5-python-legacy 0516354 -m "Archive Ultron v1.5 Python control plane prior to v2 Rust harness reset"`
  Verify: `git rev-parse v1.5-python-legacy^{commit}` outputs `0516354...`

- [ ] **Step 2: Create branch `v2/harness` from `0516354` preserving untracked Rust crates and personal files**
  Run: `git checkout -b v2/harness 0516354` (discarding only the 4 dirty tracked legacy edits on `PROJECT_LOG.md`, `ROADMAP.md`, `.gitignore`, `ultron/interfaces/cli/formatting.py` via `git checkout -- ...` BEFORE switching if git blocks branch creation; NEVER run `git clean -fd`).
  Verify: `Test-Path crates/ultron-core/src/lib.rs`, `Test-Path "New Text Document (2).txt"`, `Test-Path opps.txt`, and `Test-Path docs/superpowers/specs/2026-12-08-ultron-v2-harness-design.md` all return `True`.

- [ ] **Step 3: Salvage `worktree.rs` & diff/envelope primitives before retiring old crates and legacy Python tree**
  Move `crates/ultron-web/src/worktree.rs` -> `crates/ultron-harness/src/worktree.rs`, `crates/ultron-guardrail/src/diff.rs` -> `crates/ultron-harness/src/diff.rs`, and remove legacy Python/UMAGS/Synapse/game directories (`ultron/`, `umags/`, `synapse_project/`, `memory/`, `launcher/`, `scripts/`, `.agents/`, `.github/actions/`, `crates/ultron-core/src/playtest.rs`, `crates/ultron-guardrail/`, `crates/ultron-synthesizer/`, `crates/ultron-web/`). Keep `docs/superpowers/`, `LICENSE`, `CODE_OF_CONDUCT.md`, `CONTRIBUTING.md`, `SECURITY.md`, `.editorconfig`.

- [ ] **Step 4: Update root `Cargo.toml`, create minimal `crates/ultron-harness`, update `.gitignore`, and write clean Rust `.github/workflows/ci.yml`**
  - Root `Cargo.toml` workspace members (Milestone 1): `ultron-core`, `ultron-parser`, `ultron-store`, `ultron-harness`, `ultron-mcp`, `ultron-cli`; workspace version `"2.0.0"`; add workspace deps `ignore = "0.4"`, `globset = "0.4"`, `toml = "0.8"`.
  - Remove `playtest` exports from `crates/ultron-core/src/lib.rs`, temporarily strip removed crate references from `crates/ultron-mcp/Cargo.toml` and `crates/ultron-cli/Cargo.toml` so workspace compiles cleanly.
  - `.github/workflows/ci.yml`: matrix `ubuntu-latest`, `windows-latest`, `macos-latest` running `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` on push/PR to `master`, `main`, `v2/**`.

- [ ] **Step 5: Verify clean compilation and confirm personal files are untouched and untracked**
  Run: `cargo check --workspace; git status --short`
  Expected: `cargo check --workspace` exits `0`; `New Text Document (2).txt` and `opps.txt` are not staged (listed in `.gitignore` or ignored locally via `.git/info/exclude`).

- [ ] **Step 6: Commit Milestone 1 clean baseline**
  Run: `git add -A; git reset -- "New Text Document (2).txt" opps.txt; git commit -m "chore(v2): reset workspace to lean Rust harness baseline and Rust CI"`

---

### Task 2: `ultron-core` Harness Domain Models & `ultron-parser` Hardened Signatures + `.gitignore` Scanner

**Files:**
- Create: `crates/ultron-core/src/models/harness.rs`
- Modify: `crates/ultron-core/src/models/mod.rs`, `crates/ultron-core/src/lib.rs`
- Modify: `crates/ultron-parser/Cargo.toml`, `crates/ultron-parser/src/scanner.rs`, `crates/ultron-parser/src/lib.rs`
- Test: `crates/ultron-core/src/models/harness.rs` (unit tests), `crates/ultron-parser/tests/signature_and_scanner_tests.rs`

**Interfaces:**
- Consumes: `PosixPath`, `Language`, `SymbolRecord`, `Signature`, `Parameter`, `SystemGraph` from `crates/ultron-core`.
- Produces:
  - `ultron_core`: `VisionDoc`, `StructuralRule` (`ProtectedPath(String)`, `ForbidImport { from: String, to: String }`, `MaxComplexity(u32)`), `PlanStep`, `StepStatus` (`Draft | Approved | Running | Gated | Merged | RolledBack`), `ExecutionMode` (`Worktree | Direct`), `GateVerdict`, `TelemetryEvent`.
  - `ultron_parser`: `scan_supported_files(root: &Path) -> Vec<(PosixPath, Language)>` (respecting `.gitignore` + skipping `.ultron/`, `.git/`, `target/`, `node_modules/`, `.venv/`, `dist/`, `build/`), `parse_source(path: &PosixPath, content: &str, language: Language) -> Result<ExtractedFile>` (populating `SymbolRecord.signature: Some(Signature)` and `is_exported` across Rust `pub`/free/`impl` items, Python functions & class methods, TS/JS `export` functions & class methods, while keeping Go/Java/C/C++ working), `refresh_graph_files(root: &Path, graph: &mut SystemGraph, changed: &[PosixPath]) -> Result<usize>`.

- [ ] **Step 1: Write failing tests for harness models, `.gitignore` scanning, and Rust/Python/TS signature extraction**
  Create `crates/ultron-parser/tests/signature_and_scanner_tests.rs` asserting:
  - `test_scanner_respects_gitignore_and_skips_ultron_dir`: temp dir with `.gitignore` ignoring `ignored_dir/`, plus `.ultron/worktrees/s1/foo.rs` and `src/app.rs`; `scan_supported_files` returns ONLY `src/app.rs`.
  - `test_rust_extracts_pub_fn_and_impl_method_signatures`: parses `pub fn login(user: &str, retries: u32) -> bool` and `impl Auth { pub fn verify(&self, token: &str) -> Result<(), Error> }` and asserts `sym.signature.is_some()`, `sig.parameters.len() == 2`, `sig.is_public == true`, `sig.return_type == Some("bool".into())`.
  - `test_python_extracts_class_method_signatures`: parses `class Billing:\n    def charge(self, amount: int, currency: str = "USD") -> bool:` and asserts `SymbolKind::Method`, `qualified_name == Some("Billing.charge")`, `sig.min_args() == 2`, `sig.max_args() == Some(3)`.
  - `test_ts_extracts_exported_fn_and_class_method_signatures`: parses `export async function fetchOrder(id: string): Promise<Order>` and `export class Store { save(key: string, val: number): void {} }` and asserts `is_exported == true`, `sig.is_async == true` on `fetchOrder`, and `Store.save` method extracted with 2 parameters.
  - `test_go_java_c_cpp_still_parse_cleanly`: parses minimal valid snippets for Go, Java, C, C++ and asserts non-empty symbols.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p ultron-parser --test signature_and_scanner_tests`
  Expected: FAIL (signatures currently `None`, `.ultron` and `.gitignore` not filtered, nested methods/exports skipped).

- [ ] **Step 3: Add harness domain models in `crates/ultron-core/src/models/harness.rs` and export from `ultron-core`**
  Define `VisionDoc`, `StructuralRule`, `PlanStep`, `StepStatus`, `ExecutionMode`, `GateVerdict`, and `TelemetryEvent` with `Serialize`, `Deserialize`, `Debug`, `Clone`, `PartialEq` and clean `as_str()`/`from_str()` helpers on `StepStatus` and `ExecutionMode`.

- [ ] **Step 4: Upgrade `crates/ultron-parser/src/scanner.rs` and `crates/ultron-parser/src/lib.rs`**
  - Use `ignore::WalkBuilder::new(root)` with `.hidden(false)`, `.git_ignore(true)`, `.git_global(false)` and directory skip filter including `.ultron`, `.git`, `target`, `node_modules`, `.venv`, `dist`, `build`, `__pycache__`.
  - Implement recursive extraction for Python (`class_definition` -> `block` -> `function_definition`), Rust (`function_item`, `struct_item`, `trait_item`, `impl_item` -> `declaration_list` -> `function_item`, visibility `visibility_modifier`), and TS/JS (`export_statement` unwrapping `function_declaration`/`class_declaration`/`lexical_declaration`, class `method_definition`) populating `Signature { name, parameters, return_type, is_async, is_public }` and `is_exported`.
  - Add `refresh_graph_files(root: &Path, graph: &mut SystemGraph, changed: &[PosixPath]) -> Result<usize>` re-parsing changed/existing files and re-running `CrossFileResolver::resolve_graph`.

- [ ] **Step 5: Run tests and clippy**
  Run: `cargo test -p ultron-core -p ultron-parser; cargo clippy -p ultron-core -p ultron-parser --all-targets -- -D warnings`
  Expected: All tests PASS, zero warnings.

- [ ] **Step 6: Commit**
  Run: `git add crates/ultron-core crates/ultron-parser Cargo.lock; git commit -m "feat(core,parser): add harness domain models, gitignore scanner, and deep signature extraction"`

---

### Task 3: `ultron-store` SQLite WAL v1–v4 Migrations, Fail-Closed `vision.md` Sync, Single-Active-Step & Stale-Step Abort

**Files:**
- Delete: `crates/ultron-store/src/lore.rs`
- Create: `crates/ultron-store/src/vision.rs`, `crates/ultron-store/src/steps.rs`, `crates/ultron-store/src/telemetry.rs`
- Modify: `crates/ultron-store/src/migrations.rs`, `crates/ultron-store/src/lib.rs`, `crates/ultron-store/src/error.rs`
- Test: `crates/ultron-store/tests/harness_store_tests.rs`

**Interfaces:**
- Consumes: `VisionDoc`, `StructuralRule`, `PlanStep`, `StepStatus`, `ExecutionMode`, `GateVerdict`, `TelemetryEvent` from `ultron-core`.
- Produces on `SqliteStore`:
  - `open(path: impl AsRef<Path>) -> Result<Self>` & `in_memory() -> Result<Self>` (runs `SCHEMA_V1`..`SCHEMA_V4` idempotently; `steps` has partial unique index `idx_steps_single_active ON steps(repo_id) WHERE status IN ('running', 'gated')`).
  - `vision.rs`: `parse_vision_markdown(md: &str) -> Result<VisionDoc>`, `render_vision_markdown(doc: &VisionDoc) -> String`, `hash_vision_markdown(md: &str) -> String`, `sync_and_verify_vision(&self, repo_id: &str, vision_path: &Path) -> Result<VisionDoc>` (fail-closed tamper detection), `lock_vision(&self, repo_id: &str, vision_path: &Path) -> Result<VisionDoc>`, `unlock_vision(&self, repo_id: &str) -> Result<()>`, `save_vision_atomic(&self, repo_id: &str, vision_path: &Path, doc: &VisionDoc, expected_hash: Option<&str>) -> Result<VisionDoc>` (returns `StoreError::VisionConflict` if stale).
  - `steps.rs`: `create_step(...) -> Result<PlanStep>`, `list_steps(repo_id) -> Result<Vec<PlanStep>>`, `get_step(step_id) -> Result<Option<PlanStep>>`, `get_active_step(repo_id) -> Result<Option<PlanStep>>`, `approve_step_plan(step_id) -> Result<PlanStep>`, `start_step(repo_id, step_id, mode, branch, worktree_path, runner_pid: Option<u32>) -> Result<PlanStep>`, `mark_step_gated(step_id, verdict: &GateVerdict) -> Result<PlanStep>`, `mark_step_merged(step_id) -> Result<PlanStep>`, `mark_step_rolled_back(step_id) -> Result<PlanStep>`, `abort_active_step(repo_id, step_id: Option<&str>) -> Result<PlanStep>` (transitions `running -> approved`, clears `runner_pid`/`worktree_*`).
  - `telemetry.rs`: `record_telemetry(&self, repo_id: &str, event: &TelemetryEvent) -> Result<()>`, `telemetry_summary(&self, repo_id: &str) -> Result<TelemetrySummary>`.

- [ ] **Step 1: Write failing tests in `crates/ultron-store/tests/harness_store_tests.rs`**
  Include tests:
  - `test_migrations_v1_through_v4_idempotent`: opening DB twice succeeds and creates `visions`, `steps`, `telemetry_events`.
  - `test_vision_lock_roundtrip_and_structural_rules_parsing`: writes `.ultron/vision.md` with `## Vision`, `## Goals`, `## Non-Goals`, `## Key Decisions`, `## Structural Rules` (`protected: src/auth/**`, `forbid_import: ui/** -> db/**`, `max_complexity: 12`), locks it, reloads via `sync_and_verify_vision`, asserts `locked == true`, `dirty == false`, 3 parsed rules.
  - `test_vision_tamper_fails_closed_and_malformed_md_errors_cleanly` *(Review Focus #4)*: modifies `.ultron/vision.md` on disk after locking; asserts `sync_and_verify_vision` returns `locked == false && dirty == true`; tests empty file and file missing `## Vision` return explicit `StoreError::InvalidVision`.
  - `test_single_active_step_enforced_by_db`: creates Step 1 and Step 2, approves both, starts Step 1 (`running`), asserts starting Step 2 returns `StoreError::ActiveStepExists`; transitions Step 1 to `gated`, asserts starting Step 2 STILL fails until Step 1 is `merged` or `rolled_back`.
  - `test_abort_recovers_stuck_running_step` *(Review Focus #5)*: starts Step 1 with `runner_pid = Some(999999)`, calls `abort_active_step`, asserts Step 1 returns to `StepStatus::Approved` with `worktree_path == None` and `get_active_step` returns `None`, allowing Step 1 or Step 2 to start cleanly.
  - `test_gated_failed_step_can_reenter_running`: marks Step 1 `gated` (`passed = false`), calls `start_step` on Step 1 again, asserts transition `gated -> running` succeeds while preserving `last_gate`.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p ultron-store --test harness_store_tests`
  Expected: FAIL (modules/methods not implemented).

- [ ] **Step 3: Implement `migrations.rs`, `vision.rs`, `steps.rs`, `telemetry.rs`, and wire `crates/ultron-store/src/lib.rs`**
  - Replace `SCHEMA_V2` (`lore_*`) with clean `SCHEMA_V2` (`visions`), `SCHEMA_V3` (`steps` with `runner_pid INTEGER`, `started_at TEXT`, and partial unique index `WHERE status IN ('running', 'gated')`), and `SCHEMA_V4` (`telemetry_events` storing `packet_tokens` and `neighborhood_baseline_tokens`).
  - Normalize `\r\n` -> `\n` inside `hash_vision_markdown` so Windows/Linux checkouts produce identical SHA-256 lock hashes.

- [ ] **Step 4: Run tests and clippy**
  Run: `cargo test -p ultron-store; cargo clippy -p ultron-store --all-targets -- -D warnings`
  Expected: All tests PASS, zero warnings.

- [ ] **Step 5: Commit**
  Run: `git add crates/ultron-store; git commit -m "feat(store): add v1-v4 harness schema, fail-closed vision sync, single-active-step and abort recovery"`

---

### Task 4: `ultron-harness` Surgical Context Compiler (Honest Baseline) & Guardrail Gate

**Files:**
- Create: `crates/ultron-harness/src/context.rs`, `crates/ultron-harness/src/gate.rs`, `crates/ultron-harness/src/renderers.rs`, `crates/ultron-harness/src/error.rs`
- Modify: `crates/ultron-harness/Cargo.toml`, `crates/ultron-harness/src/diff.rs`, `crates/ultron-harness/src/lib.rs`
- Test: `crates/ultron-harness/tests/context_and_gate_tests.rs`

**Interfaces:**
- Consumes: `SystemGraph`, `VisionDoc`, `StructuralRule`, `PlanStep`, `GateVerdict` (`ultron-core`); `parse_source`, `CrossFileResolver` (`ultron-parser`).
- Produces in `ultron-harness`:
  - `SurgicalPacket` (fields: `step_id`, `vision_summary`, `non_goals`, `structural_rules`, `allowed_files`, `forbidden_files`, `acceptance_criteria`, `verify_cmd`, `prior_remediation`, `target_signatures`, `caller_signatures`, `dependency_signatures`, `packet_tokens`, `neighborhood_baseline_tokens`, `compression_pct`).
  - `compile_surgical_context(repo_root: &Path, graph: &SystemGraph, vision: &VisionDoc, step: &PlanStep) -> Result<SurgicalPacket>`
  - `detect_verify_command(repo_root: &Path) -> Option<String>` (`Cargo.toml` -> `cargo test`, `pyproject.toml`/`pytest.ini` -> `pytest`, `package.json` -> `npm test`, `go.mod` -> `go test ./...`).
  - `render_packet(packet: &SurgicalPacket, format: PacketFormat) -> String` (`Markdown | ClaudeXml | Cursor | Json`).
  - `GateOptions { strict_heuristics: bool, run_verify_cmd: bool, verify_timeout_secs: u64 }`
  - `evaluate_diff_gate(repo_root: &Path, graph: &SystemGraph, vision: &VisionDoc, step: &PlanStep, diff_text: &str, opts: &GateOptions) -> Result<GateVerdict>`

- [ ] **Step 1: Write failing tests in `crates/ultron-harness/tests/context_and_gate_tests.rs`**
  Include tests:
  - `test_surgical_context_respects_budget_and_uses_neighborhood_baseline`: 5-file temp repo (target + 1 caller + 1 dep + 2 unrelated huge files); asserts `packet.packet_tokens <= step.token_budget`, `neighborhood_baseline_tokens` equals `(target + caller + dep) chars / 4` (EXCLUDING the 2 unrelated huge files!), target/caller signatures included, and `detect_verify_command` detects `cargo test` vs `pytest`.
  - `test_gate_blocks_out_of_scope_forbidden_and_vision_md_edits`: asserts hard-block on file outside `allowed_files`, file matching `StructuralRule::ProtectedPath`, and any diff touching `.ultron/vision.md`.
  - `test_gate_normalizes_windows_paths` *(Review Focus #1)*: unified diff with `--- a/src\service.rs` / `+++ b/src\service.rs` matches `allowed_files = ["src/service.rs"]` and rejects `src\forbidden.rs`.
  - `test_gate_handles_empty_new_deleted_and_binary_diffs` *(Review Focus #2)*: tests empty string, whitespace-only, `--- /dev/null` added file, `+++ /dev/null` deleted file, and `Binary files a/x.png and b/x.png differ`; asserts zero panics and proper boundary enforcement on added/deleted/binary paths.
  - `test_gate_blocks_new_cycle_forbid_import_and_max_complexity`: in-memory patched file introducing import cycle `b -> a` (where `a -> b`), violating `ForbidImport { from: "ui/**", to: "db/**" }`, and exceeding `MaxComplexity(3)` — asserts `verdict.passed == false` with all 3 specific blocking reasons.
  - `test_gate_heuristics_warn_by_default_and_block_under_strict`: diff removing a public function referenced by an out-of-scope caller + adding `except: pass`; asserts `passed == true` with non-empty `warnings` when `strict_heuristics = false`, and `passed == false` when `strict_heuristics = true`.
  - `test_gate_fails_when_vision_unlocked_or_dirty`: asserts `evaluate_diff_gate` hard-blocks when `!vision.locked || vision.dirty`.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p ultron-harness --test context_and_gate_tests`
  Expected: FAIL.

- [ ] **Step 3: Implement `context.rs`, `renderers.rs`, `gate.rs`, and harden `diff.rs`**
  - In `diff.rs`: normalize all parsed paths via `PosixPath::new(&p.replace('\\', "/"))`; parse `Binary files a/<p> and b/<p> differ` and `/dev/null` add/delete headers cleanly.
  - In `context.rs`: priority-pack sections strictly within `step.token_budget`, injecting `step.last_gate` remediation advice when `!passed`; compute `neighborhood_baseline_tokens` strictly over `target_files ∪ immediate_callers ∪ immediate_dependencies` read from `repo_root`.
  - In `gate.rs`: evaluate deterministic hard-blocking checks (vision lock/dirty, `globset` boundary rules with `.ultron/vision.md` + `ProtectedPath` always forbidden, in-memory patched AST re-parse for `would_create_cycle`, `ForbidImport`, `MaxComplexity`, and `verify_cmd` subprocess execution when `run_verify_cmd = true`) and heuristic checks (breaking signature against direct callers, generic internal phantom imports via `SystemGraph` with zero hardcoded repo names, silent error suppression).

- [ ] **Step 4: Run tests and clippy**
  Run: `cargo test -p ultron-harness; cargo clippy -p ultron-harness --all-targets -- -D warnings`
  Expected: All tests PASS, zero warnings.

- [ ] **Step 5: Commit**
  Run: `git add crates/ultron-harness; git commit -m "feat(harness): implement surgical context compiler, honest baseline, and deterministic guardrail gate"`

---

### Task 5: `ultron-harness` Decoupled Worktrees, Git `pre-commit` Hook & Packet/CLI Runners

**Files:**
- Create: `crates/ultron-harness/src/config.rs`, `crates/ultron-harness/src/hook.rs`, `crates/ultron-harness/src/runner.rs`
- Modify: `crates/ultron-harness/src/worktree.rs`, `crates/ultron-harness/src/lib.rs`
- Test: `crates/ultron-harness/tests/worktree_hook_runner_tests.rs`

**Interfaces:**
- Consumes: `SurgicalPacket`, `GateVerdict`, `evaluate_diff_gate`, `render_packet` (`ultron-harness`), `SqliteStore` (`ultron-store`).
- Produces in `ultron-harness`:
  - `HarnessConfig::load(repo_root: &Path) -> Result<HarnessConfig>` (reads optional `.ultron/config.toml`: `default_runner`, `strict_heuristics`, `timeout_secs`, `runners: HashMap<String, RunnerProfile>` with `allow_auto_edit: bool`).
  - `WorktreeManager` (decoupled from port pool): `new(repo_root)`, `spawn_step_worktree(step_id) -> Result<StepWorktree>`, `capture_worktree_diff(worktree_path) -> Result<String>` (includes tracked `git diff HEAD` + untracked non-ignored files), `atomic_squash_merge(step_id, commit_msg) -> Result<()>`, `remove_worktree(step_id) -> Result<()>`.
  - `hook.rs`: `install_pre_commit_hook(repo_root: &Path, binary_path: &Path) -> Result<PathBuf>`, `uninstall_pre_commit_hook(repo_root: &Path) -> Result<bool>`, `pre_commit_hook_status(repo_root: &Path) -> HookStatus` (uses `# ULTRON-MANAGED-HOOK` sentinel so existing user hooks are preserved cleanly or refused without clobbering).
  - `runner.rs`: `RunnerRequest { runner: String, allow_auto_edit_flag: bool, packet: SurgicalPacket, worktree_path: PathBuf, timeout_secs: u64 }`, `RunnerOutcome { stdout_tail, stderr_tail, exit_code, packet_only_output: Option<String>, pid: Option<u32> }`, `execute_runner(req: &RunnerRequest, cfg: &HarnessConfig) -> Result<RunnerOutcome>` (built-in templates for `packet`, `claude`, `codex`, `aider`, `gemini`, plus custom `[runners.<name>]`).

- [ ] **Step 1: Write failing tests in `crates/ultron-harness/tests/worktree_hook_runner_tests.rs`**
  Include tests:
  - `test_worktree_spawn_diff_merge_and_rollback_in_temp_git_repo`: initializes real temp git repo with 1 commit, spawns `.ultron/worktrees/step-1`, modifies + adds a file inside worktree, verifies `capture_worktree_diff` includes both, verifies dirty-main-tree guard blocks merge, commits clean main, merges atomically, verifies file landed on main and worktree cleaned up; also tests rollback cleans up branch and directory.
  - `test_worktree_and_hook_fail_cleanly_on_non_git_or_unborn_head` *(Review Focus #3)*: runs against plain non-git temp dir and `git init` repo with 0 commits; asserts structured `HarnessError::NotAGitRepository` / `HarnessError::UnbornHead` without creating orphan directories.
  - `test_pre_commit_hook_install_status_and_uninstall_preserves_foreign_hook`: installs hook into temp git repo, checks `HookStatus::Installed` and content invokes `ultron gate --staged`, uninstalls cleanly; verifies installing over an unrelated existing `.git/hooks/pre-commit` returns a clear error instead of clobbering it.
  - `test_cli_runner_blocks_auto_edit_without_opt_in_and_runs_mock_command_with_opt_in`: invokes `claude` runner with `allow_auto_edit_flag = false` and config default -> asserts `HarnessError::AutoEditOptInRequired`; invokes custom mock shell command (`cmd /C` on Windows, `sh -c` on Unix) configured with `allow_auto_edit = true` -> asserts it receives compiled packet, modifies a file inside worktree, and returns exit code `0`; tests `packet` runner returns packet offline without spawning any subprocess.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p ultron-harness --test worktree_hook_runner_tests`
  Expected: FAIL.

- [ ] **Step 3: Refactor `worktree.rs` and implement `config.rs`, `hook.rs`, and `runner.rs`**
  - Strip `PortPool` from `worktree.rs`, add `git rev-parse --verify HEAD` check for unborn HEAD, add untracked file diff capture (`git status --porcelain` + synthetic unified diff for new untracked files inside worktree), preserve dirty-main-tree guard, `git merge --abort`, and Windows NTFS retry cleanup.
  - Implement `hook.rs` with `# ULTRON-MANAGED-HOOK` marker and executable bit (`chmod 0755` on Unix).
  - Implement `runner.rs` enforcing explicit opt-in (`req.allow_auto_edit_flag || profile.allow_auto_edit`) for built-in CLI adapters (`claude`, `codex`, `aider`, `gemini`), writing `.ultron/.active_packet.md` inside the worktree or piping stdin, enforcing timeout, and exposing `pid`.

- [ ] **Step 4: Run tests and clippy**
  Run: `cargo test -p ultron-harness; cargo clippy -p ultron-harness --all-targets -- -D warnings`
  Expected: All tests PASS, zero warnings.

- [ ] **Step 5: Commit**
  Run: `git add crates/ultron-harness; git commit -m "feat(harness): add decoupled worktrees, pre-commit hook, config, and opt-in CLI/packet runners"`

---

### Task 6: `ultron-mcp` Multi-Repo Stdio Server (7 Tools) & Safe `ultron connect`

**Files:**
- Modify: `crates/ultron-mcp/Cargo.toml`, `crates/ultron-mcp/src/lib.rs`, `crates/ultron-mcp/src/tools.rs`, `crates/ultron-mcp/src/installer.rs`, `crates/ultron-mcp/src/protocol.rs`
- Test: `crates/ultron-mcp/tests/mcp_harness_tests.rs`

**Interfaces:**
- Consumes: `SqliteStore` (`ultron-store`), `SystemGraph` (`ultron-core`), `scan_supported_files`, `parse_source`, `refresh_graph_files` (`ultron-parser`), `compile_surgical_context`, `evaluate_diff_gate`, `HarnessConfig` (`ultron-harness`).
- Produces in `ultron-mcp`:
  - `McpServerState::new(default_repo: PathBuf)` with thread-safe multi-repo cache (`HashMap<PathBuf, RepoContext>`) resolving target repo from `args.repo_path` -> MCP `roots` -> `default_repo` and refreshing mtime-changed files incrementally.
  - `handle_json_rpc_request(line: &str, state: &mut McpServerState) -> Option<String>` serving 7 tools: `get_vision`, `list_steps`, `get_active_step`, `propose_plan`, `get_surgical_context`, `validate_diff`, `record_step_result`.
  - `McpInstaller::connect_client(client: &str, repo_root: &Path, global: bool, binary_path: &Path) -> Result<ConnectOutcome>` (repo-local default for `claude-code`, `cursor`, `windsurf`, `vscode`; `--global` opt-in for `codex` TOML, `claude-desktop`, `antigravity`; printable JSON snippet for `grok` / `generic`), plus `sync_harness_instructions(repo_root: &Path) -> Result<PathBuf>` writing `.ultron/HARNESS_INSTRUCTIONS.md`.

- [ ] **Step 1: Write failing tests in `crates/ultron-mcp/tests/mcp_harness_tests.rs`**
  Include tests:
  - `test_mcp_lists_all_seven_harness_tools`: sends `initialize` and `tools/list`; asserts exact 7 tool names present.
  - `test_mcp_multi_repo_routing_and_full_step_lifecycle`: creates two temp git repos (Repo A and Repo B) each with locked vision; calls `propose_plan` on Repo A (asserts created step status is `draft`, never `approved`), approves step via `SqliteStore`, calls `get_active_step` with `claim: true` (asserts transitions to `running` in `direct` mode), calls `get_surgical_context` (asserts bounded packet + telemetry logged), calls `validate_diff` with out-of-scope file (asserts `REJECTED`), makes a valid edit on Repo A and calls `record_step_result` (asserts server independently runs `gate.rs` + `verify_cmd`, transitions to `gated`, NEVER `merged`), and queries Repo B via `repo_path` in the same server instance without cross-repo leakage.
  - `test_mcp_recovers_from_malformed_json_frame` *(Review Focus #5)*: passes invalid JSON string `"not json{"`, asserts JSON-RPC `-32700` error response, then passes valid `ping` on same `McpServerState` and asserts clean success.
  - `test_connect_defaults_to_repo_local_and_supports_global_toml_merge`: verifies `connect_client("codex", &repo, false, ...)` refuses without `--global` (returning clear guidance), verifies `connect_client("cursor", ...)` and `connect_client("claude-code", ...)` write `.cursor/mcp.json` and `.mcp.json` merging with existing entries, verifies `connect_client("codex", ..., true)` merges `[mcp_servers.ultron]` cleanly into a temp TOML config path without clobbering existing keys, and verifies `sync_harness_instructions` creates `.ultron/HARNESS_INSTRUCTIONS.md`.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p ultron-mcp --test mcp_harness_tests`
  Expected: FAIL.

- [ ] **Step 3: Implement multi-repo `McpServerState`, 7 harness tools, and safe `McpInstaller`**
  - Update `crates/ultron-mcp/Cargo.toml` to depend on `ultron-core`, `ultron-parser`, `ultron-store`, `ultron-harness`, `toml`.
  - Ensure `record_step_result` captures real `git diff HEAD` (plus untracked non-ignored files) directly in the target repo, runs `evaluate_diff_gate` with `run_verify_cmd = true`, persists the verdict via `mark_step_gated`, and never transitions to `merged`.

- [ ] **Step 4: Run tests and clippy**
  Run: `cargo test -p ultron-mcp; cargo clippy -p ultron-mcp --all-targets -- -D warnings`
  Expected: All tests PASS, zero warnings.

- [ ] **Step 5: Commit**
  Run: `git add crates/ultron-mcp; git commit -m "feat(mcp): implement multi-repo 7-tool harness MCP server and safe ultron connect installer"`

---

### Task 7: `ultron-cli` Unified Harness Commands, E2E Workflow Tests & Milestone 1 README

**Files:**
- Modify: `crates/ultron-cli/Cargo.toml`, `crates/ultron-cli/src/main.rs`, `README.md`
- Create: `crates/ultron-cli/tests/cli_e2e_tests.rs`

**Interfaces:**
- Consumes: All Milestone 1 crates (`ultron-core`, `ultron-parser`, `ultron-store`, `ultron-harness`, `ultron-mcp`).
- Produces: Binary `ultron` implementing subcommands: `init`, `vision [show|lock|unlock|add-rule]`, `plan [add|list|show|approve]`, `context`, `run`, `gate [--staged|--step|--diff|--strict]`, `approve`, `rollback`, `abort`, `hook [install|uninstall|status]`, `connect`, `mcp`, `status`, `scan`.

- [ ] **Step 1: Write failing E2E CLI integration test in `crates/ultron-cli/tests/cli_e2e_tests.rs`**
  Using `std::process::Command::new(env!("CARGO_BIN_EXE_ultron"))` on a fresh temp git repository:
  - `test_full_harness_cli_lifecycle_e2e`:
    1. `ultron init` -> creates `.ultron/harness.db` and `.ultron/vision.md`, detects verify command.
    2. `ultron plan add --title "Add helper" --intent "add add() fn" --allow src/lib.rs` -> creates draft step `step-1`; `ultron run step-1 --runner packet` fails because vision is unlocked and step is draft.
    3. `ultron vision lock` + `ultron plan approve step-1`.
    4. `ultron context step-1 --format markdown --budget 1200` -> outputs surgical packet containing vision + signatures + neighborhood savings stats.
    5. `ultron run step-1 --runner custom_mock --auto-edit` (configured via `.ultron/config.toml` to run a tiny cross-platform script editing `src/lib.rs` inside the worktree) -> transitions to `gated` with `passed = true`.
    6. `ultron status` -> reports locked vision, active gated step, and compression telemetry.
    7. `ultron approve step-1` -> atomically merges to main branch and cleans up worktree.
  - `test_cli_staged_gate_blocks_out_of_scope_commit_and_abort_recovers_stuck_step`:
    1. Stages an edit to a file outside `allowed_files`, runs `ultron gate --staged`, asserts exit code `1` with actionable blocking message.
    2. Leaves a step in `running`, runs `ultron abort`, asserts exit code `0` and step returns to `approved`.

- [ ] **Step 2: Run E2E test to verify failure**
  Run: `cargo test -p ultron-cli --test cli_e2e_tests`
  Expected: FAIL.

- [ ] **Step 3: Implement clean `crates/ultron-cli/src/main.rs` and rewrite `README.md` for Ultron v2**
  - Wire every Milestone 1 subcommand cleanly with clear non-zero exit codes, `--json` where useful (`status`, `scan`, `gate`, `context`), dead-PID detection in `ultron status`, and zero references to `demo`/`playtest`/`stark`.
  - Rewrite `README.md` with honest 60-second Quick Start, Vision -> Plan -> Run -> Gate -> Approve flow, MCP setup snippets for Claude Code, Codex, Antigravity, Cursor, Windsurf, and Grok Builder, and accurate architecture overview.

- [ ] **Step 4: Run full Milestone 1 verification gate**
  Run: `cargo fmt --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace`
  Expected: 100% PASS, zero warnings, zero skips.

- [ ] **Step 5: Commit Milestone 1 completion**
  Run: `git add crates/ultron-cli README.md; git commit -m "feat(cli): wire full Ultron v2 harness CLI, E2E workflow tests, and updated README (Milestone 1 complete)"`

---

## Milestone 2 — Expansion (v2.0 Full: API Runner, Lean UI, Benchmark & Releases)

### Task 8: `ultron-harness` OpenAI-Compatible HTTP API Runner (`--runner api`)

**Files:**
- Create: `crates/ultron-harness/src/api_runner.rs`
- Modify: `Cargo.toml`, `crates/ultron-harness/Cargo.toml`, `crates/ultron-harness/src/runner.rs`, `crates/ultron-harness/src/diff.rs`, `crates/ultron-harness/src/lib.rs`
- Test: `crates/ultron-harness/tests/api_runner_tests.rs`

**Interfaces:**
- Consumes: `SurgicalPacket`, `evaluate_diff_gate`, `apply_patch_in_memory`, `HarnessConfig` (`ultron-harness`).
- Produces:
  - `ApiRunnerConfig { api_base: String, api_key: String, model: String, max_retries: usize }` (loaded from `ULTRON_API_BASE` / `ULTRON_API_KEY` / `ULTRON_MODEL` or `[api]` in `.ultron/config.toml`).
  - `execute_api_runner(req: &RunnerRequest, cfg: &HarnessConfig, graph: &SystemGraph, vision: &VisionDoc, step: &PlanStep) -> Result<ApiRunResult>`: sends chat completion request asking for unified diff only, extracts unified diff block, validates **in-memory via `evaluate_diff_gate` BEFORE writing any file to disk**, retries once with remediation feedback if rejected, and writes patched files inside `req.worktree_path` only when the pre-write gate approves.

- [ ] **Step 1: Write failing offline mock-HTTP tests in `crates/ultron-harness/tests/api_runner_tests.rs`**
  Spin up a local `tokio::net::TcpListener` OpenAI-compatible `/v1/chat/completions` mock server:
  - `test_api_runner_rejects_bad_diff_before_disk_write_and_retries_cleanly`: mock server returns an out-of-scope diff on attempt 1 (asserts worktree file NOT written!) and a valid in-scope diff on attempt 2 (asserts attempt 2 prompt contained remediation feedback and valid patch is applied to worktree cleanly).
  - `test_api_runner_fails_cleanly_without_api_key`: asserts clear error naming `ULTRON_API_KEY`.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p ultron-harness --test api_runner_tests`
  Expected: FAIL.

- [ ] **Step 3: Add `reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls"] }` to workspace and implement `api_runner.rs` + wire `--runner api` in `runner.rs` and `ultron-cli`**

- [ ] **Step 4: Run tests and clippy**
  Run: `cargo test -p ultron-harness; cargo clippy --workspace --all-targets -- -D warnings`
  Expected: PASS, zero warnings.

- [ ] **Step 5: Commit**
  Run: `git add Cargo.toml Cargo.lock crates/ultron-harness crates/ultron-cli; git commit -m "feat(harness): add pre-write diff-gated OpenAI-compatible API runner with remediation retry"`

---

### Task 9: `ultron-web` Thin Axum Control Room (`ultron ui`, < 800 LOC SPA, Zero Fake State)

**Files:**
- Create: `crates/ultron-web/Cargo.toml`, `crates/ultron-web/src/lib.rs`, `crates/ultron-web/src/routes.rs`, `crates/ultron-web/src/assets.rs`, `crates/ultron-web/frontend/index.html`, `crates/ultron-web/frontend/style.css`, `crates/ultron-web/frontend/app.js`
- Modify: `Cargo.toml`, `crates/ultron-cli/Cargo.toml`, `crates/ultron-cli/src/main.rs`
- Test: `crates/ultron-web/tests/web_api_tests.rs`

**Interfaces:**
- Consumes: `SqliteStore`, `SystemGraph`, `ultron-harness` (`compile_surgical_context`, `evaluate_diff_gate`, `WorktreeManager`, `execute_runner`, `execute_api_runner`, `HarnessConfig`).
- Produces:
  - `ultron_web::create_router(state: Arc<WebAppState>) -> axum::Router` serving:
    - `GET /api/v1/status`, `GET /api/v1/telemetry`
    - `GET /api/v1/vision`, `PUT /api/v1/vision` (enforcing `409 Conflict` on stale `expected_hash`), `POST /api/v1/vision/lock`
    - `GET /api/v1/steps`, `POST /api/v1/steps`, `POST /api/v1/steps/:id/approve-plan`, `POST /api/v1/steps/:id/run` (rejects CLI runners lacking `allow_auto_edit = true` with `400`), `GET /api/v1/steps/:id/diff`, `POST /api/v1/steps/:id/gate`, `POST /api/v1/steps/:id/merge`, `POST /api/v1/steps/:id/rollback`, `POST /api/v1/steps/:id/abort`
  - Embedded static SPA strictly `< 800` total lines across `index.html`, `style.css`, `app.js`, wired to `ultron ui [--port 8000] [--no-open]`.

- [ ] **Step 1: Write failing API and asset-budget tests in `crates/ultron-web/tests/web_api_tests.rs`**
  - `test_web_vision_lock_and_stale_409_conflict`: calls `GET /api/v1/vision`, `PUT /api/v1/vision` with stale hash -> asserts `409 Conflict`; updates with current hash and locks -> asserts `200 OK` and `.ultron/vision.md` updated on disk.
  - `test_web_steps_real_diff_gate_merge_and_zero_fake_state`: fresh repo -> asserts `GET /api/v1/steps` returns `[]` (zero fake missions!); creates step, approves, runs `packet` mode, verifies `GET /api/v1/telemetry` returns real numbers, verifies `POST /api/v1/steps/:id/run` rejects non-opted-in CLI runner with `400`.
  - `test_embedded_spa_under_800_lines_and_zero_game_assets`: counts total lines across embedded `index.html`, `style.css`, `app.js` and asserts `< 800` lines and zero references to `simulator`, `audio.js`, `questline`, or `playtest`.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p ultron-web --test web_api_tests`
  Expected: FAIL.

- [ ] **Step 3: Implement `crates/ultron-web` and wire `ultron ui` into `crates/ultron-cli`**

- [ ] **Step 4: Run tests and clippy**
  Run: `cargo test -p ultron-web -p ultron-cli; cargo clippy --workspace --all-targets -- -D warnings`
  Expected: PASS, zero warnings.

- [ ] **Step 5: Commit**
  Run: `git add Cargo.toml Cargo.lock crates/ultron-web crates/ultron-cli; git commit -m "feat(web,cli): add lean <800 LOC Control Room UI backed by real harness state"`

---

### Task 10: Deterministic Drift & Compression Benchmark (`harness_eval`) & Cross-Platform GitHub Releases

**Files:**
- Create: `crates/ultron-harness/tests/harness_eval.rs`, `.github/workflows/release.yml`
- Modify: `README.md` (document benchmark command and release binary installation)

**Interfaces:**
- Consumes: Full workspace (`ultron-core`, `ultron-parser`, `ultron-store`, `ultron-harness`, `ultron-cli`).
- Produces:
  - Deterministic offline 10-scenario evaluation suite (`cargo test -p ultron-harness --test harness_eval -- --nocapture`) asserting:
    - 8/8 drift scenarios caught (`out-of-scope file`, `protected path`, `.ultron/vision.md tamper`, `cycle introduction`, `forbid_import violation`, `max_complexity breach`, `strict breaking caller signature`, `strict silent error suppression`).
    - 2/2 clean valid edits approved (0% false positives).
    - Context packet compression ratio >= 40% reduction vs `neighborhood_baseline_tokens` on realistic multi-file fixture.
    - Full scan + context compile + gate latency < 500ms.
  - `.github/workflows/release.yml`: triggered on `v*` tags; runs `cargo test --workspace`, builds stripped release binaries for `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, generates `SHA256SUMS.txt`, and publishes a GitHub Release via `softprops/action-gh-release` or `gh release create`.

- [ ] **Step 1: Write `crates/ultron-harness/tests/harness_eval.rs` covering all 10 scenarios and metric assertions**

- [ ] **Step 2: Run benchmark test to verify metrics and assertions**
  Run: `cargo test -p ultron-harness --test harness_eval -- --nocapture`
  Expected: 10/10 scenarios pass, prints structured summary (`Drift caught: 8/8, False positives: 0/2, Context compression: ...%, Latency: ...ms`).

- [ ] **Step 3: Write `.github/workflows/release.yml` and update `README.md` with release install & benchmark section**

- [ ] **Step 4: Run full workspace verification (`fmt`, `clippy`, `test`, release build check)**
  Run: `cargo fmt --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace; cargo build --release --bin ultron`
  Expected: All checks PASS cleanly and `target/release/ultron.exe` builds cleanly.

- [ ] **Step 5: Commit Milestone 2 completion**
  Run: `git add crates/ultron-harness/tests/harness_eval.rs .github/workflows/release.yml README.md; git commit -m "feat(eval,release): add deterministic drift/compression benchmark and cross-platform GitHub Releases"`
