# Changelog

All notable changes to Ultron are documented in this file.

## [2.2.0] - 2026-12-12

### Zero-Copy-Paste MCP ↔ Coding Agent Workflow
- **MCP Protocol Extensions**: Added server `initialize` instructions, live MCP resources (`ultron://vision`, `ultron://active-step`, `ultron://status`, `ultron://codebase`), and guided MCP prompts (`work_next_step`, `plan_feature`, `fix_step_feedback`).
- **New MCP Tools**: Added `start_next_step` (single-call claim + surgical context + human feedback + target file contents), `get_codebase_overview`, and `get_blast_radius`.
- **Upgraded MCP Tools**:
  - `get_active_step` supports `mode: "direct" | "worktree"`.
  - `propose_plan` accepts a plain-English `goal` directly.
  - `get_surgical_context` supports `include_target_contents`.
  - `validate_diff` validates the live workspace diff automatically when `diff_text` is omitted.
  - `record_step_result` persists an `agent_summary` and returns human-readable `plain_checks` and `change_summary`.
- **Auto-Loaded Client Rules & Repo Binding**:
  - Repo-local MCP configs now bind `--path <canonical_repo_root>` so the server targets the exact repository regardless of IDE working directory.
  - `ultron connect` and the web UI sync idempotent `<!-- ultron:start --> ... <!-- ultron:end -->` instruction blocks into auto-loaded rule files (`CLAUDE.md`, `.cursor/rules/ultron.mdc`, `.windsurfrules`, `.github/copilot-instructions.md`, `AGENTS.md`) alongside `.ultron/HARNESS_INSTRUCTIONS.md`.
- **Live Review Sync & Human Feedback Loop**:
  - Added additive SQLite v5 migration (`agent_summary`, `human_feedback` on `steps`).
  - Added `GET /api/v1/revision` (2.5s live SPA polling), `POST /api/v1/steps/:id/feedback`, and `ultron plan feedback <step_id> <message>`.
  - Review UI displays `agent_summary` and `human_feedback` inline and demotes manual prompt copy to a collapsible fallback when an MCP client is connected.

### Structural & Reliability Improvements
- Extracted canonical `HarnessWorkspace` lifecycle service (`ultron-harness`) and shared incremental `GraphCache` (`ultron-parser`) plus canonical `repo_id_for_root` (`ultron-core`).
- Included `step_title`, `step_intent`, and `human_feedback` in `SurgicalPacket` and rendered prompts.
- Fixed >64KB stdout/stderr pipe deadlock in verification gate via concurrent pipe draining in `run_process_with_timeout`; switched `gemini` CLI runner to stdin piping; persisted live `runner_pid`; auto-aborted stranded `Running` steps on runner failure.
- Made `Direct`-mode Accept and Discard honest and scope-bounded to `step.allowed_files` so unrelated user edits or untracked files are never reverted, deleted, or accidentally committed.
- Replaced `.lock().unwrap()` across `ultron-store` with poison-resilient lock recovery, introduced RAII-safe CLI exit codes, and cleaned unused crate dependencies.
- Decomposed >1,000-line monoliths (`ultron-parser/src/lib.rs`, `ultron-cli/src/commands.rs`, `ultron-web/src/routes.rs`) into focused submodules (all Rust source files under 800 lines; embedded SPA under 1,200 lines).

## [2.1.0] - 2026-12-09
- 1-command `ultron` launch and human-first v2.1 web workflow.
- Codebase overview, plain-English change summaries, protected file toggles, and MCP client connect helpers.
