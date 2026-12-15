use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ultron_core::{
    ExecutionMode, GateVerdict, Language, PlanStep, PosixPath, StepStatus, StructuralRule,
    SystemGraph, VisionDoc,
};
use ultron_harness::{
    compile_surgical_context, detect_verify_command, evaluate_diff_gate, parse_unified_diff,
    render_packet, GateOptions, PacketFormat,
};
use ultron_parser::{parse_source, CrossFileResolver};

static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ultron-harness-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn locked_vision(rules: Vec<StructuralRule>) -> VisionDoc {
    VisionDoc {
        summary: "Keep module boundaries strict and minimal.".into(),
        goals: vec!["Deterministic verification".into()],
        non_goals: vec!["Cloud sync".into()],
        decisions: vec!["Rust single binary".into()],
        rules,
        locked: true,
        dirty: false,
        content_hash: "deadbeef".into(),
    }
}

fn make_step(
    allowed_files: Vec<&str>,
    forbidden_files: Vec<&str>,
    token_budget: usize,
) -> PlanStep {
    PlanStep {
        id: "step-1".into(),
        seq: 1,
        title: "Test step".into(),
        intent: "Implement scoped change".into(),
        allowed_files: allowed_files.into_iter().map(String::from).collect(),
        forbidden_files: forbidden_files.into_iter().map(String::from).collect(),
        acceptance_criteria: vec!["All checks pass".into()],
        verify_cmd: None,
        token_budget,
        status: StepStatus::Approved,
        execution_mode: ExecutionMode::Worktree,
        worktree_branch: None,
        worktree_path: None,
        runner_pid: None,
        started_at: None,
        last_gate: None,
        agent_summary: None,
        human_feedback: None,
        created_at: "2026-12-08T00:00:00Z".into(),
        updated_at: "2026-12-08T00:00:00Z".into(),
    }
}

fn index_files(root: &Path, files: &[(&str, Language, &str)]) -> SystemGraph {
    let mut graph = SystemGraph::new();
    for (rel, lang, content) in files {
        let abs = root.join(rel);
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&abs, content).unwrap();
        let path = PosixPath::new(rel);
        let extracted = parse_source(&path, content, *lang).unwrap();
        graph.add_file(extracted.record);
        graph.add_symbols(path, extracted.symbols);
        for edge in extracted.edges {
            graph.add_edge(edge);
        }
    }
    CrossFileResolver::resolve_graph(&mut graph);
    graph
}

