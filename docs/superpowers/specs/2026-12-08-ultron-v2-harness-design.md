# Ultron v2 — Anti-Drift AI Coding Harness Design Specification

- **Date:** 2026-12-08
- **Repository:** `DMzinev/ultron`
- **Status:** Approved — Revised with External Review Refinements
- **Scope Size:** Project (clean v2 architecture reset on branch `v2/harness`)

---

## 1. Intent & The Why

Frontier coding models (Claude, Codex, Gemini, Grok) are already capable of writing strong code, yet developers routinely lose time and token budget to **vibe-coding drift**: agents roam dozens of files gathering unfocused context, invent unrequested features, break downstream callers, or drift away from the product the developer pictured — causing expensive multi-turn rollback spirals.

Tools such as AiderDesk improve *post-hoc* isolation and review (Git worktrees, diff viewers, rollbacks), operating on the assumption that generation is cheap and review is the bottleneck. **Ultron v2 moves upstream to amplify token spend:**

1. **Lock the Vision first** — persist a clear, human-approved picture of the product, key architectural decisions, structural rules, and explicit non-goals before coding tokens are spent.
2. **Frame work into tight sequential steps** — break the vision into ordered, approved steps with explicit allowed files, forbidden hubs, acceptance criteria, and a verification command.
3. **Compile surgical context locally for $0** — use a fast Rust `tree-sitter` + `petgraph` engine to hand the model only the locked vision summary, active step contract, target/caller AST signatures, and blast radius within an explicit token budget.
4. **Enforce deterministic pre-commit and pre-merge guardrails** (plus in-memory pre-write validation via `validate_diff` and `--runner api`) — catch out-of-scope edits, circular dependency cycles, broken caller contracts, vision rule breaches, and failing checks *before* changes commit or land on the active branch.
5. **Connect universally across AI coding tools** — operate both as an **active harness** (`ultron run`, dispatching CLI agents or OpenAI-compatible APIs inside isolated Git worktrees) and as a **universal MCP control plane** (`ultron mcp` + `ultron connect`) for Claude Code, Codex, Antigravity, Cursor, Windsurf, Grok Builder, and VS Code.

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- **Single zero-dependency native Rust binary (`ultron`)** with polyglot AST support across 8 languages (Python, TypeScript, JavaScript, Rust, Go, Java, C, C++ via `tree-sitter`).
- **Fail-closed Vision Lock:** Human-readable `.ultron/vision.md` (committable to target repos) synced with `.ultron/harness.db` (SQLite WAL). Steps cannot execute unless the vision is locked and untampered.
- **Strictly Sequential Framed Steps & Crash Recovery:** One active (`running` or `gated`) step at a time per repository, persisted in SQLite with iterative in-place remediation re-runs when a gate fails, `runner_pid` / `started_at` tracking, and `ultron abort` stale-step recovery so crashes never lock the repo.
- **Zero-Cost Surgical Context Compiler (Honest Baseline):** Priority-packs context under a configurable token ceiling (default `1,500` tokens) and measures compression honestly against the **blast-radius neighborhood baseline** (full raw text of `target_files ∪ immediate_callers ∪ immediate_dependencies`) rather than whole-repo size.
- **Real Pre-Commit Hook Enforcement:** `ultron hook install` wires `.git/hooks/pre-commit` to `ultron gate --staged`, closing the enforcement gap when external MCP clients edit the main working tree directly.
- **Two-Milestone Phased Delivery:**
  - **Milestone 1 (Core Vertical Slice — v2.0-alpha):** Clean git cutover, core/parser (deep signature extraction on Rust/Python/TS/JS while preserving all 8 compiled grammars), store (Vision Lock + Steps + `abort` + Telemetry), harness (Surgical Context, Gate, Worktrees, Git pre-commit hook, Packet + opt-in CLI runners), multi-repo MCP + `ultron connect`, unified CLI, and cross-platform CI.
  - **Milestone 2 (Expansion — v2.0 Full):** OpenAI-compatible HTTP API runner (`--runner api`), lean `< 800` LOC `ultron ui`, deterministic offline drift & compression benchmark suite (`harness_eval`), and automated cross-platform GitHub Releases.
