use ultron_core::{
    ExecutionMode, FileRecord, GateVerdict, Language, PlanStep, PosixPath, StepStatus, SystemGraph,
    VisionDoc,
};
use ultron_harness::{
    evaluate_goal_grounding, humanize_gate_verdict, translate_technical_result,
    translate_user_intent, AbstractionLevel, DiffAbstractionReport, FileChangeSummary,
    IntentClarity,
};

fn demo_graph(paths: &[(&str, Language)]) -> SystemGraph {
    let mut graph = SystemGraph::new();
    for (p, lang) in paths {
        let pos = PosixPath::new(p);
        graph.add_file(FileRecord::new(pos.clone(), *lang, 80, "abc".into()));
        graph.add_symbols(pos, Vec::new());
    }
    graph
}

fn demo_step() -> PlanStep {
    PlanStep {
        id: "step-1".into(),
        seq: 1,
        title: "Polish UI layout".into(),
        intent: "Improve button responsiveness".into(),
        status: StepStatus::Gated,
        execution_mode: ExecutionMode::Worktree,
        allowed_files: vec!["crates/web/frontend/app.js".into()],
        forbidden_files: vec!["Cargo.toml".into()],
        acceptance_criteria: vec![],
        verify_cmd: Some("cargo test".into()),
        token_budget: 0,
        worktree_branch: None,
        worktree_path: None,
        runner_pid: None,
        last_gate: None,
        agent_summary: None,
        human_feedback: None,
        created_at: String::new(),
        updated_at: String::new(),
        started_at: None,
    }
}

#[test]
fn test_translate_english_slang_maps_domains_and_files() {
    let root = std::path::Path::new(".");
    let graph = demo_graph(&[
        ("crates/web/frontend/app.js", Language::JavaScript),
        ("crates/web/frontend/style.css", Language::Unknown),
        ("crates/store/src/cockpit.rs", Language::Rust),
    ]);
    let vision = VisionDoc::empty();
    let goal = "the sidebar button feels laggy and looks ugly";
    let grounding = evaluate_goal_grounding(root, &graph, &vision, goal, &[], &[], None);

    let res = translate_user_intent(&graph, &vision, goal, &[], &grounding);
    assert_eq!(res.clarity, IntentClarity::Ready);
    assert!(res.domain_tags.contains(&"frontend-ui".to_string()));
    assert!(res.domain_tags.contains(&"performance".to_string()));
    assert!(!res.mapped_terms.is_empty());
    assert!(res
        .target_files
        .iter()
        .any(|f| f.contains("frontend/app.js") || f.contains("frontend/style.css")));
    assert!(res.clarifying_questions.is_empty());
}

#[test]
fn test_translate_bulgarian_slang_responds_in_bulgarian_and_resolves_targets() {
    let root = std::path::Path::new(".");
    let graph = demo_graph(&[
        ("crates/web/frontend/app.js", Language::JavaScript),
        ("crates/store/src/sqlite_db.rs", Language::Rust),
    ]);
    let vision = VisionDoc::empty();
    let goal = "бутона забива и базата не пази";
    let grounding = evaluate_goal_grounding(root, &graph, &vision, goal, &[], &[], None);

    let res = translate_user_intent(&graph, &vision, goal, &[], &grounding);
    assert_eq!(res.clarity, IntentClarity::Ready);
    assert!(res.domain_tags.contains(&"frontend-ui".to_string()));
    assert!(res.domain_tags.contains(&"storage".to_string()));
    assert!(res.plain_understanding.contains("Преведено към"));
    assert!(res
        .target_files
        .iter()
        .any(|f| f.contains("sqlite_db.rs") || f.contains("app.js")));
}

#[test]
fn test_translate_vague_prompt_requires_clarification_instead_of_guessing() {
    let root = std::path::Path::new(".");
    let graph = demo_graph(&[
        ("crates/core/src/lib.rs", Language::Rust),
        ("crates/cli/src/main.rs", Language::Rust),
    ]);
    let vision = VisionDoc::empty();
    let goal = "make it better somehow";
    let grounding = evaluate_goal_grounding(root, &graph, &vision, goal, &[], &[], None);

    let res = translate_user_intent(&graph, &vision, goal, &[], &grounding);
    assert_eq!(res.clarity, IntentClarity::NeedsClarification);
    assert!(res.target_files.is_empty());
    assert!(!res.clarifying_questions.is_empty());
}

#[test]
fn test_translate_technical_result_covers_pass_not_run_and_blocked_states() {
    let step = demo_step();
    let summary_items = vec![FileChangeSummary {
        path: "crates/web/frontend/app.js".into(),
        status: "modified".into(),
        lines_added: 6,
        lines_removed: 2,
        added_symbols: vec![],
        modified_symbols: vec!["renderThread".into()],
        removed_symbols: vec![],
        headline: "Updated renderThread".into(),
    }];

    // 1. Passed + tests ran
    let ok_verdict = GateVerdict {
        passed: true,
        blocking_reasons: vec![],
        warnings: vec![],
        touched_files: vec![PosixPath::new("crates/web/frontend/app.js")],
        verify_exit_code: Some(0),
        verify_output_tail: String::new(),
        remediation_advice: String::new(),
    };
    let ok_checks = humanize_gate_verdict(&ok_verdict, &step);
    let ok_human =
        translate_technical_result(&step, Some(&ok_verdict), &ok_checks, &summary_items, None);
    assert_eq!(ok_human.headline, "All checks passed");
    assert_eq!(ok_human.what_changed.len(), 1);
    assert!(ok_human.plain_issues.is_empty());

    // 2. Passed scope, tests not run yet
    let not_run_verdict = GateVerdict {
        passed: true,
        blocking_reasons: vec![],
        warnings: vec![],
        touched_files: vec![PosixPath::new("crates/web/frontend/app.js")],
        verify_exit_code: None,
        verify_output_tail: String::new(),
        remediation_advice: String::new(),
    };
    let nr_checks = humanize_gate_verdict(&not_run_verdict, &step);
    let nr_human = translate_technical_result(
        &step,
        Some(&not_run_verdict),
        &nr_checks,
        &summary_items,
        None,
    );
    assert!(nr_human.headline.contains("haven't run"));

    // 3. Blocked + over-abstracted warning
    let bad_verdict = GateVerdict {
        passed: false,
        blocking_reasons: vec!["Out-of-scope edit in 'Cargo.toml': outside allowed_files".into()],
        warnings: vec![],
        touched_files: vec![PosixPath::new("Cargo.toml")],
        verify_exit_code: Some(1),
        verify_output_tail: "failed".into(),
        remediation_advice: String::new(),
    };
    let bad_checks = humanize_gate_verdict(&bad_verdict, &step);
    let abs = DiffAbstractionReport {
        level: AbstractionLevel::OverAbstracted,
        label: "Over-Abstracted".into(),
        new_files_count: 1,
        net_lines_added: 30,
        single_use_abstractions: 2,
        passthrough_wrappers: 0,
        complexity_delta: 4,
        new_cycles: 0,
        findings: vec![],
        summary: "Adds speculative trait".into(),
        flatten_prompt: Some("Flatten trait".into()),
    };
    let bad_human = translate_technical_result(
        &step,
        Some(&bad_verdict),
        &bad_checks,
        &summary_items,
        Some(&abs),
    );
    assert!(bad_human.headline.contains("Blocked"));
    assert!(bad_human.plain_issues.len() >= 2);
}