#[test]
fn test_surgical_context_respects_budget_and_uses_neighborhood_baseline() {
    let dir = TempDir::new("context_budget");
    let root = dir.path();

    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();

    let target_src = "use crate::dep;\npub fn process_order(id: u64, amount: i32) -> bool {\n    let cfg = dep::load_config();\n    amount > 0 && id > cfg as u64\n}\n";
    let caller_src = "use crate::target;\npub fn handle_request(id: u64) -> bool {\n    target::process_order(id, 42)\n}\n";
    let dep_src = "pub fn load_config() -> u32 {\n    7\n}\n";
    let huge_a = format!(
        "pub fn huge_a() -> usize {{\n    let x = \"{}\";\n    x.len()\n}}\n",
        "a".repeat(8000)
    );
    let huge_b = format!(
        "pub fn huge_b() -> usize {{\n    let y = \"{}\";\n    y.len()\n}}\n",
        "b".repeat(8000)
    );

    let graph = index_files(
        root,
        &[
            ("src/target.rs", Language::Rust, target_src),
            ("src/caller.rs", Language::Rust, caller_src),
            ("src/dep.rs", Language::Rust, dep_src),
            ("src/huge_a.rs", Language::Rust, &huge_a),
            ("src/huge_b.rs", Language::Rust, &huge_b),
        ],
    );

    let neighborhood_chars =
        target_src.chars().count() + caller_src.chars().count() + dep_src.chars().count();
    let expected_baseline = neighborhood_chars.div_ceil(4);

    let vision = locked_vision(vec![StructuralRule::MaxComplexity(10)]);
    let mut step = make_step(vec!["src/target.rs"], vec![], 800);
    step.last_gate = Some(GateVerdict {
        passed: false,
        blocking_reasons: vec!["Previous verify failed".into()],
        warnings: vec![],
        touched_files: vec![PosixPath::new("src/target.rs")],
        verify_exit_code: Some(1),
        verify_output_tail: "assertion failed".into(),
        remediation_advice: "Fix amount > 0 edge case".into(),
    });

    let packet = compile_surgical_context(root, &graph, &vision, &step).unwrap();
    assert!(
        packet.packet_tokens <= step.token_budget,
        "packet_tokens {} exceeded budget {}",
        packet.packet_tokens,
        step.token_budget
    );
    let md = render_packet(&packet, PacketFormat::Markdown);
    assert_eq!(packet.packet_tokens, md.len().div_ceil(4));
    assert_eq!(packet.neighborhood_baseline_tokens, expected_baseline);
    assert!(
        packet
            .target_signatures
            .iter()
            .any(|s| s.contains("process_order")),
        "missing target signature: {:?}",
        packet.target_signatures
    );
    assert!(
        packet
            .caller_signatures
            .iter()
            .any(|s| s.contains("handle_request")),
        "missing caller signature: {:?}",
        packet.caller_signatures
    );
    assert!(
        packet
            .dependency_signatures
            .iter()
            .any(|s| s.contains("load_config")),
        "missing dependency signature: {:?}",
        packet.dependency_signatures
    );
    assert_eq!(packet.verify_cmd.as_deref(), Some("cargo test"));
    assert!(
        packet
            .prior_remediation
            .as_deref()
            .is_some_and(|r| r.contains("Fix amount > 0 edge case")),
        "prior remediation missing: {:?}",
        packet.prior_remediation
    );

    // Tight budget must still fit cleanly via priority trimming
    let tight_step = make_step(vec!["src/target.rs"], vec![], 90);
    let tight_packet = compile_surgical_context(root, &graph, &vision, &tight_step).unwrap();
    assert!(
        tight_packet.packet_tokens <= tight_step.token_budget,
        "tight packet_tokens {} exceeded budget {}",
        tight_packet.packet_tokens,
        tight_step.token_budget
    );

    // Renderers produce non-empty valid output
    assert!(render_packet(&packet, PacketFormat::ClaudeXml).contains("<surgical_context"));
    assert!(render_packet(&packet, PacketFormat::Cursor).contains("src/target.rs"));
    let parsed_json: serde_json::Value =
        serde_json::from_str(&render_packet(&packet, PacketFormat::Json)).unwrap();
    assert_eq!(parsed_json["step_id"], "step-1");

    // Verify command auto-detection across ecosystems
    let py_dir = TempDir::new("detect_py");
    fs::write(
        py_dir.path().join("pyproject.toml"),
        "[project]\nname='x'\n",
    )
    .unwrap();
    assert_eq!(
        detect_verify_command(py_dir.path()).as_deref(),
        Some("pytest")
    );

    let pytest_ini_dir = TempDir::new("detect_pytest_ini");
    fs::write(pytest_ini_dir.path().join("pytest.ini"), "[pytest]\n").unwrap();
    assert_eq!(
        detect_verify_command(pytest_ini_dir.path()).as_deref(),
        Some("pytest")
    );

    let js_dir = TempDir::new("detect_js");
    fs::write(js_dir.path().join("package.json"), "{}").unwrap();
    assert_eq!(
        detect_verify_command(js_dir.path()).as_deref(),
        Some("npm test")
    );

    let go_dir = TempDir::new("detect_go");
    fs::write(go_dir.path().join("go.mod"), "module example.com/demo\n").unwrap();
    assert_eq!(
        detect_verify_command(go_dir.path()).as_deref(),
        Some("go test ./...")
    );
}

