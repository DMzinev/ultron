## Description
<!-- Brief summary of the change and rationale. -->

## Verification & Testing
- [ ] `cargo fmt --check` passes cleanly
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes with zero warnings
- [ ] `cargo test --workspace` passes with all tests green

## Checklist
- [ ] **Cross-Platform Path Safety:** Normalizes repo/diff paths via `PosixPath`
- [ ] **Zero Fake State:** No hardcoded mock state or repository-specific shortcuts
- [ ] **Offline Tests Included:** Edge/negative cases covered without network calls
