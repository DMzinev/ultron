# Ultron v3 — Single-Prompt 2-Layer Cockpit & Abstraction Control Design

- **Date:** 2026-12-14
- **Repository:** `DMzinev/ultron` (branch: `v3/chat-puppeteer`)
- **Status:** Approved for Implementation

## 0. End-Goal Product Vision (What Ultron IS vs. IS NOT)

- **What Ultron IS:** A local-first **Focus & Architectural Steering Harness** for coding agents (starting with **Antigravity** over MCP) that pairs a single conversational prompt with a deterministic qualitative control layer — keeping goals concrete, context focused without starvation, and diffs tight and human-understandable.
- **What Ultron IS NOT:** NOT a multi-tab pilot dashboard, NOT a generic plain chat wrapper, NOT an unsupervised autonomous swarm, NOT an economy-budget context-starvation tool, NOT a cloud SaaS, and NOT a heavy enterprise spec-ceremony framework.

## 1. Core Architectural Shift

Ultron evolves from a 4-tab dashboard into a **focused Single-Prompt 2-Layer Cockpit** that puppets **Antigravity** (over live MCP) — with optional BYOK / local OpenAI-compatible proxy (`ULTRON_API_KEY` or `[api]` in `.ultron/config.toml`) — while keeping context sharp and measurable rather than starving agents on an economy budget.

- **Layer 1 (Center — Single-Prompt Thread):** Conversational prompt with `@file` quick-pin, drag-and-drop file ingestion into `.ultron/inbox/` -> `.ultron/docs/*.md`, 3-way Posture (`Challenge [Read-Only]` · `Plan` · `Build`), inline structured cards (`Challenge`, `Plan`, `Review + Code Abstraction Meter`, `Steer / Flatten`), and AiderDesk-style surgical history (`Cut` single message, `Fresh Context` clear).
- **Layer 2 (Right Rail — Qualitative Control & Focus):** Read-only **Focus Context** (`pinned_files` + `.ultron/docs/*.md` slices) strictly separated from editable **`allowed_files`**, live **Grounding & Abstraction Meter** (100% deterministic AST/graph checks, zero extra LLM calls), real **Blast Radius & Health**, `Strict Gate` toggle, Vision Lock toggle, Antigravity MCP live status, and a compact `Rules & MCP Setup` modal.

## 2. Explicit 8 Hard Bugs Fixed Before Layering Features

1. `humanize_gate_verdict` silent false-green & rule/scope keyword mismatches (`human.rs`).
2. `Cancel run` deadlock holding `worktree_lock` across runner execution (`routes/steps.rs`).
3. Orphaned worktree leak when runner fails/times out or `start_step` fails (`routes/steps.rs`, `workspace.rs`).
4. Fail-open symlink/canonicalization check in `read_target_file_contents` (`workspace.rs`).
5. Blocking git/AST work on async Tokio thread + throwaway `SystemGraph::new()` in `get_step_diff` (`routes/steps.rs`).
6. Genuine `context.rs <-> renderers.rs` circular dependency flagged by Ultron's own graph.
7. Local `.ultron/docs/*.md` + Focus pins disconnected from MCP `start_next_step` & packet compilation.
8. Frontend `JSON.parse` crash on non-JSON errors, missing button double-submit guards, destructive 2.5s polling, and BYOK Steer dead-end when re-running `Running` step with `human_feedback`.

## 3. Non-Goals & Constraints

- Zero new third-party crates or un-cached Cargo features (`--offline` compilation strictly against `Cargo.lock`).
- 100% backward compatibility with all v2 CLI subcommands, existing v2 REST routes, and all 10 MCP tools.
- Embedded SPA (`index.html` + `style.css` + `app.js`) strictly `< 1,200` total lines, zero external JS frameworks/bundlers, zero internal jargon, XSS-safe rendering.