#[test]
fn test_gate_blocks_out_of_scope_forbidden_and_vision_md_edits() {
    let dir = TempDir::new("gate_boundaries");
    let root = dir.path();
    let graph = index_files(
        root,
        &[
            (
                "src/service.rs",
                Language::Rust,
                "pub fn serve() -> u32 { 1 }\n",
            ),
            (
                "src/other.rs",
                Language::Rust,
                "pub fn other() -> u32 { 2 }\n",
            ),
            (
                "src/auth/token.rs",
                Language::Rust,
                "pub fn verify() -> bool { true }\n",
            ),
        ],
    );
    fs::create_dir_all(root.join(".ultron")).unwrap();
    fs::write(root.join(".ultron/vision.md"), "## Vision\nLocked\n").unwrap();

    let vision = locked_vision(vec![StructuralRule::ProtectedPath("src/auth/**".into())]);
    // Even if step lists protected path or vision.md in allowed_files, rules must override!
    let step = make_step(
        vec!["src/service.rs", "src/auth/token.rs", ".ultron/vision.md"],
        vec![],
        1500,
    );
    let opts = GateOptions::default();

    let out_of_scope_diff = "--- a/src/other.rs\n+++ b/src/other.rs\n@@ -1,1 +1,1 @@\n-pub fn other() -> u32 { 2 }\n+pub fn other() -> u32 { 3 }\n";
    let v1 = evaluate_diff_gate(root, &graph, &vision, &step, out_of_scope_diff, &opts).unwrap();
    assert!(!v1.passed);
    assert!(!v1.blocking_reasons.is_empty());

    let protected_diff = "--- a/src/auth/token.rs\n+++ b/src/auth/token.rs\n@@ -1,1 +1,1 @@\n-pub fn verify() -> bool { true }\n+pub fn verify() -> bool { false }\n";
    let v2 = evaluate_diff_gate(root, &graph, &vision, &step, protected_diff, &opts).unwrap();
    assert!(!v2.passed);
    assert!(!v2.blocking_reasons.is_empty());

    let vision_diff = "--- a/.ultron/vision.md\n+++ b/.ultron/vision.md\n@@ -1,2 +1,2 @@\n ## Vision\n-Locked\n+Tampered\n";
    let v3 = evaluate_diff_gate(root, &graph, &vision, &step, vision_diff, &opts).unwrap();
    assert!(!v3.passed);
    assert!(v3
        .blocking_reasons
        .iter()
        .any(|r| r.contains(".ultron/vision.md")));

    let valid_diff = "--- a/src/service.rs\n+++ b/src/service.rs\n@@ -1,1 +1,1 @@\n-pub fn serve() -> u32 { 1 }\n+pub fn serve() -> u32 { 2 }\n";
    let v4 = evaluate_diff_gate(root, &graph, &vision, &step, valid_diff, &opts).unwrap();
    assert!(
        v4.passed,
        "expected valid diff to pass: {:?}",
        v4.blocking_reasons
    );
}

#[test]
fn test_gate_normalizes_windows_paths() {
    let dir = TempDir::new("gate_windows");
    let root = dir.path();
    let graph = index_files(
        root,
        &[
            (
                "src/service.rs",
                Language::Rust,
                "pub fn serve() -> u32 { 1 }\n",
            ),
            (
                "src/forbidden.rs",
                Language::Rust,
                "pub fn nope() -> u32 { 0 }\n",
            ),
        ],
    );
    let vision = locked_vision(vec![]);
    let step = make_step(vec!["src/service.rs"], vec!["src/forbidden.rs"], 1500);
    let opts = GateOptions::default();

    let win_allowed_diff = "--- a/src\\service.rs\n+++ b/src\\service.rs\n@@ -1,1 +1,1 @@\n-pub fn serve() -> u32 { 1 }\n+pub fn serve() -> u32 { 9 }\n";
    let parsed_ok = parse_unified_diff(win_allowed_diff);
    assert_eq!(
        parsed_ok.touched_files,
        vec![PosixPath::new("src/service.rs")]
    );
    let v_ok = evaluate_diff_gate(root, &graph, &vision, &step, win_allowed_diff, &opts).unwrap();
    assert!(
        v_ok.passed,
        "windows path should match allowed_files: {:?}",
        v_ok.blocking_reasons
    );

    let win_forbidden_diff = "--- a/src\\forbidden.rs\n+++ b/src\\forbidden.rs\n@@ -1,1 +1,1 @@\n-pub fn nope() -> u32 { 0 }\n+pub fn nope() -> u32 { 1 }\n";
    let v_bad =
        evaluate_diff_gate(root, &graph, &vision, &step, win_forbidden_diff, &opts).unwrap();
    assert!(!v_bad.passed);
    assert_eq!(
        v_bad.touched_files,
        vec![PosixPath::new("src/forbidden.rs")]
    );
}

