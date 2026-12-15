use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ultron_core::{
    DependencyEdge, EdgeKind, ExecutionMode, GateVerdict, Language, PlanStep, PosixPath,
    StepStatus, StructuralRule, SystemGraph, VisionDoc,
};
use ultron_harness::{
    humanize_gate_verdict, propose_steps_from_goal, propose_steps_with_focus, summarize_codebase,
    summarize_diff_changes,
};
use ultron_parser::{parse_source, CrossFileResolver};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ultron-human-{prefix}-{}-{id}", std::process::id()));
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

fn sample_vision(rules: Vec<StructuralRule>) -> VisionDoc {
    VisionDoc {
        summary: "Keep core business logic clean and protected.".into(),
        goals: vec!["Safe incremental edits".into()],
        non_goals: vec!["Unplanned rewrites".into()],
        decisions: vec!["Review every change".into()],
        rules,
        locked: true,
        dirty: false,
        content_hash: "abc".into(),
    }
}

fn sample_step() -> PlanStep {
    PlanStep {
        id: "step-1".into(),
        seq: 1,
        title: "Add discount helper".into(),
        intent: "Add discount calculation".into(),
        allowed_files: vec!["src/pricing.py".into()],
        forbidden_files: vec!["src/auth.py".into()],
        acceptance_criteria: vec!["tests pass".into()],
        verify_cmd: Some("pytest".into()),
        token_budget: 0,
        status: StepStatus::Gated,
        execution_mode: ExecutionMode::Worktree,
        worktree_branch: None,
        worktree_path: None,
        runner_pid: None,
        started_at: None,
        last_gate: None,
        agent_summary: None,
        human_feedback: None,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

#[test]
fn test_summarize_codebase_groups_areas_marks_protected_and_explains_cycles() {
    let dir = TempDir::new("overview");
    let mut graph = index_files(
        dir.path(),
        &[
            (
                "src/auth/login.py",
                Language::Python,
                "def authenticate(user: str) -> bool:\n    return bool(user)\n",
            ),
            (
                "src/billing/pricing.py",
                Language::Python,
                "from src.auth.login import authenticate\ndef total(price: float) -> float:\n    return price\n",
            ),
            (
                "src/api/routes.py",
                Language::Python,
                "from src.auth.login import authenticate\ndef route():\n    return authenticate('a')\n",
            ),
        ],
    );
    // Add an explicit cycle between pricing.py and routes.py
    graph.add_edge(DependencyEdge::new(
        PosixPath::new("src/billing/pricing.py"),
        PosixPath::new("src/api/routes.py"),
        EdgeKind::Imports,
    ));
    graph.add_edge(DependencyEdge::new(
        PosixPath::new("src/api/routes.py"),
        PosixPath::new("src/billing/pricing.py"),
        EdgeKind::Imports,
    ));

    let vision = sample_vision(vec![StructuralRule::ProtectedPath("src/auth/**".into())]);
    let overview = summarize_codebase(&graph, &vision);

    assert_eq!(overview.total_files, 3);
    assert!(overview.areas.len() >= 2);
    let auth_card = overview
        .files
        .iter()
        .find(|f| f.path == "src/auth/login.py")
        .expect("auth file card missing");
    assert!(auth_card.is_protected);
    assert!(auth_card.caller_count >= 2);

    assert!(
        overview
            .warnings
            .iter()
            .any(|w| w.title.to_ascii_lowercase().contains("circular")
                && w.explanation.to_ascii_lowercase().contains("import")),
        "expected plain-English circular loop warning, got: {:?}",
        overview.warnings
    );
}

#[test]
fn test_summarize_diff_changes_handles_new_deleted_and_non_ast_files() {
    let dir = TempDir::new("diff_summary");
    let root = dir.path();

    let pricing_old = "def base_price(x: float) -> float:\n    return x\n\ndef legacy_fee() -> float:\n    return 5.0\n";
    let docs_old = "# Pricing Notes\nOld copy\n";
    let removed_old = "def removed_fn() -> int:\n    return 1\n";

    let graph = index_files(
        root,
        &[
            ("src/pricing.py", Language::Python, pricing_old),
            ("src/removed.py", Language::Python, removed_old),
        ],
    );
    fs::write(root.join("README.md"), docs_old).unwrap();

    let diff = "\
diff --git a/src/pricing.py b/src/pricing.py
--- a/src/pricing.py
+++ b/src/pricing.py
@@ -1,5 +1,6 @@
-def base_price(x: float) -> float:
-    return x
+def base_price(x: float, tax: float = 0.0) -> float:
+    return x + tax
+
+def apply_discount(price: float, pct: float) -> float:
+    return price * (1.0 - pct)
-
-def legacy_fee() -> float:
-    return 5.0
diff --git a/src/new_helper.py b/src/new_helper.py
new file mode 100644
--- /dev/null
+++ b/src/new_helper.py
@@ -0,0 +1,2 @@
+def round_cents(val: float) -> float:
+    return round(val, 2)
diff --git a/src/removed.py b/src/removed.py
deleted file mode 100644
--- a/src/removed.py
+++ /dev/null
@@ -1,2 +0,0 @@
-def removed_fn() -> int:
-    return 1
diff --git a/README.md b/README.md
--- a/README.md
+++ b/README.md
@@ -1,2 +1,2 @@
 # Pricing Notes
-Old copy
+Updated copy
Binary files a/logo.png and b/logo.png differ
";

    let summaries = summarize_diff_changes(root, &graph, diff, false);
    assert_eq!(summaries.len(), 5);

    let pricing = summaries
        .iter()
        .find(|s| s.path == "src/pricing.py")
        .unwrap();
    assert!(pricing.added_symbols.iter().any(|s| s == "apply_discount"));
    assert!(pricing.modified_symbols.iter().any(|s| s == "base_price"));
    assert!(pricing.removed_symbols.iter().any(|s| s == "legacy_fee"));
    assert!(pricing.lines_added >= 4);

    let new_file = summaries
        .iter()
        .find(|s| s.path == "src/new_helper.py")
        .unwrap();
    assert_eq!(new_file.status, "added");
    assert!(new_file.added_symbols.iter().any(|s| s == "round_cents"));

    let deleted = summaries
        .iter()
        .find(|s| s.path == "src/removed.py")
        .unwrap();
    assert_eq!(deleted.status, "removed");
    assert!(deleted.lines_removed >= 2);

    let readme = summaries.iter().find(|s| s.path == "README.md").unwrap();
    assert!(!readme.headline.is_empty());

    let bin = summaries.iter().find(|s| s.path == "logo.png").unwrap();
    assert!(bin.headline.to_ascii_lowercase().contains("binary"));
}

#[test]
fn test_propose_steps_handles_vague_goal_and_skips_protected_files() {
    let dir = TempDir::new("propose");
    let root = dir.path();
    fs::write(root.join("pyproject.toml"), "[project]\nname='shop'\n").unwrap();

    let graph = index_files(
        root,
        &[
            (
                "src/auth.py",
                Language::Python,
                "def login(user: str) -> bool:\n    return bool(user)\n",
            ),
            (
                "src/pricing.py",
                Language::Python,
                "def calculate_discount(price: float) -> float:\n    return price * 0.9\n",
            ),
            (
                "src/orders.py",
                Language::Python,
                "def submit_order() -> bool:\n    return True\n",
            ),
        ],
    );

    let vision = sample_vision(vec![StructuralRule::ProtectedPath("src/auth.py".into())]);
    let steps = propose_steps_from_goal(
        root,
        &graph,
        &vision,
        "add discount calculation to pricing without breaking auth",
    );

    assert!(!steps.is_empty());
    let first = &steps[0];
    assert!(
        first.allowed_files.iter().any(|f| f == "src/pricing.py"),
        "expected src/pricing.py in allowed_files: {:?}",
        first.allowed_files
    );
    assert!(
        !first.allowed_files.iter().any(|f| f == "src/auth.py"),
        "protected src/auth.py must never be allowed"
    );
    assert!(first.forbidden_files.iter().any(|f| f == "src/auth.py"));
    assert_eq!(first.verify_cmd.as_deref(), Some("pytest"));
    assert!(!first.rationale.trim().is_empty());

    // Vague goal with zero filename matches still returns a sensible non-empty fallback step
    let fallback = propose_steps_from_goal(root, &graph, &vision, "clean things up");
    assert!(!fallback.is_empty());
    assert!(!fallback[0].allowed_files.is_empty());
    assert!(!fallback[0].allowed_files.iter().any(|f| f == "src/auth.py"));
}

#[test]
fn test_humanize_gate_verdict_produces_four_plain_checks() {
    let step = sample_step();

    let clean_verdict = GateVerdict {
        passed: true,
        blocking_reasons: vec![],
        warnings: vec![],
        touched_files: vec![PosixPath::new("src/pricing.py")],
        verify_exit_code: Some(0),
        verify_output_tail: "4 passed".into(),
        remediation_advice: String::new(),
    };
    let clean_checks = humanize_gate_verdict(&clean_verdict, &step);
    assert_eq!(clean_checks.len(), 4);
    assert!(clean_checks.iter().all(|c| c.passed));

    let blocked_verdict = GateVerdict {
        passed: false,
        blocking_reasons: vec![
            "Out-of-scope edit in 'src/other.py': not covered by allowed_files".into(),
            "Protected path violation: 'src/auth.py' matches rule".into(),
            "Verification command failed with exit code 1".into(),
        ],
        warnings: vec![],
        touched_files: vec![
            PosixPath::new("src/other.py"),
            PosixPath::new("src/auth.py"),
        ],
        verify_exit_code: Some(1),
        verify_output_tail: "AssertionError".into(),
        remediation_advice: "Revert unauthorized edits".into(),
    };
    let blocked_checks = humanize_gate_verdict(&blocked_verdict, &step);
    assert_eq!(blocked_checks.len(), 4);
    assert!(
        !blocked_checks
            .iter()
            .find(|c| c.id == "scope")
            .unwrap()
            .passed
    );
    assert!(
        !blocked_checks
            .iter()
            .find(|c| c.id == "rules")
            .unwrap()
            .passed
    );
    assert!(
        blocked_checks
            .iter()
            .find(|c| c.id == "dependencies")
            .unwrap()
            .passed
    );
    assert!(
        !blocked_checks
            .iter()
            .find(|c| c.id == "tests")
            .unwrap()
            .passed
    );
}

#[test]
fn test_dogfood_ultron_live_graph_truth_and_health() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let graph = ultron_parser::build_repo_graph(repo_root).unwrap();
    let vision = ultron_core::VisionDoc::empty();
    let overview = summarize_codebase(&graph, &vision);

    let gate_card = overview
        .files
        .iter()
        .find(|f| f.path == "crates/ultron-harness/src/gate.rs")
        .expect("gate.rs must exist in overview");
    assert!(
        gate_card.caller_count > 0,
        "gate.rs must report real callers, got 0"
    );
    assert!(
        !gate_card.dependencies.is_empty(),
        "gate.rs must report real internal dependencies, got 0"
    );

    let cycles = ultron_core::detect_cycles(&graph);
    assert!(
        cycles.is_empty(),
        "dogfooding ultron-live must have zero circular dependencies, got: {cycles:?}"
    );

    assert!(
        overview.files.windows(2).all(|w| w[0].path <= w[1].path),
        "overview.files must be deterministically sorted"
    );
    assert!(
        overview.health_score < 100.0,
        "health_score should reflect real complexity warnings instead of 100%, got {}",
        overview.health_score
    );
}

#[test]
fn test_humanize_gate_verdict_never_false_green_and_classifies_rules() {
    let step = sample_step();

    // Unlocked/dirty vision must fail `rules`, never `scope`, even if reason mentions `.ultron/vision.md`.
    let unlocked = GateVerdict {
        passed: false,
        blocking_reasons: vec![
            "Vision is unlocked; lock .ultron/vision.md before executing or gating steps.".into(),
        ],
        warnings: vec![],
        touched_files: vec![PosixPath::new("src/pricing.py")],
        verify_exit_code: None,
        verify_output_tail: String::new(),
        remediation_advice: String::new(),
    };
    let unlocked_checks = humanize_gate_verdict(&unlocked, &step);
    assert_eq!(unlocked_checks.len(), 4);
    assert!(
        unlocked_checks
            .iter()
            .find(|c| c.id == "scope")
            .unwrap()
            .passed
    );
    assert!(
        !unlocked_checks
            .iter()
            .find(|c| c.id == "rules")
            .unwrap()
            .passed
    );

    // Space-formatted ForbidImport & MaxComplexity rules must fail `rules`.
    let rule_block = GateVerdict {
        passed: false,
        blocking_reasons: vec![
            "Max complexity limit exceeded in 'src/pricing.py::calc': cyclomatic complexity 25 > max 10.".into(),
            "Forbidden import rule (ui/** -> db/**) violated: 'ui/view.py' imports 'db/repo.py'.".into(),
        ],
        warnings: vec![],
        touched_files: vec![],
        verify_exit_code: None,
        verify_output_tail: String::new(),
        remediation_advice: String::new(),
    };
    let rule_checks = humanize_gate_verdict(&rule_block, &step);
    assert_eq!(rule_checks.len(), 4);
    assert!(!rule_checks.iter().find(|c| c.id == "rules").unwrap().passed);

    // Strict heuristic blocks (OverAbstracted, breaking signatures, phantom imports, empty catch) must add failing `quality` check.
    let strict_block = GateVerdict {
        passed: false,
        blocking_reasons: vec![
            "Over-abstracted diff: added single-use PaymentTrait and passthrough wrapper".into(),
            "Breaking public signature: 'quote_order' in 'src/pricing.py' changed".into(),
        ],
        warnings: vec![],
        touched_files: vec![PosixPath::new("src/pricing.py")],
        verify_exit_code: Some(0),
        verify_output_tail: "ok".into(),
        remediation_advice: String::new(),
    };
    let strict_checks = humanize_gate_verdict(&strict_block, &step);
    assert_eq!(strict_checks.len(), 5);
    let q = strict_checks.iter().find(|c| c.id == "quality").unwrap();
    assert!(!q.passed);
    assert!(q.detail.contains("Over-abstracted diff"));

    // Fallback: `!passed` with empty `blocking_reasons` still emits failing `quality` check.
    let empty_fail = GateVerdict {
        passed: false,
        blocking_reasons: vec![],
        warnings: vec![],
        touched_files: vec![],
        verify_exit_code: None,
        verify_output_tail: String::new(),
        remediation_advice: String::new(),
    };
    let empty_checks = humanize_gate_verdict(&empty_fail, &step);
    assert!(empty_checks.iter().any(|c| !c.passed));

    // Unexecuted verification (verify_exit_code: None) must NEVER produce green tests passed!
    let unverified = GateVerdict {
        passed: true,
        blocking_reasons: vec![],
        warnings: vec![],
        touched_files: vec![PosixPath::new("src/pricing.py")],
        verify_exit_code: None,
        verify_output_tail: String::new(),
        remediation_advice: String::new(),
    };
    let unverified_checks = humanize_gate_verdict(&unverified, &step);
    let tests_chk = unverified_checks.iter().find(|c| c.id == "tests").unwrap();
    assert!(!tests_chk.passed);
    assert_eq!(tests_chk.status, "not_run");
    assert!(!tests_chk.detail.starts_with("Verified with"));

    let mut no_cmd_step = sample_step();
    no_cmd_step.verify_cmd = None;
    let no_cmd_checks = humanize_gate_verdict(&unverified, &no_cmd_step);
    let no_cmd_tests = no_cmd_checks.iter().find(|c| c.id == "tests").unwrap();
    assert!(!no_cmd_tests.passed);
    assert_eq!(no_cmd_tests.status, "not_run");

    // Scope violation on a filename containing "cycle" (lifecycle.rs) must ONLY fail `scope`.
    let lifecycle_block = GateVerdict {
        passed: false,
        blocking_reasons: vec![
            "File 'crates/ultron-cli/src/commands/lifecycle.rs' is outside step allowed_files."
                .into(),
        ],
        warnings: vec![],
        touched_files: vec![PosixPath::new(
            "crates/ultron-cli/src/commands/lifecycle.rs",
        )],
        verify_exit_code: None,
        verify_output_tail: String::new(),
        remediation_advice: String::new(),
    };
    let lc_checks = humanize_gate_verdict(&lifecycle_block, &step);
    assert!(!lc_checks.iter().find(|c| c.id == "scope").unwrap().passed);
    assert!(
        lc_checks
            .iter()
            .find(|c| c.id == "dependencies")
            .unwrap()
            .passed
    );
    assert!(lc_checks.iter().find(|c| c.id == "rules").unwrap().passed);
    assert_eq!(
        lc_checks.iter().find(|c| c.id == "tests").unwrap().status,
        "not_run"
    );
}

#[test]
fn test_propose_steps_prioritizes_explicit_file_path_over_alphabetical_area() {
    let temp = TempDir::new("explicit-path");
    let root = temp.path();
    let graph = index_files(
        root,
        &[
            (
                "crates/a-core/src/models/harness.rs",
                Language::Rust,
                "pub fn harness_core() {}\n",
            ),
            (
                "crates/z-harness/src/human.rs",
                Language::Rust,
                "pub fn check_human() {}\n",
            ),
        ],
    );
    let vision = VisionDoc::empty();

    let proposals = propose_steps_with_focus(
        root,
        &graph,
        &vision,
        "Inspect crates/z-harness/src/human.rs",
        &[],
    );
    assert!(!proposals.is_empty());
    assert!(
        proposals[0]
            .allowed_files
            .contains(&"crates/z-harness/src/human.rs".to_string()),
        "expected explicit file path first, got {:?}",
        proposals[0].allowed_files
    );
    assert!(
        !proposals[0]
            .allowed_files
            .contains(&"crates/a-core/src/models/harness.rs".to_string()),
        "alphabetical core area must not displace explicit target path"
    );
}
