# Security Policy

## Supported Versions

| Version | Supported          |
| ------- | ------------------ |
| 2.0.x   | :white_check_mark: |
| < 2.0   | :x:                |

---

## Reporting a Vulnerability

1. **Do not open a public GitHub issue** for undisclosed security vulnerabilities.
2. Report privately via [GitHub Security Advisories](https://github.com/DMzinev/ultron/security/advisories/new).
3. Include reproduction steps, environment details, and expected vs. actual behavior.

---

## Security & Isolation Architecture

- **Local-First Analysis & Storage:** AST parsing, dependency graphs, SQLite state (`.ultron/harness.db`), and stdio MCP calls run locally on your machine with zero telemetry.
- **Explicit Opt-In for Agent File Edits:** `ultron run` requires explicit `--auto-edit` or `allow_auto_edit = true` in `.ultron/config.toml` before passing non-interactive write flags to external CLI agents (`claude`, `codex`, `aider`, `gemini`).
- **Pre-Write Diff Gating for API Mode:** When `--runner api` is invoked against a user-configured OpenAI-compatible endpoint (`ULTRON_API_BASE` / `ULTRON_API_KEY`), only the bounded surgical context packet is sent, and returned patches are validated in-memory before any disk write.
- **Loopback Web Binding:** `ultron ui` binds exclusively to `127.0.0.1`.
- **Path Traversal Protection:** Repository and patch paths normalize through `PosixPath` and reject parent-directory (`..`) or `.ultron/` mutations during step execution.