#[test]
fn test_gate_handles_empty_new_deleted_and_binary_diffs() {
    let dir = TempDir::new("gate_edge_diffs");
    let root = dir.path();
    let graph = index_files(
        root,
        &[("src/existing.rs", Language::Rust, "pub fn keep() {}\n")],
    );
    let vision = locked_vision(vec![]);
    let step = make_step(vec!["src/new_allowed.rs"], vec![], 1500);
    let opts = GateOptions::default();

    // Empty and whitespace-only diffs
    let v_empty = evaluate_diff_gate(root, &graph, &vision, &step, "", &opts).unwrap();
    assert!(v_empty.passed);
    assert!(v_empty.touched_files.is_empty());

    let v_ws = evaluate_diff_gate(root, &graph, &vision, &step, "   \r\n\t\n", &opts).unwrap();
    assert!(v_ws.passed);
    assert!(v_ws.touched_files.is_empty());

    // Added file via /dev/null
    let new_file_diff = "--- /dev/null\n+++ b/src/new_allowed.rs\n@@ -0,0 +1,1 @@\n+pub fn created() -> u32 { 1 }\n";
    let v_new = evaluate_diff_gate(root, &graph, &vision, &step, new_file_diff, &opts).unwrap();
    assert!(
        v_new.passed,
        "new allowed file should pass: {:?}",
        v_new.blocking_reasons
    );
    assert_eq!(
        v_new.touched_files,
        vec![PosixPath::new("src/new_allowed.rs")]
    );

    // Deleted file via +++ /dev/null must record deleted path, NOT /dev/null!
    let del_diff = "--- a/src/existing.rs\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-pub fn keep() {}\n";
    let parsed_del = parse_unified_diff(del_diff);
    assert_eq!(
        parsed_del.touched_files,
        vec![PosixPath::new("src/existing.rs")]
    );
    let v_del = evaluate_diff_gate(root, &graph, &vision, &step, del_diff, &opts).unwrap();
    assert!(!v_del.passed);
    assert_eq!(v_del.touched_files, vec![PosixPath::new("src/existing.rs")]);

    // Binary diff must extract path and enforce boundaries
    let bin_diff = "diff --git a/x.png b/x.png\nBinary files a/x.png and b/x.png differ\n";
    let parsed_bin = parse_unified_diff(bin_diff);
    assert_eq!(parsed_bin.touched_files, vec![PosixPath::new("x.png")]);
    let v_bin = evaluate_diff_gate(root, &graph, &vision, &step, bin_diff, &opts).unwrap();
    assert!(!v_bin.passed);
    assert_eq!(v_bin.touched_files, vec![PosixPath::new("x.png")]);
}

#[test]
fn test_gate_blocks_new_cycle_forbid_import_and_max_complexity() {
    let dir = TempDir::new("gate_structural");
    let root = dir.path();

    let a_src = "import b\ndef alpha():\n    return 1\n";
    let b_src = "def beta():\n    return 2\n";
    let ui_src = "def render(flag):\n    return 0\n";
    let db_src = "def query():\n    return []\n";

    let graph = index_files(
        root,
        &[
            ("a.py", Language::Python, a_src),
            ("b.py", Language::Python, b_src),
            ("ui/page.py", Language::Python, ui_src),
            ("db/repo.py", Language::Python, db_src),
        ],
    );

    let vision = locked_vision(vec![
        StructuralRule::ForbidImport {
            from: "ui/**".into(),
            to: "db/**".into(),
        },
        StructuralRule::MaxComplexity(3),
    ]);
    let step = make_step(vec!["b.py", "ui/page.py"], vec![], 1500);
    let opts = GateOptions::default();

    let diff = "\
--- a/b.py
+++ b/b.py
@@ -1,2 +1,3 @@
+import a
 def beta():
     return 2
--- a/ui/page.py
+++ b/ui/page.py
@@ -1,2 +1,11 @@
-def render(flag):
+from db.repo import query
+def render(flag):
+    if flag == 1:
+        return 1
+    elif flag == 2:
+        return 2
+    elif flag == 3:
+        return 3
+    elif flag == 4:
+        return query()
     return 0
";

    let verdict = evaluate_diff_gate(root, &graph, &vision, &step, diff, &opts).unwrap();
    assert!(!verdict.passed);
    let joined = verdict.blocking_reasons.join("\n").to_ascii_lowercase();
    assert!(
        joined.contains("cycle") || joined.contains("circular"),
        "expected cycle reason in {:?}",
        verdict.blocking_reasons
    );
    assert!(
        joined.contains("forbid") || joined.contains("forbidden import"),
        "expected forbid_import reason in {:?}",
        verdict.blocking_reasons
    );
    assert!(
        joined.contains("complexity"),
        "expected max_complexity reason in {:?}",
        verdict.blocking_reasons
    );
}