- **Isolated Active Execution + Safe Permissions:** `ultron run <step-id>` provisions an isolated Git worktree (`.ultron/worktrees/<step-id>` on branch `ultron/step-<id>`), supports pluggable CLI runners (opt-in `--auto-edit`), a safe diff-gated OpenAI-compatible HTTP API runner (`--runner api`), and offline `--packet-only` output.
- **Universal MCP Server & Auto-Connect:** Multi-repo stdio JSON-RPC 2.0 MCP server (`ultron mcp`) exposing 7 harness tools + repo-local-by-default `ultron connect` (`--global` opt-in for global clients).
- **Lean Local Control Room (`ultron ui`):** Minimal embedded SPA (< 800 lines total across HTML/CSS/JS) exposing real Vision Lock state, Step Queue, live Git diff + Guardrail Gate verdict, spend efficiency strip, and Approve / Rollback controls.
- **Clean GitHub Repository, Tests, and Automated Releases:** Archive legacy Python v1.5 safely under annotated tag `v1.5-python-legacy`, build v2 on clean branch `v2/harness`, enforce `cargo fmt`, `cargo clippy -D warnings`, and `cargo test --workspace` on Linux/macOS/Windows in GitHub Actions, and publish cross-platform binaries + `SHA256SUMS.txt` on `v*` tags.

### Non-Goals (Out of Scope for v2.0)
- Rebuilding an IDE, full code editor, or multi-provider interactive chat GUI (Cursor, Claude Code, AiderDesk already serve that role).
- Running parallel concurrent step worktrees in v2.0 (deferred to keep framing tight and prevent cross-worktree rebase conflicts).
- Embedding local LLM weights, Whisper voice loops, or Web Audio synthesizers.
- Retaining any game/cyberpunk features (`playtest.rs`, `simulator.js`, `audio.js`, `questline.js`, `raycaster.js`, Omniverse lore).
- Maintaining Python v1.5 (`ultron/`), UMAGS (`umags/`), Synapse (`synapse_project/`), `.github/actions/ultron-gate` (Python action), `.agents/` UMAGS rules, or the 617 KB `PROJECT_LOG.md` on `v2/harness` / `master`.

### Anti-Goals (Failure Even If Tests Pass)
- **Zero theatrical or mocked production state:** No hardcoded fake sandboxes/missions (unlike legacy `FleetState::default()`), no fake placeholder diffs (unlike legacy `dispatch_fleet`), and no repo-specific hardcoding (`from ultron.`, `"core/models.py"`, `"cargo test --all"`).
- **No silent drift or unapproved plan execution:** AI-proposed plans over MCP always enter as `draft` and require explicit human approval; modifying `.ultron/vision.md` while locked fails closed.
- **No accidental mutation of user files outside scope:** Never delete or stage unrelated loose personal files in the workspace (`New Text Document (2).txt`, `opps.txt`); never modify user-global IDE dotfiles unless `--global` is explicitly passed.

---

## 3. Approaches Considered

| Approach | Summary | Trade-offs | Decision |
| :--- | :--- | :--- | :--- |
| **1. Hardened Rust Single-Binary Harness (`ultron`)** | Salvage existing Rust crates (`tree-sitter`, `petgraph`, `rusqlite`, diff guardrails, stdio MCP, real Git worktrees), strip all game/bloat, retire Python v1.5 to `v1.5-python-legacy`, and wire real Vision/Step/Runner/MCP/UI orchestration into one native binary. | Millisecond MCP/hook startup, true 8-language polyglot ASTs, zero runtime deps, single binary GitHub Releases. Downside: slower Rust compile times when contributing to Ultron itself. | **Picked (User + Architect)** |
| **2. TypeScript/Node Harness + AiderDesk Extension** | Rebuild orchestration in TS (`npx ultron`) with `web-tree-sitter` and optional AiderDesk SDK plugin. | Fast iteration & native AiderDesk extension support, but discards working Rust AST/worktree/SQLite code, adds Node dependency, and has slower hook/MCP cold starts. | Rejected |
| **3. Stripped-Down Python Harness** | Trim the 53k-LOC Python codebase down to ~3–4k LOC and add worktree/runner dispatch while keeping PyPI workflows. | Keeps existing PyPI pipeline, but stays Python-only for real AST analysis and depends on Python environments on developer machines. | Rejected |

