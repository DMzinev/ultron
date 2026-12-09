# Contributing to Ultron

Ultron v2 is a single-binary Rust AI coding harness designed to lock product vision, frame sequential steps, compile surgical context, and enforce deterministic guardrails before edits land.

All contributors are expected to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

---

## Development Setup

### Prerequisites
- Stable Rust toolchain (`rustfmt`, `clippy`)
- Git

### Build & Verify Locally
```bash
git clone https://github.com/DMzinev/ultron.git
cd ultron

cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Run the deterministic offline drift & compression benchmark:
```bash
cargo test -p ultron-harness --test harness_eval -- --nocapture
```

---

## Engineering Principles

1. **Simplicity First (Ponytail):** Prefer standard library primitives, existing crate helpers (`PosixPath`, `build_repo_graph`, `evaluate_diff_gate`), and small focused changes over speculative abstractions.
2. **Zero Fake State:** No hardcoded mock missions, placeholder diffs, or repository-specific shortcuts.
3. **Cross-Platform Parity:** Normalize repository and diff paths to POSIX forward slashes via `PosixPath` so Linux, macOS, and Windows behave identically.
4. **Offline Deterministic Tests:** All unit, integration, and mock-HTTP tests must run deterministically with zero external network dependencies.

---

## Submitting a Pull Request

1. Branch from `master` (`git checkout -b feat/my-change`).
2. Keep diffs focused and backed by tests in the relevant crate.
3. Ensure `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass cleanly.
4. Open a PR using [the PR template](.github/PULL_REQUEST_TEMPLATE.md).