#[test]
fn test_gate_heuristics_warn_by_default_and_block_under_strict() {
    let dir = TempDir::new("gate_heuristics");
    let root = dir.path();

    let api_src = "def compute(x: int) -> int:\n    return x + 1\n";
    let caller_src = "from api import compute\ndef run() -> int:\n    return compute(1)\n";

    let graph = index_files(
        root,
        &[
            ("src/api.py", Language::Python, api_src),
            ("src/caller.py", Language::Python, caller_src),
        ],
    );

    let vision = locked_vision(vec![]);
    let step = make_step(vec!["src/api.py"], vec![], 1500);

    let diff = "\
--- a/src/api.py
+++ b/src/api.py
@@ -1,2 +1,6 @@
-def compute(x: int) -> int:
-    return x + 1
+def helper() -> int:
+    try:
+        return 1
+    except:
+        pass
+    return 0
";

    let warn_verdict = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &step,
        diff,
        &GateOptions {
            strict_heuristics: false,
            run_verify_cmd: false,
            verify_timeout_secs: 30,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        warn_verdict.passed,
        "heuristics should only warn by default, got {:?}",
        warn_verdict.blocking_reasons
    );
    assert!(
        warn_verdict.warnings.len() >= 2,
        "expected both breaking-signature and silent-error warnings, got {:?}",
        warn_verdict.warnings
    );

    let strict_verdict = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &step,
        diff,
        &GateOptions {
            strict_heuristics: true,
            run_verify_cmd: false,
            verify_timeout_secs: 30,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!strict_verdict.passed);
    assert!(
        strict_verdict.blocking_reasons.len() >= 2,
        "expected heuristic blocks under strict mode, got {:?}",
        strict_verdict.blocking_reasons
    );
}

#[test]
fn test_gate_fails_when_vision_unlocked_or_dirty() {
    let dir = TempDir::new("gate_vision_lock");
    let root = dir.path();
    let graph = index_files(
        root,
        &[(
            "src/service.rs",
            Language::Rust,
            "pub fn serve() -> u32 { 1 }\n",
        )],
    );
    let step = make_step(vec!["src/service.rs"], vec![], 1500);
    let opts = GateOptions::default();
    let diff = "--- a/src/service.rs\n+++ b/src/service.rs\n@@ -1,1 +1,1 @@\n-pub fn serve() -> u32 { 1 }\n+pub fn serve() -> u32 { 2 }\n";

    let mut unlocked = locked_vision(vec![]);
    unlocked.locked = false;
    let v_unlocked = evaluate_diff_gate(root, &graph, &unlocked, &step, diff, &opts).unwrap();
    assert!(!v_unlocked.passed);
    assert!(!v_unlocked.blocking_reasons.is_empty());

    let mut dirty = locked_vision(vec![]);
    dirty.dirty = true;
    let v_dirty = evaluate_diff_gate(root, &graph, &dirty, &step, diff, &opts).unwrap();
    assert!(!v_dirty.passed);
    assert!(!v_dirty.blocking_reasons.is_empty());
}