---

## 4. Decisions Recorded

### User Decisions
1. **Architecture & Salvage:** Proceed with Approach 1 (Rust single-binary harness), salvaging proven Rust primitives with clean commits, clean tests, and clean GitHub deploys.
2. **Git Migration & Legacy Cleanup:** Tag `release/1.5.0rc1-stabilization` (`0516354`) as `v1.5-python-legacy`, build v2 cleanly on branch `v2/harness` (for clean PR/merge into `master`), retire the legacy Python composite Action (`.github/actions/ultron-gate`) and `.agents/` UMAGS rules, and leave loose personal `.txt` files untouched/untracked.
3. **Sequential Step Discipline:** Enforce **strictly one active step at a time** (`running` or `gated`) per repository in v2.0.
4. **External CLI Runner Permissions:** Require explicit user opt-in (`--auto-edit` CLI flag or `allow_auto_edit = true` in `.ultron/config.toml`) before passing non-interactive write flags to external CLIs (`claude`, `codex`, `aider`, `gemini`), while keeping `--runner api` (in-memory diff-gated) and `--packet-only` working safely out of the box.

### Architect Calls (Flagged for User Verification)
1. **MCP Workspace Model (`direct`) vs. Active Runner (`worktree`):** `ultron run <step-id>` isolates edits in `.ultron/worktrees/<step-id>`. External MCP clients (Cursor, Claude Code, Codex, Windsurf, Antigravity) edit their native working tree directly; `record_step_result` independently executes `gate.rs` + `verify_cmd` server-side before marking the step `gated`, and MCP can never auto-approve plans or merge/complete steps without human sign-off.
2. **Vision Invariants (Hybrid Markdown + 3 Deterministic Rules):** `.ultron/vision.md` carries free-text Vision, Goals, Non-Goals, and Key Decisions (injected into every surgical context packet) plus an optional compact `## Structural Rules` block supporting three deterministic rules enforced by `gate.rs`: `protected: <glob>`, `forbid_import: <from_glob> -> <to_glob>`, and `max_complexity: <u32>`.
3. **Fail-Closed Vision Lock:** `.ultron/vision.md` is the canonical human-editable source and is unconditionally added to `forbidden_files` for every step. `.ultron/harness.db` stores `locked` + SHA-256 `content_hash`. If `.ultron/vision.md` changes on disk while locked, Ultron detects the mismatch, marks the vision `dirty`/`unlocked`, and blocks step execution until a human re-locks via `ultron vision lock` or `ultron ui` (`PUT /api/v1/vision` writes `.ultron/vision.md` + DB hash atomically, returning `409 Conflict` on stale writes).
4. **Parser Depth & Guardrail Strictness Policy:** Upgrade `ultron-parser` beyond root-only AST nodes to extract real public signatures including Python class methods, Rust `impl`/`pub` items, and JS/TS `export` and class declarations, using file-level dependency edges + name-matched caller checks (avoiding 8 language-specific type checkers). Deterministic checks are **hard-blocking** (vision lock/tamper, file boundaries, circular dependency introduction, structural vision rules, failing `verify_cmd`); heuristic checks are **warning-by-default** and promoted to hard-blocking via `--strict` or `strict_heuristics = true` (file-level breaking-signature alerts, language-generic phantom imports, silent error suppression).
5. **Multi-Repo MCP Routing & Safe `ultron connect`:** `ultron connect` writes repo-local configs only by default (`.mcp.json`, `.cursor/mcp.json`, `.windsurf/mcp.json`, `.vscode/mcp.json`) and requires `--global` to touch user-global configs (`codex` `~/.codex/config.toml`, Claude Desktop, Antigravity). `ultron mcp` resolves target repositories dynamically via optional `repo_path` tool argument or MCP `roots` (fallback to `--path` / `cwd`) using a per-repo cache with incremental mtime refresh.
6. **Iterative In-Place Gate Remediation:** When a step transitions to `gated` with `passed = false` (or the developer wants another iteration), re-running `ultron run <step-id>` continues in the same worktree/workspace and automatically injects the prior `GateVerdict` blocking reasons and remediation advice into the next surgical context packet.

---

