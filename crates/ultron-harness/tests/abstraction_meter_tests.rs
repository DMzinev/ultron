use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use ultron_core::{PlanStep, StructuralRule, SystemGraph, VisionDoc};
use ultron_harness::{
    analyze_diff_abstraction, evaluate_diff_gate, evaluate_goal_grounding, humanize_gate_verdict,
    sync_inbox_docs, AbstractionLevel, GateOptions, GroundingLevel,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ultron-abs-{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn build_sample_repo(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new("repo");
    let root = dir.path.as_path();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    for (rel, body) in files {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
    }
    dir
}

fn locked_vision(protected: &[&str]) -> VisionDoc {
    let mut v = VisionDoc::empty();
    v.summary = "Keep code tight and concrete.".into();
    v.locked = true;
    v.rules = protected
        .iter()
        .map(|p| StructuralRule::ProtectedPath((*p).to_string()))
        .collect();
    v
}

#[test]
fn test_goal_grounding_edge_and_boundary_cases() {
    let dir = build_sample_repo(&[
        (
            "src/pricing.rs",
            "pub fn apply_discount(total: f64) -> f64 { total * 0.9 }\n",
        ),
        ("src/auth.rs", "pub fn verify_token() -> bool { true }\n"),
    ]);
    let root = &dir.path;
    fs::create_dir_all(root.join(".ultron/inbox")).unwrap();
    fs::write(
        root.join(".ultron/inbox/billing.md"),
        "# Billing Spec\n\n## Discount Rules\nApply percentage discounts in pricing.\n",
    )
    .unwrap();
    sync_inbox_docs(root).unwrap();

    let graph = ultron_parser::build_repo_graph(root).unwrap();
    let vision = locked_vision(&["src/auth.rs"]);

    // 1. Empty goal -> TooAbstract
    let empty_rep = evaluate_goal_grounding(root, &graph, &vision, "   ", &[], &[], None);
    assert_eq!(empty_rep.level, GroundingLevel::TooAbstract);
    assert_eq!(empty_rep.score, 0);

    // 2. Empty graph + unanchored vague goal -> TooAbstract
    let empty_graph = SystemGraph::new();
    let empty_graph_rep = evaluate_goal_grounding(
        root,
        &empty_graph,
        &vision,
        "refactor everything cleanly",
        &[],
        &[],
        None,
    );
    assert_eq!(empty_graph_rep.level, GroundingLevel::TooAbstract);

    // 3. Catch-all wildcard glob without explicit verify -> NeedsFocus/TooAbstract (never Concrete!)
    let wild_rep = evaluate_goal_grounding(
        root,
        &graph,
        &vision,
        "improve things",
        &[],
        &["**/*".to_string()],
        None,
    );
    assert_ne!(wild_rep.level, GroundingLevel::Concrete);

    // 4. Protected overlap on allowed_files -> NeedsFocus (never Concrete)
    let prot_rep = evaluate_goal_grounding(
        root,
        &graph,
        &vision,
        "update auth verify_token",
        &[],
        &["src/auth.rs".to_string()],
        Some("cargo test"),
    );
    assert_eq!(prot_rep.level, GroundingLevel::NeedsFocus);

    // 5. Concrete file pinned + doc match + verify command -> Concrete
    let concrete = evaluate_goal_grounding(
        root,
        &graph,
        &vision,
        "update apply_discount in billing pricing",
        &["src/pricing.rs".to_string()],
        &["src/pricing.rs".to_string()],
        None,
    );
    assert_eq!(concrete.level, GroundingLevel::Concrete);
    assert!(concrete.score >= 70);
    assert!(concrete
        .matched_symbols
        .iter()
        .any(|s| s == "apply_discount"));
    assert!(!concrete.matched_docs.is_empty());
}

#[test]
fn test_abstraction_meter_clean_vs_over_abstracted_boundaries_and_sprawl() {
    let dir = build_sample_repo(&[("src/pricing.rs", "pub fn base_price() -> i32 { 100 }\n")]);
    let root = &dir.path;
    let graph = ultron_parser::build_repo_graph(root).unwrap();

    // 1. Empty / whitespace diff -> Tight
    let empty_rep = analyze_diff_abstraction(root, &graph, "   \n", false);
    assert_eq!(empty_rep.level, AbstractionLevel::Tight);
    assert_eq!(empty_rep.new_files_count, 0);

    // 2. Clean short concrete helper + normal multi-method Python domain class -> NOT false positive
    let clean_diff = "\
--- a/src/pricing.rs
+++ b/src/pricing.rs
@@ -1 +1,2 @@
 pub fn base_price() -> i32 { 100 }
+pub fn bonus() -> i32 { 7 }
--- /dev/null
+++ b/src/service.py
@@ -0,0 +1,14 @@
+class InvoiceService:
+    def subtotal(self, amount):
+        return amount * 1.0
+
+    def tax(self, amount):
+        return amount * 0.2
+
+    def total(self, amount):
+        sub = self.subtotal(amount)
+        t = self.tax(amount)
+        return sub + t
";
    let clean_rep = analyze_diff_abstraction(root, &graph, clean_diff, false);
    assert_eq!(
        clean_rep.level,
        AbstractionLevel::Tight,
        "findings: {:?}",
        clean_rep.findings
    );
    assert_eq!(clean_rep.single_use_abstractions, 0);
    assert_eq!(clean_rep.passthrough_wrappers, 0);

    // 3. Single-use trait + passthrough wrapper -> OverAbstracted with flatten_prompt
    let over_diff = "\
--- a/src/pricing.rs
+++ b/src/pricing.rs
@@ -1 +1,15 @@
 pub fn base_price() -> i32 { 100 }
+pub trait DiscountStrategy {
+    fn compute(&self, v: i32) -> i32;
+}
+pub struct FlatStrategy;
+impl DiscountStrategy for FlatStrategy {
+    fn compute(&self, v: i32) -> i32 { v - 5 }
+}
+pub fn run_discount(s: &FlatStrategy, v: i32) -> i32 {
+    s.compute(v)
+}
";
    let over_rep = analyze_diff_abstraction(root, &graph, over_diff, false);
    assert_eq!(over_rep.level, AbstractionLevel::OverAbstracted);
    assert_eq!(over_rep.single_use_abstractions, 1);
    assert_eq!(over_rep.passthrough_wrappers, 1);
    assert!(over_rep
        .flatten_prompt
        .as_deref()
        .is_some_and(|p| p.contains("DiscountStrategy")));

    // 4. Trait used TWICE in external sites -> boundary <= 1 vs 2 (NOT single-use!)
    let multi_use_diff = "\
--- a/src/pricing.rs
+++ b/src/pricing.rs
@@ -1 +1,12 @@
 pub fn base_price() -> i32 { 100 }
+pub trait PriceRule {
+    fn calc(&self, v: i32) -> i32;
+}
+pub struct RuleA;
+impl PriceRule for RuleA {
+    fn calc(&self, v: i32) -> i32 { v + 1 }
+}
+pub struct RuleB;
+impl PriceRule for RuleB {
+    fn calc(&self, v: i32) -> i32 { v + 2 }
+}
";
    let multi_rep = analyze_diff_abstraction(root, &graph, multi_use_diff, false);
    assert_eq!(multi_rep.single_use_abstractions, 0);
    assert_eq!(multi_rep.level, AbstractionLevel::Tight);

    // 5. File sprawl: 3 tiny non-test files (<35 lines avg) -> OverAbstracted, vs 3 test files -> Tight
    let sprawl_diff = "\
--- /dev/null
+++ b/src/a.rs
@@ -0,0 +1,2 @@
+pub fn a() -> i32 { 1 }
--- /dev/null
+++ b/src/b.rs
@@ -0,0 +1,2 @@
+pub fn b() -> i32 { 2 }
--- /dev/null
+++ b/src/c.rs
@@ -0,0 +1,2 @@
+pub fn c() -> i32 { 3 }
";
    let sprawl_rep = analyze_diff_abstraction(root, &graph, sprawl_diff, false);
    assert_eq!(sprawl_rep.new_files_count, 3);
    assert_eq!(sprawl_rep.level, AbstractionLevel::OverAbstracted);

    let test_files_diff = "\
--- /dev/null
+++ b/tests/a_test.rs
@@ -0,0 +1,2 @@
+fn test_a() {}
--- /dev/null
+++ b/tests/b_test.rs
@@ -0,0 +1,2 @@
+fn test_b() {}
--- /dev/null
+++ b/tests/c_test.rs
@@ -0,0 +1,2 @@
+fn test_c() {}
";
    let test_only_rep = analyze_diff_abstraction(root, &graph, test_files_diff, false);
    assert_eq!(test_only_rep.new_files_count, 0);
    assert_eq!(test_only_rep.level, AbstractionLevel::Tight);

    // 6. Probe 4c: Idiomatic TypeScript TypeAlias Props & 3 small Rust new/default/as_str delegates -> Tight
    let idiomatic_diff = "\
--- /dev/null
+++ b/src/card.ts
@@ -0,0 +1,4 @@
+export type CardProps = {
+  title: string;
+  count: number;
+};
--- /dev/null
+++ b/src/dto.rs
@@ -0,0 +1,12 @@
+pub struct Badge(String);
+impl Badge {
+    pub fn new(s: &str) -> Self { Self(s.into()) }
+    pub fn as_str(&self) -> &str { self.0.as_str() }
+    pub fn default() -> Self { Self::new(\"ok\") }
+}
";
    let idiomatic_rep = analyze_diff_abstraction(root, &graph, idiomatic_diff, false);
    assert_eq!(
        idiomatic_rep.level,
        AbstractionLevel::Tight,
        "idiomatic TS type / Rust new+default+as_str should stay Tight, got: {:?}",
        idiomatic_rep.findings
    );
    assert_eq!(idiomatic_rep.single_use_abstractions, 0);
    assert_eq!(idiomatic_rep.passthrough_wrappers, 0);
}

#[test]
fn test_direct_mode_head_abstraction_and_strict_gate_enforcement() {
    let dir = TempDir::new("direct-abs");
    let root = dir.path.as_path();
    git(root, &["init"]);
    git(root, &["config", "user.name", "Ultron Test"]);
    git(root, &["config", "user.email", "test@example.com"]);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub fn core_val() -> i32 {\n    1\n}\n",
    )
    .unwrap();
    git(root, &["add", "src/lib.rs"]);
    git(root, &["commit", "-m", "init"]);

    // Edit disk directly (Direct mode!) with over-abstracted trait + wrapper, and refresh graph BEFORE gating!
    fs::write(
        root.join("src/lib.rs"),
        "pub fn core_val() -> i32 {\n    1\n}\npub trait OneOff {\n    fn go(&self) -> i32;\n}\npub struct ImplOne;\nimpl OneOff for ImplOne {\n    fn go(&self) -> i32 { 2 }\n}\npub fn forward(x: &ImplOne) -> i32 {\n    x.go()\n}\n",
    )
    .unwrap();

    // Graph ALREADY contains post-edit symbols & files (just like MCP/Web before gate!)
    let refreshed_graph = ultron_parser::build_repo_graph(root).unwrap();
    let diff = ultron_harness::WorktreeManager::capture_worktree_diff(root).unwrap();
    let vision = locked_vision(&[]);
    let mut step = PlanStep::ad_hoc(vec!["src/lib.rs".into()], 0);
    step.verify_cmd = None;

    // Non-strict warns and passes
    let warn_verdict = evaluate_diff_gate(
        root,
        &refreshed_graph,
        &vision,
        &step,
        &diff,
        &GateOptions {
            strict_heuristics: false,
            run_verify_cmd: false,
            verify_timeout_secs: 15,
            diff_already_applied: true,
        },
    )
    .unwrap();
    assert!(warn_verdict.passed);
    assert!(
        warn_verdict
            .warnings
            .iter()
            .any(|w| w.contains("Over-abstracted diff")),
        "expected Over-abstracted warning, got: {:?}",
        warn_verdict.warnings
    );

    // Strict mode blocks and surfaces failing `quality` check in humanize_gate_verdict
    let strict_verdict = evaluate_diff_gate(
        root,
        &refreshed_graph,
        &vision,
        &step,
        &diff,
        &GateOptions {
            strict_heuristics: true,
            run_verify_cmd: false,
            verify_timeout_secs: 15,
            diff_already_applied: true,
        },
    )
    .unwrap();
    assert!(!strict_verdict.passed);
    let checks = humanize_gate_verdict(&strict_verdict, &step);
    let q = checks
        .iter()
        .find(|c| c.id == "quality")
        .expect("expected 5th quality check");
    assert!(!q.passed);
}
