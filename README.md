# Ultron — Understand Your Code & Keep AI Changes Safe

> **One command to see what your codebase does, propose scoped AI steps automatically, and review what changed in plain English before accepting it.**

---

## Launch in One Command

Run `ultron` inside any repository (even an uninitialized folder):

```bash
cd your-project
ultron
```

That's it. Bare `ultron` automatically initializes `.ultron/`, scans your code graph, picks an available loopback port (`8000`–`8020`), and opens your browser to the 4-tab workspace:

1. **Understand** — Explore repository areas, see which files depend on each other (*"Used by"* / *"Depends on"*), read plain-English warnings (like circular dependency loops), and click **Protect file** on code AI must not touch.
2. **Plan** — Describe what you want to build or fix in plain English. Ultron proposes focused sequential steps automatically (skipping protected files) and **scopes AI context automatically**—no manual token budget guessing and no mid-task truncation. Review, edit, or approve steps.
3. **Review** — Copy a scoped AI prompt in 1 click or run an isolated step, then inspect 4 plain safety checks (*Stayed inside approved files*, *Respected project rules*, *No circular dependency loops*, *Tests and checks passed*) plus a **plain-English AST Change Summary** (*added / updated / removed* functions) before clicking **Accept changes** or **Discard changes**.
4. **Rules & AI Tools** — Manage your project goal, visual Protected Files and Forbidden Connections chips, 1-click **Connect** buttons for Claude Code, Cursor, Windsurf, and VS Code (plus ready-to-copy config for Antigravity, Codex, Grok), and the Git commit safety check toggle.

---

### Installation

