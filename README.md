# Ultron v2 — Anti-Drift AI Coding Harness

> **Keep autonomous coding agents inside your architectural boundaries.** Ultron locks your product vision, compiles token-budgeted surgical context from an AST dependency graph, isolates agent edits in Git worktrees, and gates every change before merge.

---

## Core Anti-Drift Workflow

Ultron enforces a strict sequential loop so AI agents cannot silently rewrite protected modules, break downstream callers, or drift outside approved scope:

```text
init -> vision lock -> plan add/approve -> context / run -> gate -> approve (squash merge)
```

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

### 60-Second Quick Start

```bash
# 1. Initialize .ultron/harness.db, .ultron/vision.md, and initial AST graph
ultron init

# 2. Review .ultron/vision.md, optionally add structural rules, and lock it
ultron vision add-rule protected "src/auth/**"
ultron vision add-rule forbid-import "ui/**" "db/**"
ultron vision add-rule max-complexity 12
ultron vision lock

# 3. Create and approve a scoped plan step
ultron plan add \
  --title "Add token helper" \
  --intent "Add pure helper function in src/lib.rs" \
  --allow src/lib.rs
ultron plan approve step-1

# 4. Compile a bounded surgical context packet, run the API runner, or run an opt-in CLI runner
ultron context step-1 --format markdown --budget 1200
ultron run step-1 --runner api
ultron run step-1 --runner claude --auto-edit

# 5. Inspect status & compression telemetry (or launch the local Control Room UI), then squash-merge
ultron status
ultron ui --port 8000
ultron approve step-1
```

---

## Pre-Write Gated API Runner (`--runner api`)

Run any OpenAI-compatible chat completions endpoint (OpenAI, Grok/xAI, OpenRouter, or local Ollama/vLLM/LM Studio) with **pre-write diff validation**: Ultron compiles the surgical context packet, parses the returned unified diff in-memory, and runs `evaluate_diff_gate` *before* writing a single byte to the step worktree—retrying with remediation feedback if a guardrail blocks:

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

## Local Control Room UI (`ultron ui`)

Inspect vision lock status, edit `.ultron/vision.md` with optimistic hash conflict protection (`409 Conflict` on stale edits), review worktree diffs, gate steps, and squash-merge from a zero-dependency local web UI backed by `.ultron/harness.db`:

```bash
ultron ui                # Binds 127.0.0.1:8000 and opens browser
ultron ui --port 8080 --no-open
```

If a runner crashes or stalls mid-step, recover cleanly with:

```bash
ultron abort        # Resets a stuck 'running' step back to 'approved' and cleans partial worktrees
ultron rollback     # Discards a 'running' or 'gated' step and removes its worktree
```

---

## Pre-Commit Guardrail Hook

Block out-of-scope edits, `.ultron/vision.md` tampering, import cycles, forbidden imports, and complexity ceiling breaches on every `git commit`:

```bash
ultron hook install   # Writes .git/hooks/pre-commit -> `ultron gate --staged`
ultron hook status    # Checks installed / not_installed / foreign_hook
ultron hook uninstall # Removes only Ultron-managed hooks
```

You can also evaluate any candidate unified diff or staged change manually:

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

Configure your AI coding client safely with `ultron connect`:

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

Manual JSON snippet for any MCP-compatible client:

```json
{
  "mcpServers": {
    "ultron": {
      "command": "ultron",
      "args": ["mcp"]
    }
  }
}
```

Manual TOML snippet for Codex (`~/.codex/config.toml`):

```toml
[mcp_servers.ultron]
command = "ultron"
args = ["mcp"]
```

---

## Architecture Overview

Ultron v2 is a pure-Rust Cargo workspace organized into seven focused crates:

- **`ultron-core`**: Pure domain models (`SystemGraph`, `PosixPath`, `VisionDoc`, `PlanStep`, `GateVerdict`, `TelemetryEvent`), Tarjan SCC cycle detection (`detect_cycles`, `would_create_cycle`), blast-radius traversal, and architectural health scoring.
- **`ultron-parser`**: Multi-language Tree-sitter AST extractor (Rust, Python, TypeScript/JavaScript, Go, Java, C, C++, SQL) with structured parameter/return signatures, cyclomatic complexity, and cross-file import resolution.
- **`ultron-store`**: SQLite WAL persistence (`.ultron/harness.db`) for graph snapshots, fail-closed SHA-256 vision locking, single-active-step enforcement, crash recovery (`abort_active_step`), and token-compression telemetry.
- **`ultron-harness`**: Unified diff parser and in-memory patch applier, token-budgeted surgical context compiler with honest neighborhood baseline measurement, deterministic guardrail gate (`evaluate_diff_gate`), Git worktree lifecycle (`WorktreeManager`), pre-commit hook management, pre-write gated OpenAI-compatible API runner (`--runner api`), and opt-in external CLI runners.
- **`ultron-mcp`**: Multi-repo stdio JSON-RPC 2.0 MCP server (`McpServerState`) with incremental mtime/SHA-256 graph refresh and safe client config merging (`McpInstaller`).
- **`ultron-web`**: Thin Axum Control Room (`ultron ui`) serving an embedded `< 800` LOC SPA over real SQLite and Git worktree state.
- **`ultron-cli`**: Single `ultron` binary exposing the full harness workflow (`init`, `vision`, `plan`, `context`, `run`, `gate`, `approve`, `rollback`, `abort`, `hook`, `connect`, `mcp`, `ui`, `status`, `scan`, `blast-radius`).

---

## Offline Drift & Compression Benchmark

Verify all 8 drift-blocking guardrails, 0 false positives across valid edits, >= 40% surgical context compression against the neighborhood baseline, and sub-500ms scan + context + gate latency completely offline:

```bash
cargo test -p ultron-harness --test harness_eval -- --nocapture
```

---

## Honest Scope & Limitations

1. **Static & Syntactic Analysis**: Ultron builds its dependency graph and complexity metrics from Tree-sitter ASTs and static import resolution. It does not perform dynamic type inference, runtime call-graph tracing, or formal verification.
2. **Deterministic Rules vs. Heuristic Warnings**: Vision lock, file allow/forbid globs, `protected` paths, `.ultron/vision.md` immutability, `forbid_import`, `max_complexity`, import cycles, and `verify_cmd` exit codes are deterministic blockers. Breaking public signature checks, phantom internal imports, and silent `except`/`catch` detection are heuristic warnings unless `--strict` / `strict_heuristics = true` is enabled.
3. **Git Requirement**: Isolated step worktrees, `git diff --cached` pre-commit gating, and atomic squash merges require an initialized Git repository with at least one commit (`HEAD`).
4. **Honest Compression Baseline**: Context compression percentages compare rendered packet tokens (`ceil(chars / 4)`) against the actual character count of `target_files ∪ immediate_callers ∪ immediate_dependencies`, never an artificial whole-repo dump.
5. **Explicit Opt-In for File-Editing Runners**: External CLI runners (`claude`, `codex`, `aider`, `gemini`, or custom `[runners.<name>]` profiles) refuse to execute unless `--auto-edit` or `allow_auto_edit = true` is explicitly configured.

---

## License

Licensed under the [MIT License](LICENSE).