#[test]
fn test_gate_runs_verify_cmd_when_enabled_and_flags_phantom_internal_import() {
    let dir = TempDir::new("gate_verify_and_phantom");
    let root = dir.path();

    let graph = index_files(
        root,
        &[("src/app.py", Language::Python, "def ok():\n    return 1\n")],
    );
    let vision = locked_vision(vec![]);
    let mut step = make_step(vec!["src/app.py"], vec![], 1500);
    step.verify_cmd = Some("exit 1".into());

    let diff = "--- a/src/app.py\n+++ b/src/app.py\n@@ -1,2 +1,3 @@\n+from src.nonexistent import ghost\n def ok():\n     return 1\n";

    let fail_verdict = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &step,
        diff,
        &GateOptions {
            strict_heuristics: false,
            run_verify_cmd: true,
            verify_timeout_secs: 15,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!fail_verdict.passed);
    assert_eq!(fail_verdict.verify_exit_code, Some(1));
    assert!(
        fail_verdict
            .warnings
            .iter()
            .any(|w| w.contains("phantom internal import")),
        "expected phantom import warning, got {:?}",
        fail_verdict.warnings
    );

    step.verify_cmd = Some("echo verified".into());
    let pass_verdict = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &step,
        diff,
        &GateOptions {
            strict_heuristics: false,
            run_verify_cmd: true,
            verify_timeout_secs: 15,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(pass_verdict.passed);
    assert_eq!(pass_verdict.verify_exit_code, Some(0));
    assert!(pass_verdict.verify_output_tail.contains("verified"));
}

#[test]
fn test_auto_smart_scoping_keeps_all_target_and_caller_signatures() {
    let dir = TempDir::new("auto_smart_scoping");
    let root = dir.path();

    let mut target_src = String::new();
    for idx in 1..=10 {
        target_src.push_str(&format!(
            "pub fn target_fn_{idx}(val: i32) -> i32 {{\n    let a = val + {idx};\n    let b = a * 2;\n    let c = b - 1;\n    let d = c + 10;\n    d + {idx}\n}}\n\n"
        ));
    }

    let caller_src = "use crate::target;\npub fn caller_one() -> i32 { target::target_fn_1(1) }\npub fn caller_two() -> i32 { target::target_fn_2(2) }\npub fn caller_three() -> i32 { target::target_fn_3(3) }\n";
    let unrelated_src = "pub fn unrelated_helper() -> i32 { 999 }\n";

    let graph = index_files(
        root,
        &[
            ("src/target.rs", Language::Rust, &target_src),
            ("src/caller.rs", Language::Rust, caller_src),
            ("src/unrelated.rs", Language::Rust, unrelated_src),
        ],
    );

    let vision = locked_vision(vec![]);
    let auto_step = make_step(vec!["src/target.rs"], vec![], 0);
    let auto_packet = compile_surgical_context(root, &graph, &vision, &auto_step).unwrap();

    for idx in 1..=10 {
        let needle = format!("target_fn_{idx}");
        assert!(
            auto_packet
                .target_signatures
                .iter()
                .any(|s| s.contains(&needle)),
            "auto smart scoping truncated target signature {needle}"
        );
    }
    for caller in ["caller_one", "caller_two", "caller_three"] {
        assert!(
            auto_packet
                .caller_signatures
                .iter()
                .any(|s| s.contains(caller)),
            "auto smart scoping truncated caller signature {caller}"
        );
    }
    assert!(
        auto_packet.packet_tokens < auto_packet.neighborhood_baseline_tokens,
        "expected compression: packet={} vs baseline={}",
        auto_packet.packet_tokens,
        auto_packet.neighborhood_baseline_tokens
    );
    assert!(auto_packet.compression_pct > 0.0);

    // Explicit tight cap must still enforce hard budget trimming
    let capped_step = make_step(vec!["src/target.rs"], vec![], 250);
    let capped_packet = compile_surgical_context(root, &graph, &vision, &capped_step).unwrap();
    assert!(
        capped_packet.packet_tokens <= 250,
        "explicit budget cap violated: {}",
        capped_packet.packet_tokens
    );
}

#[test]
fn test_gate_verify_cmd_large_output_does_not_deadlock() {
    let dir = TempDir::new("gate_large_verify_output");
    let root = dir.path();

    let graph = index_files(
        root,
        &[("src/app.py", Language::Python, "def ok():\n    return 1\n")],
    );
    let vision = locked_vision(vec![]);
    let mut step = make_step(vec!["src/app.py"], vec![], 1500);

    // Emit >128KB across stdout and stderr (> OS 64KB pipe buffer) to verify
    // concurrent pipe draining prevents timeout/deadlock.
    #[cfg(windows)]
    {
        step.verify_cmd = Some(
            "powershell -NoProfile -Command \"1..3000 | ForEach-Object { Write-Output ('O' * 60); [Console]::Error.WriteLine('E' * 60) }\""
                .into(),
        );
    }
    #[cfg(not(windows))]
    {
        step.verify_cmd = Some(
            "sh -c 'i=0; while [ $i -lt 2500 ]; do printf \"%064d\\n\" $i; printf \"%064d\\n\" $i >&2; i=$((i+1)); done'"
                .into(),
        );
    }

    let diff = "--- a/src/app.py\n+++ b/src/app.py\n@@ -1,2 +1,2 @@\n def ok():\n-    return 1\n+    return 2\n";
    let verdict = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &step,
        diff,
        &GateOptions {
            strict_heuristics: false,
            run_verify_cmd: true,
            verify_timeout_secs: 15,
            ..Default::default()
        },
    )
    .unwrap();

    assert!(
        verdict.passed,
        "large verify_cmd output should not deadlock or fail: {:?}",
        verdict.blocking_reasons
    );
    assert_eq!(verdict.verify_exit_code, Some(0));
    assert!(!verdict.verify_output_tail.is_empty());
}