Download a prebuilt single binary from [GitHub Releases](https://github.com/DMzinev/ultron/releases):

- **Linux (`x86_64`)**: `ultron-x86_64-unknown-linux-gnu.tar.gz`
- **macOS Apple Silicon (`arm64`)**: `ultron-aarch64-apple-darwin.tar.gz`
- **macOS Intel (`x86_64`)**: `ultron-x86_64-apple-darwin.tar.gz`
- **Windows (`x86_64`)**: `ultron-x86_64-pc-windows-msvc.zip`

Verify checksums against `SHA256SUMS.txt`, extract `ultron` (or `ultron.exe`) onto your `PATH`, or install from source:

```bash
# Linux / macOS tarball
tar -xzf ultron-x86_64-unknown-linux-gnu.tar.gz
sha256sum -c SHA256SUMS.txt --ignore-missing

# Or build from source (Rust toolchain required)
cargo install --path crates/ultron-cli
```

---

## CLI Power Workflow (Backward Compatible)

Prefer the terminal or CI scripts? Every CLI subcommand remains available:

```bash
# 1. Initialize .ultron/harness.db, .ultron/vision.md, and initial AST graph
ultron init

# 2. Add structural rules and lock your contract
ultron vision add-rule protected "src/auth/**"
ultron vision add-rule forbid-import "ui/**" "db/**"
ultron vision add-rule max-complexity 12
ultron vision lock

# 3. Create and approve a scoped plan step (token_budget = 0 auto-scopes full neighborhood signatures)
ultron plan add \
  --title "Add token helper" \
  --intent "Add pure helper function in src/lib.rs" \
  --allow src/lib.rs
ultron plan approve step-1

# 4. Compile context (auto-scoped by default, or pass --budget N), run API/CLI runner, or inspect status
ultron context step-1 --format markdown
ultron run step-1 --runner api
ultron run step-1 --runner claude --auto-edit
ultron status

# 5. Launch the local workspace UI explicitly on a chosen port, or squash-merge an approved step
ultron ui --port 8080 --no-open
ultron approve step-1
```

If a runner crashes or stalls mid-step, recover cleanly with:

```bash
ultron abort        # Resets a stuck 'running' step back to 'approved' and cleans partial worktrees
ultron rollback     # Discards a 'running' or 'gated' step and removes its worktree
```

---

## Pre-Write Gated API Runner (`--runner api`)

Run any OpenAI-compatible chat completions endpoint (OpenAI, Grok/xAI, OpenRouter, or local Ollama/vLLM/LM Studio) with **pre-write diff validation**: Ultron compiles minimal neighborhood signatures, parses the returned unified diff in-memory, and runs `evaluate_diff_gate` *before* writing a single byte to the step worktree—retrying with remediation feedback if a check blocks:

```bash
export ULTRON_API_KEY="sk-..."
export ULTRON_API_BASE="https://api.openai.com/v1" # or https://api.x.ai/v1, https://openrouter.ai/api/v1, http://localhost:11434/v1
export ULTRON_MODEL="gpt-4o-mini"
ultron run step-1 --runner api
```

Or configure defaults in `.ultron/config.toml`:

```toml
[api]
api_base = "https://openrouter.ai/api/v1"
model = "anthropic/claude-3.7-sonnet"
max_retries = 1
```

---

## Pre-Commit Safety Hook

Block out-of-scope edits, `.ultron/vision.md` tampering, import cycles, forbidden imports, and complexity ceiling breaches on every `git commit`:

```bash
ultron hook install   # Writes .git/hooks/pre-commit -> `ultron gate --staged`
ultron hook status    # Checks installed / not_installed / foreign_hook
ultron hook uninstall # Removes only Ultron-managed hooks
```

Evaluate any candidate unified diff or staged change manually:

```bash
ultron gate --staged           # Check staged git diff against vision lock + active/approved step
ultron gate --step step-1      # Re-evaluate step worktree diff + verify_cmd
ultron gate --diff patch.diff  # Pre-flight validate an unapplied patch in-memory
ultron gate --staged --strict  # Promote heuristic warnings (breaking signatures, empty catch/except) to blocking
```

---

## Universal MCP Connectivity

Ultron exposes 7 harness tools over stdio JSON-RPC 2.0 (`ultron mcp`):
`get_vision`, `list_steps`, `get_active_step`, `propose_plan`, `get_surgical_context`, `validate_diff`, and `record_step_result`.

Connect directly from the **Rules & AI Tools** tab in the UI, or via `ultron connect`:

| Client | Scope | Command | Config Target |
| :--- | :--- | :--- | :--- |
| **Claude Code** | Repo-local | `ultron connect claude-code` | `.mcp.json` |
| **Cursor** | Repo-local | `ultron connect cursor` | `.cursor/mcp.json` |
| **Windsurf** | Repo-local | `ultron connect windsurf` | `.windsurf/mcp.json` |
| **VS Code** | Repo-local | `ultron connect vscode` | `.vscode/mcp.json` |
| **Codex CLI** | User-global (opt-in) | `ultron connect codex --global` | `~/.codex/config.toml` |
| **Claude Desktop** | User-global (opt-in) | `ultron connect claude-desktop --global` | OS `claude_desktop_config.json` |
| **Antigravity** | User-global (opt-in) | `ultron connect antigravity --global` | `~/.gemini/antigravity/mcp_config.json` |
| **Grok Builder / Generic** | Printable snippet | `ultron connect grok` | Prints JSON snippet to stdout |

Add `--sync-instructions` to generate `.ultron/HARNESS_INSTRUCTIONS.md` for agent onboarding:

```bash
ultron connect all --sync-instructions
```

---

## Architecture Overview

Ultron is a pure-Rust Cargo workspace organized into seven focused crates:

- **`ultron-core`**: Pure domain models (`SystemGraph`, `PosixPath`, `VisionDoc`, `PlanStep`, `GateVerdict`, `TelemetryEvent`), Tarjan SCC cycle detection (`detect_cycles`, `would_create_cycle`), blast-radius traversal, and architectural health scoring.
- **`ultron-parser`**: Multi-language Tree-sitter AST extractor (Rust, Python, TypeScript/JavaScript, Go, Java, C, C++, SQL) with structured parameter/return signatures, cyclomatic complexity, and cross-file import resolution.
- **`ultron-store`**: SQLite WAL persistence (`.ultron/harness.db`) for graph snapshots, fail-closed SHA-256 vision locking, single-active-step enforcement, crash recovery (`abort_active_step`), and token-compression telemetry.
- **`ultron-harness`**: Unified diff parser and in-memory patch applier, Auto Smart Scoping context compiler, plain-English codebase overview / AST change summary / offline plan proposer (`human`), deterministic diff/rule evaluation (`evaluate_diff_gate`), Git worktree lifecycle (`WorktreeManager`), pre-commit hook management, and gated API/CLI runners.
- **`ultron-mcp`**: Multi-repo stdio JSON-RPC 2.0 MCP server (`McpServerState`) with incremental mtime/SHA-256 graph refresh and safe client config merging (`McpInstaller`).
- **`ultron-web`**: Thin Axum server (`ultron` / `ultron ui`) serving an embedded `< 1,200` LOC zero-jargon 4-tab SPA (`Understand`, `Plan`, `Review`, `Rules & AI Tools`) over real SQLite and Git state.
- **`ultron-cli`**: Single `ultron` binary launching the human workspace by default and exposing every CLI subcommand (`init`, `vision`, `plan`, `context`, `run`, `gate`, `approve`, `rollback`, `abort`, `hook`, `connect`, `mcp`, `ui`, `status`, `scan`, `blast-radius`).

---

## Offline Drift & Compression Benchmark

Verify all 8 drift-blocking checks, 0 false positives across valid edits, >= 40% context compression against the neighborhood baseline, and sub-500ms scan + context + gate latency completely offline:

```bash
cargo test -p ultron-harness --test harness_eval -- --nocapture
```

---

## Honest Scope & Limitations

1. **Static & Syntactic Analysis**: Ultron builds its dependency graph and complexity metrics from Tree-sitter ASTs and static import resolution. It does not perform dynamic type inference, runtime call-graph tracing, or formal verification.
2. **Deterministic Rules vs. Heuristic Warnings**: Vision lock, file allow/forbid globs, `protected` paths, `.ultron/vision.md` immutability, `forbid_import`, `max_complexity`, import cycles, and `verify_cmd` exit codes are deterministic blockers. Breaking public signature checks, phantom internal imports, and silent `except`/`catch` detection are heuristic warnings unless `--strict` / `strict_heuristics = true` is enabled.
3. **Git Requirement**: Isolated step worktrees, `git diff --cached` pre-commit gating, and atomic squash merges require an initialized Git repository with at least one commit (`HEAD`). Codebase exploration (`Understand`, `Plan`, `Rules & AI Tools`) works on non-Git folders too.
4. **Honest Compression Baseline**: Context compression percentages compare rendered packet tokens (`ceil(chars / 4)`) against the actual character count of `target_files ∪ immediate_callers ∪ immediate_dependencies`, never an artificial whole-repo dump.
5. **Explicit Opt-In for File-Editing Runners**: External CLI runners (`claude`, `codex`, `aider`, `gemini`, or custom `[runners.<name>]` profiles) refuse to execute unless `--auto-edit` or `allow_auto_edit = true` is explicitly configured.

---

## License

Licensed under the [MIT License](LICENSE).