## 5. System Architecture (7 Lean Workspace Crates)

Consolidate the existing 8 crates (removing `ultron-guardrail` / `ultron-synthesizer` fragmentation and all game/cockpit code) into 7 focused crates:

```
crates/
├── ultron-core/       # Domain models, SystemGraph (petgraph), Tarjan SCC, blast radius, scoring
├── ultron-parser/     # 8-language tree-sitter parser, signature extractor, .gitignore-aware scanner
├── ultron-store/      # Bundled SQLite WAL (.ultron/harness.db), migrations v1-v4, vision.md sync
├── ultron-harness/    # Deep orchestration crate: surgical context, guardrail gate, worktrees, runners, renderers
├── ultron-mcp/        # Multi-repo stdio JSON-RPC 2.0 MCP server (7 tools) + ultron connect installer
├── ultron-web/        # Thin Axum API + <800 LOC embedded Control Room SPA (zero fake state)
└── ultron-cli/        # Unified single-binary CLI (`ultron`) wiring all crates
```

### 5.1 `ultron-core`
- **Salvage:** `SystemGraph`, `PosixPath`, `FileRecord`, `SymbolRecord`, `DependencyEdge`, `detect_cycles`, `would_create_cycle`, `calculate_blast_radius`, `scan_anti_patterns`, `evaluate_file_risk`, `calculate_health_score`.
- **Delete:** `playtest.rs` and all cyberpunk simulation types.
- **Add Harness Domain Types:**
  - `VisionDoc` (`summary`, `goals`, `non_goals`, `decisions`, `rules: Vec<StructuralRule>`, `locked: bool`, `dirty: bool`, `content_hash: String`)
  - `StructuralRule` enum: `ProtectedPath(String)`, `ForbidImport { from: String, to: String }`, `MaxComplexity(u32)`
  - `PlanStep` (`id`, `seq`, `title`, `intent`, `allowed_files`, `forbidden_files`, `acceptance_criteria`, `verify_cmd`, `token_budget`, `status: StepStatus`, `execution_mode: ExecutionMode`, `worktree_branch`, `worktree_path`, `last_gate: Option<GateVerdict>`)
  - `StepStatus` enum: `Draft`, `Approved`, `Running`, `Gated`, `Merged`, `RolledBack`
  - `ExecutionMode` enum: `Worktree`, `Direct`
  - `GateVerdict` (`passed`, `blocking_reasons`, `warnings`, `touched_files`, `verify_exit_code`, `verify_output_tail`, `remediation_advice`)
  - `TelemetryEvent` (`step_id`, `actor`, `packet_tokens`, `baseline_tokens`, `gate_passed`, `blocked_count`, `created_at`)

### 5.2 `ultron-parser`
- **Salvage:** Existing 8-language `tree-sitter` grammars (Python, TS, JS, Rust, Go, Java, C, C++), `mccabe.rs`, `resolver.rs`, `symbol_table.rs`.
- **Harden:**
  - Replace naive walk with `.gitignore`-respecting parallel scanner (`ignore` crate) that unconditionally skips `.git/`, `.ultron/`, `target/`, `node_modules/`, `.venv/`, `dist/`, `build/`.
  - Upgrade AST extraction beyond top-level children: recurse into Python classes, Rust `impl` / `mod` blocks, and JS/TS `export_statement` / class declarations; populate `SymbolRecord.signature` with real stripped declaration headers (name, visibility, parameters, return annotation) and `is_public: bool`.
  - Support incremental re-parsing of individual modified files (by mtime/SHA-256) for fast MCP and gate re-checks.

### 5.3 `ultron-store`
- **Storage:** `.ultron/harness.db` (SQLite WAL mode, bundled `rusqlite`).
- **Migrations:**
  - `v1`: `repositories`, `analysis_runs`, `file_records`, `symbol_records`, `dependency_edges`
  - `v2`: `visions` (`repo_id`, `summary`, `goals_json`, `non_goals_json`, `decisions_json`, `rules_json`, `locked`, `content_hash`, `updated_at`) — replaces legacy `lore_*` tables.
  - `v3`: `steps` (`id`, `repo_id`, `seq`, `title`, `intent`, `allowed_files_json`, `forbidden_files_json`, `acceptance_criteria_json`, `verify_cmd`, `token_budget`, `status`, `execution_mode`, `worktree_branch`, `worktree_path`, `last_gate_json`, `created_at`, `updated_at`) — enforces partial unique index allowing at most one step per `repo_id` in `('running', 'gated')`.
  - `v4`: `telemetry_events` (`id`, `repo_id`, `step_id`, `actor`, `packet_tokens`, `baseline_tokens`, `gate_passed`, `blocked_count`, `created_at`).