#[test]
fn test_read_target_file_contents_rejects_escape_and_keeps_fitting_files() {
    let dir = TempDir::new("safe_read_target_files");
    let root = dir.path();
    let repo = root.join("repo");
    let outside = root.join("secret.txt");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(&outside, "TOP_SECRET").unwrap();
    fs::write(repo.join("src/small.rs"), "pub fn ok() -> i32 { 1 }\n").unwrap();
    fs::write(repo.join("src/large.rs"), "a".repeat(200)).unwrap();
    fs::write(repo.join("src/tail.rs"), "pub fn tail() {}\n").unwrap();
    fs::write(repo.join("src/binary.bin"), [0xff, 0xfe, 0x00]).unwrap();

    #[cfg(windows)]
    let symlink_created =
        std::os::windows::fs::symlink_file(&outside, repo.join("src/leak.rs")).is_ok();
    #[cfg(unix)]
    let symlink_created = std::os::unix::fs::symlink(&outside, repo.join("src/leak.rs")).is_ok();

    let requested = vec![
        "../secret.txt".to_string(),
        "C:/Windows/win.ini".to_string(),
        "/etc/passwd".to_string(),
        "src/*.rs".to_string(),
        "src/leak.rs".to_string(),
        "src/large.rs".to_string(),
        "src/small.rs".to_string(),
        "src/binary.bin".to_string(),
        "src/tail.rs".to_string(),
    ];
    let map = ultron_harness::read_target_file_contents(&repo, &requested, 100, 60);
    assert!(!map.contains_key("../secret.txt"));
    assert!(!map.contains_key("C:/Windows/win.ini"));
    assert!(!map.contains_key("src/large.rs"));
    assert!(!map.contains_key("src/binary.bin"));
    if symlink_created {
        assert!(
            !map.contains_key("src/leak.rs"),
            "symlink escape must be blocked"
        );
    }
    assert!(map.contains_key("src/small.rs"));
    // Even after hitting large.rs or budget pressure, fitting tail.rs is still included via `continue`
    assert!(map.contains_key("src/tail.rs"));
}

#[test]
fn test_compile_surgical_context_with_focus_and_budget_trimming() {
    let dir = TempDir::new("focus_budget_trim");
    let root = dir.path();
    let graph = index_files(
        root,
        &[
            ("src/a.rs", Language::Rust, "pub fn a() -> i32 { 1 }\n"),
            ("src/ref.rs", Language::Rust, "pub fn ref_fn() {}\n"),
        ],
    );
    let vision = locked_vision(vec![]);
    let slices = vec![ultron_harness::DocSlice {
        doc_path: ".ultron/docs/spec.md".into(),
        source_path: ".ultron/inbox/spec.md".into(),
        heading: "Rules".into(),
        tokens: 80,
        score: 5,
        content: "Always validate inputs carefully. ".repeat(12),
    }];
    let step = make_step(vec!["src/a.rs"], vec![], 0);
    let full = ultron_harness::compile_surgical_context_with_focus(
        root,
        &graph,
        &vision,
        &step,
        &["src/ref.rs".to_string()],
        &slices,
    )
    .unwrap();
    assert_eq!(full.pinned_files, vec!["src/ref.rs".to_string()]);
    assert_eq!(full.doc_slices.len(), 1);
    let md = ultron_harness::render_packet(&full, ultron_harness::PacketFormat::Markdown);
    assert!(md.contains("Read-Only Focus Context"));
    assert!(md.contains("Local Reference Docs"));

    let capped_step = make_step(vec!["src/a.rs"], vec![], 100);
    let capped = ultron_harness::compile_surgical_context_with_focus(
        root,
        &graph,
        &vision,
        &capped_step,
        &["src/ref.rs".to_string()],
        &slices,
    )
    .unwrap();
    assert!(
        capped.packet_tokens <= 100,
        "capped tokens={} exceeded 100",
        capped.packet_tokens
    );
}
