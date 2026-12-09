# Ultron v2.1 — Human-First Experience & Code Comprehension Design Spec

- **Date:** 2026-12-09
- **Repository:** `DMzinev/ultron`
- **Status:** Draft — Awaiting Human Approval
- **Baseline:** `master` (`v2.0.0`, `7ac84d9`)

---

## 1. The Human Problem We Missed in v2.0

Ultron v2.0 built a solid backend engine for AI agents, but failed the human using it:
1. **Five-command setup friction:** Launching on a repo required `init` → edit `.ultron/vision.md` → `vision lock` → `plan add` → `plan approve` → `ui`.
2. **Backwards manual planning:** Humans were asked to hand-fill `Allowed Files`, `Forbidden Files`, `Verify Cmd`, and `Title` before AI ran—even though the AI + codebase graph should propose the steps and the human should review and approve them.
3. **Backwards manual `Token Budget` knob:** Asking a human to guess `1500` tokens up front cuts real tasks in half. Context slimming must happen *automatically* by stripping noise (unrelated files and function bodies), never by starving an active task with an arbitrary human-guessed limit.
4. **Internal jargon in the UI:** Labels like *"Worktree Diff & Guardrail Gate"*, *"Neighborhood Baseline"*, *"Surgical Packet"*, and 6 mostly-disabled buttons (`Approve Plan`, `Gate`, `Merge`, `Rollback`, `Abort`) force humans to decode Ultron's internals instead of understanding their code.
5. **Missing code comprehension:** Opening Ultron on an existing or messy repo didn't help the human *understand the codebase* or *understand what the AI actually built/changed* in plain English.

---

## 2. Human-First Design Goals

### One-Command Launch
- Running bare `ultron` (or `ultron <folder>`) inside any repository automatically scans the codebase, silently initializes `.ultron/` if missing (drafting a starter vision), selects the first free loopback port (`8000..8020`), and opens the app directly in the browser. Zero setup choreography.

### Understand Your Code in 30 Seconds (`Understand` Tab — Default Landing View)
- Groups the repository into plain-English **Areas** (top-level folders / crates / packages) with file counts and primary languages.
- Surfaces **Shared / High-Impact Files** in plain English (*"Used by 7 other files"* — not *"Load-Bearing Pillar"*).
- Highlights **Architecture Warnings** plainly (*"Circular loop between `a.py` and `b.py`"*, *"`orders.py` is getting complex (score 14)"*, or *"Structure looks healthy"*).
- Clicking any file opens a clear **File Card**: exposed functions/classes, who calls it, what it depends on, and a 1-click **`Protect file`** toggle (writes to `.ultron/vision.md` + DB atomically, zero glob syntax required).

### AI Proposes, Human Reviews (`Plan` Tab)
- Replaces the manual step form with **one plain box**: *"What do you want to build or fix?"* + **`Propose plan`**.
- **Works immediately offline (zero API key required):** Ultron's local graph proposer matches the goal against file paths, areas, and extracted symbol names in `SystemGraph` to draft focused sequential steps with inferred target files, protected boundaries, and auto-detected test commands. When an API key is configured, an optional AI refinement mode can also draft steps, and external MCP clients (Antigravity, Claude Code, Codex, Cursor, Windsurf) calling `propose_plan` appear live in the exact same review list.
- Each proposed step renders as a scannable card with editable file chips and one primary button (**`Approve step`**), plus **`Edit`** and **`Remove`** for drafts.
- **No manual `Token Budget` input in the UI:** Context compilation defaults to **Auto Smart Scoping** (`token_budget = None` / `0` = include complete target + direct caller + direct dependency signatures without mid-task truncation; save credits by excluding unrelated files and function bodies). CLI power users retain optional `--budget N`.

### Plain-English AI Review (`Review` Tab)
- Replaces *"Worktree Diff & Guardrail Gate"* with a calm, human review view answering two questions immediately:
  1. **Did the AI stay safe and on track?** Four plain checks:
     - **Stayed in approved files** (*"Changed 1 approved file"* / *"Touched `src/auth.py` outside the plan"*)
     - **Respected project rules** (*"No protected files or forbidden connections"*)
     - **Clean dependencies** (*"No new circular imports"*)
     - **Tests passed** (*"`cargo test` passed"* — expandable raw log on click)
  2. **What did the AI actually change?** Deterministic AST change summary above the diff (`Added function apply_discount`, `Updated quote_order`, `Removed ...`) followed by the readable unified diff.
- **Contextual actions only (zero disabled-button soup):**
  - `Draft` → **`Approve step`** · `Edit` · `Remove`
  - `Approved` → **`Copy prompt for AI`** · **`Run step`** (only shown if API/opted-in runner ready)
  - `Running` → Live status + **`Check changes now`** · **`Cancel`** (runs `abort` silently)
  - `Ready for review` (passed) → **`Accept changes`** (merges & cleans worktree silently) · **`Discard changes`** (rolls back silently)
  - `Ready for review` (blocked) → Plain fix checklist + **`Copy fix instructions`** · **`Retry fix`** · **`Discard changes`**

### Simple Rules & 1-Click AI Connection (`Rules & AI Tools` Tab)
- Plain Project Vision editor (auto-lock toggle with clear status: *"Locked — AI must follow these rules"* vs *"Unlocked — editing"*).
- Visual chips for **Protected files/folders** and **Forbidden connections** (`From` → `To`) with simple pickers/inputs instead of raw markdown DSL.
- **Connect your AI tool** panel with 1-click connect buttons (`Antigravity`, `Claude Code`, `Codex`, `Cursor`, `Windsurf`, `VS Code`) + a **Git commit safety check** toggle (`ultron hook install` / `uninstall`).

---

## 3. Non-Goals & Constraints
- Keep 100% backward compatibility with all v2.0 CLI commands, MCP tools, and SQLite schema (only additive or default-compatible changes).
- Zero external JS frameworks, bundlers, or build steps; keep embedded frontend clean, accessible, responsive, and under **1,200 total lines** across `index.html`, `style.css`, and `app.js`.
- Zero fake/mocked state; every file card, proposed step, change summary, and check result comes from real `SystemGraph`, `SqliteStore`, and `git diff`.
- All tests remain 100% offline, deterministic, and green under `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`.