- **Vision File Sync (`.ultron/vision.md`):** Deterministic parser/serializer for clean markdown sections (`## Vision`, `## Goals`, `## Non-Goals`, `## Key Decisions`, `## Structural Rules`) with SHA-256 hash verification implementing fail-closed tamper detection.

### 5.4 `ultron-harness`
- **`context.rs` (Surgical Context Compiler):**
  - Priority-packs within `step.token_budget` (default `1,500` tokens):
    1. Locked Vision summary, Non-Goals, and matching Structural Rules
    2. Active Step contract (intent, `allowed_files`, `forbidden_files`, acceptance criteria, `verify_cmd`)
    3. Prior failed `GateVerdict` remediation advice (when iterating on a failed step)
    4. Target file AST signatures, line ranges, and risk/blast-radius summary
    5. Direct caller signatures (prioritized by caller count / blast radius)
    6. Direct dependency signatures (trimmed first if budget is tight)
  - Computes `packet_tokens` (`chars.div_ceil(4)`) and `neighborhood_baseline_tokens` (sum of raw source chars of `target_files ∪ immediate_callers ∪ immediate_dependencies` divided by 4) for realistic, uninflated spend-efficiency reporting.
  - Auto-detects `verify_cmd` per target repository (`Cargo.toml` -> `cargo test`, `pyproject.toml`/`pytest.ini` -> `pytest`, `package.json` -> `npm test`, `go.mod` -> `go test ./...`, fallback empty/user-defined).
- **`gate.rs` (Pre-Write & Pre-Merge Guardrail Engine):**
  - Unified diff parser + glob-capable boundary checker (`globset`); `forbidden_files` (including `.ultron/vision.md` and `StructuralRule::ProtectedPath`) always overrides `allowed_files`.
  - In-memory cycle detection: parses patched file content with `ultron-parser`, resolves imports, checks `would_create_cycle` against `SystemGraph`.
  - Structural Vision Rule checks: evaluates `ForbidImport` edges and `MaxComplexity` on modified/added symbols.
  - Heuristic checks (warning by default; blocking under `--strict` / `strict_heuristics = true`):
    - Breaking public signature check against direct caller files outside `allowed_files`.
    - Language-generic phantom internal import check (uses `SystemGraph` paths/symbols, zero hardcoded repo names).
    - Silent error suppression check (`except: pass`, empty `catch {}`, `let _ = ...` on ignored critical results where applicable).
  - Post-edit `verify_cmd` runner with timeout and truncated tail output capture.
- **`worktree.rs` (Salvaged & Decoupled):**
  - Salvaged from `crates/ultron-web/src/worktree.rs`, decoupled from the 5-port loopback pool (ports are not required for step worktrees).
  - Creates `.ultron/worktrees/<step-id>` on `ultron/step-<step-id>`, reads real `git diff HEAD` + untracked file diffs, enforces dirty-main-tree check before atomic squash merge (with `git merge --abort` on conflict), and cleans up with Windows NTFS retry + `git branch -D` + `git worktree prune`.
- **`runner.rs` (Pluggable Agent Runners):**
  - Optional `.ultron/config.toml` defining default runner, timeouts, `strict_heuristics`, and per-runner `allow_auto_edit` flags.
  - **CLI Adapters:** `claude`, `codex`, `aider`, `gemini`, and custom `[runners.<name>]` command templates. Enforces explicit opt-in (`--auto-edit` or `allow_auto_edit = true`) before passing auto-write flags; runs inside the worktree directory with timeout and captured logs.
  - **OpenAI-Compatible HTTP API Adapter (`--runner api`):** Configured via `ULTRON_API_BASE`, `ULTRON_API_KEY`, `ULTRON_MODEL` (or `.ultron/config.toml`), supporting Grok/xAI, OpenAI, OpenRouter, or local proxies. Requests unified diff output, validates in-memory via `gate.rs` *before writing to disk*, retries once with remediation feedback if rejected, and applies approved patches cleanly inside the worktree.
  - **Packet-Only Mode (`--runner packet` / `--packet-only`):** 100% offline; outputs the compiled surgical packet for manual paste or piping.
