# Ultron v3 — Single-Prompt 2-Layer Cockpit & Abstraction Control SDD Plan

- **Date:** 2026-12-14
- **Spec:** `docs/superpowers/specs/2026-12-14-ultron-v3-cockpit-design.md`
- **Branch:** `v3/chat-puppeteer`
- **Tech Stack:** Pure Rust 7-crate workspace (`--offline`), SQLite WAL v6, vanilla embedded SPA (`< 1,200` lines).

## Tasks

- [x] **Task 0:** Checkpoint Milestone 1 (`crates/`) on `v3/chat-puppeteer` & write SDD docs under `docs/superpowers/`.
- [ ] **Task 1:** Fix all 8 hard review bugs, break `context.rs <-> renderers.rs` cycle (`0 cycles` verified by dogfood test), move shared AST/`HEAD` helpers to `diff.rs`, tighten `propose_steps_with_focus`, and shrink `docs.rs` duplication.
- [ ] **Task 2:** Implement deterministic `ultron-harness::abstraction` (`evaluate_goal_grounding` + `analyze_diff_abstraction`) and wire `OverAbstracted` into `evaluate_diff_gate`.
- [ ] **Task 3:** Add SQLite v6 (`chat_messages`, `focus_pins`, `cockpit_settings`), centralize Focus + `.ultron/docs` slicing & `strict_gate` in `HarnessWorkspace`, and wire deduplicated read-only `focus_file_contents` into MCP `start_next_step`.
- [ ] **Task 4:** Add `request_challenge_critique` (`api_runner.rs`) and Cockpit REST endpoints (`routes/cockpit.rs`) + `abstraction` enrichment in `GET /api/v1/steps/:id/diff`.
- [ ] **Task 5:** Replace 4-tab frontend (`index.html`, `style.css`, `app.js`) with pure 2-Layer Single-Prompt Cockpit (`< 1,200` total lines) & update SPA tests in `web_api_tests.rs`.
- [ ] **Task 6:** Full offline `RUSTFLAGS="-D warnings" cargo test --workspace --offline --no-fail-fast`, release build & swap `ultron.exe`, and live browser visual/interactive QA.