- **`renderers.rs`:** Clean Markdown, Claude XML, Cursor/Windsurf rules, and JSON packet renderers.

### 5.5 `ultron-mcp`
- **Multi-Repo Stdio JSON-RPC 2.0 Server (`ultron mcp`):**
  - Maintains a thread-safe cache keyed by canonical repository root; resolves repo per tool call via optional `repo_path` parameter -> MCP `roots` -> CLI `--path` -> `cwd`. Refreshes modified files incrementally before serving queries.
  - **7 Tools:**
    1. `get_vision` — Returns locked vision, goals, non-goals, structural rules, and lock/dirty status.
    2. `list_steps` — Lists ordered plan steps and statuses.
    3. `get_active_step` — Returns the currently active (`running` or `gated`) step, or next `approved` step (with optional `claim: true` to mark it `running` in `direct` mode if no other step is active and vision is locked).
    4. `propose_plan` — Creates one or more `draft` steps aligned to the locked vision (never auto-approved).
    5. `get_surgical_context` — Compiles token-budgeted context packet for a step or file and records telemetry.
    6. `validate_diff` — Runs `gate.rs` in-memory on a proposed unified diff before applying edits.
    7. `record_step_result` — Independently collects real `git diff` + runs `gate.rs` + `verify_cmd` server-side and transitions step `running -> gated` (never `merged`), returning exact verdict and remediation if failed.
- **Universal Connector (`ultron connect`):**
  - Default (repo-local only): `claude-code` (`.mcp.json`), `cursor` (`.cursor/mcp.json`), `windsurf` (`.windsurf/mcp.json`), `vscode` (`.vscode/mcp.json`).
  - Opt-in `--global`: `codex` (`~/.codex/config.toml`), `claude-desktop`, `antigravity` (standard global MCP JSON path).
  - `grok` / `generic`: prints copyable MCP config JSON + usage guide.
  - `--sync-instructions`: writes/updates `.ultron/HARNESS_INSTRUCTIONS.md` explaining the mandatory Vision -> Active Step -> Surgical Context -> Validate Diff -> Record Result workflow.

### 5.6 `ultron-web` (`ultron ui`)
- Thin Axum server backed 100% by `SqliteStore` + `SystemGraph` + `ultron-harness` (zero hardcoded/mocked state).
- REST endpoints:
  - `GET /api/v1/status`, `GET /api/v1/telemetry`
  - `GET /api/v1/vision`, `PUT /api/v1/vision`, `POST /api/v1/vision/lock`
  - `GET /api/v1/steps`, `POST /api/v1/steps`, `POST /api/v1/steps/:id/approve-plan`, `POST /api/v1/steps/:id/run`, `GET /api/v1/steps/:id/diff`, `POST /api/v1/steps/:id/gate`, `POST /api/v1/steps/:id/merge`, `POST /api/v1/steps/:id/rollback`
- Embedded static SPA (`index.html`, `style.css`, `app.js`, strictly < 800 LOC total, zero game/audio/simulator assets): Vision Lock editor, Sequential Step Board, Real Worktree Diff & Gate Verdict panel, Approve/Rollback actions, and Context Token Savings strip.

### 5.7 `ultron-cli` (`ultron` Binary)
Commands:
- `ultron init` — Scan repo, create `.ultron/harness.db`, draft `.ultron/vision.md`, detect `verify_cmd`.
- `ultron vision [show|lock|unlock|add-rule]` — View, lock, or add structural rules to the Vision.
- `ultron plan [add|list|show|approve]` — Manage and approve sequential framed steps.
- `ultron context <step-id|file> [--format markdown|claude|cursor|json] [--budget N]` — Compile surgical context packet.
- `ultron run <step-id> [--runner packet|api|claude|codex|aider|gemini|<custom>] [--auto-edit]` — Execute approved step in isolated worktree and run gate.
- `ultron gate [--step <id>] [--diff <file|->] [--strict]` — Deterministic guardrail verification (exit `0` pass / `1` breach).
- `ultron approve <step-id> [--force]` / `ultron rollback [step-id]` / `ultron abort [step-id]` — Finalize/merge, discard, or recover a crashed/stuck active step back to `approved`.
- `ultron hook [install|uninstall|status]` — Manage `.git/hooks/pre-commit` invoking `ultron gate --staged`.
- `ultron connect <client|all> [--global] [--sync-instructions]` — Configure MCP clients.
- `ultron mcp` — Start stdio JSON-RPC 2.0 MCP server.
- `ultron ui [--port 8000] [--no-open]` — Launch lean local Control Room.
- `ultron status` / `ultron scan [--format table|json]` — Concise harness status and repository topology summary.

---

## 6. Step State Machine

```
draft ──(human approve)──> approved ──(ultron run / MCP claim)──> running
                                                                     │
                                            ┌──(re-run w/ feedback)──┤ (gate.rs + verify_cmd)
                                            ▼                        ▼
                                         running <──────────────── gated
                                                                   │   │
                                            (human approve) ───────┘   └─────── (human rollback)
                                                  ▼                                    ▼
                                               merged                             rolled_back
```

(crash/stuck recovery: `running` ──(ultron abort)──> `approved`, discarding any partial worktree)

- **Concurrency invariant:** At most **one** step per repository may be in `running` or `gated` at any time.
- **Vision invariant:** Transitions into `running` or `gated` fail closed if `vision.locked == false` or `.ultron/vision.md` hash mismatches.

---

## 7. Git Hygiene, Verification, and GitHub Deploys

1. **Legacy Archival:** Create annotated tag `v1.5-python-legacy` on clean `release/1.5.0rc1-stabilization` (`0516354`) before clearing legacy Python/UMAGS/Synapse/game assets on fresh branch `v2/harness`. Never delete or stage loose personal files (`New Text Document (2).txt`, `opps.txt`).
2. **Offline Deterministic Test Suite (`cargo test --workspace`):**
   - `ultron-parser`: 8-language signature extraction (including class methods, `impl` blocks, `export`s) and `.gitignore` filtering.
   - `ultron-core`: graph cycles, `would_create_cycle`, blast radius, risk scoring.
   - `ultron-store`: migrations `v1`–`v4`, single-active-step uniqueness enforcement, fail-closed `vision.md` tamper detection.
   - `ultron-harness`: budget-capped context compilation, boundary/cycle/vision-rule/breaking-signature/phantom/silent-error gate positive + negative tests, real temp-repo Git worktree spawn/dirty-guard/merge/rollback tests, mock CLI runner + local HTTP mock server tests for `--runner api` (including opt-in permission enforcement and remediation retry).
   - `ultron-mcp`: multi-repo routing, all 7 MCP tools end-to-end, `ultron connect` local/global config merge tests.
   - `ultron-web` & `ultron-cli`: Axum API tests with real SQLite + git state, CLI E2E workflow test (`init -> vision lock -> plan add/approve -> run -> gate -> approve`).
3. **GitHub Actions CI (`.github/workflows/ci.yml`):** On push/PR to `master`, `main`, `v2/**`: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` across `ubuntu-latest`, `windows-latest`, `macos-latest`.
4. **Deterministic Offline Benchmark (`harness_eval`, Milestone 2):** Fixed 10-scenario multi-file fixture suite asserting drift catch rate (100% on defined violations), false-positive rate (0% on clean edits), real neighborhood-to-packet compression ratio, and scan/gate latency.
5. **GitHub Releases (`.github/workflows/release.yml`, Milestone 2):** On `v*` tags: build stripped release binaries for `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, and `x86_64-apple-darwin`, generate `SHA256SUMS.txt`, and create a GitHub Release automatically.

---

## 8. Left to the Builder
- Exact internal error enum variants, SQL index tweaks, and helper module decomposition inside each crate.
- Visual layout and CSS polish of the `< 800` LOC embedded `ultron ui` SPA (subject to zero fake/mocked data and clean usability).
- Internal unified-diff hunk application mechanics in `ultron-harness`.
- Exact organization of unit and integration test files within each crate.
