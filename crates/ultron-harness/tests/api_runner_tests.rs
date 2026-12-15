use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use ultron_core::{
    ExecutionMode, Language, PlanStep, PosixPath, StepStatus, SystemGraph, VisionDoc,
};
use ultron_harness::{
    compile_surgical_context, execute_api_runner, ApiRunnerConfig, ApiSectionConfig, HarnessConfig,
    HarnessError, RunnerRequest,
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
            "ultron-harness-api-{prefix}-{}-{id}",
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

#[derive(Debug, Clone)]
struct RecordedHttpRequest {
    request_line: String,
    authorization: Option<String>,
    body: String,
}

async fn read_http_request(stream: &mut TcpStream) -> RecordedHttpRequest {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];

    let header_end = loop {
        let n = stream.read(&mut tmp).await.unwrap();
        assert!(n > 0, "unexpected EOF reading HTTP request headers");
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };

    let headers_raw = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = headers_raw.split("\r\n");
    let request_line = lines.next().unwrap_or_default().to_string();
    let mut content_length = 0usize;
    let mut authorization = None;

    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = val.trim().parse::<usize>().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("authorization") {
                authorization = Some(val.trim().to_string());
            }
        }
    }

    let body_start = header_end + 4;
    while buf.len() < body_start + content_length {
        let n = stream.read(&mut tmp).await.unwrap();
        assert!(n > 0, "unexpected EOF reading HTTP request body");
        buf.extend_from_slice(&tmp[..n]);
    }

    let body = String::from_utf8_lossy(&buf[body_start..body_start + content_length]).to_string();
    RecordedHttpRequest {
        request_line,
        authorization,
        body,
    }
}

async fn write_openai_json_response(stream: &mut TcpStream, content: &str) {
    let json_body = serde_json::json!({
        "id": "chatcmpl-mock",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": content
            },
            "finish_reason": "stop"
        }]
    })
    .to_string();

    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        json_body.len(),
        json_body
    );
    stream.write_all(resp.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
}

fn setup_workspace() -> (TempDir, SystemGraph, VisionDoc, PlanStep) {
    let dir = TempDir::new("worktree");
    let root = dir.path();

    let allowed_src = "pub fn allowed() -> i32 {\n    1\n}\n";
    let forbidden_src = "pub fn secret() -> i32 {\n    1\n}\n";

    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/allowed.rs"), allowed_src).unwrap();
    fs::write(root.join("src/forbidden.rs"), forbidden_src).unwrap();

    let mut graph = SystemGraph::new();
    for (rel, src) in [
        ("src/allowed.rs", allowed_src),
        ("src/forbidden.rs", forbidden_src),
    ] {
        let path = PosixPath::new(rel);
        let extracted = parse_source(&path, src, Language::Rust).unwrap();
        graph.add_file(extracted.record);
        graph.add_symbols(path, extracted.symbols);
        for edge in extracted.edges {
            graph.add_edge(edge);
        }
    }
    CrossFileResolver::resolve_graph(&mut graph);

    let vision = VisionDoc {
        summary: "Strict scoped edits only.".into(),
        goals: vec!["Zero out-of-scope writes".into()],
        non_goals: vec![],
        decisions: vec![],
        rules: vec![],
        locked: true,
        dirty: false,
        content_hash: "abc123".into(),
    };

    let step = PlanStep {
        id: "step-1".into(),
        seq: 1,
        title: "Update allowed()".into(),
        intent: "Return 42 from allowed()".into(),
        allowed_files: vec!["src/allowed.rs".into()],
        forbidden_files: vec![],
        acceptance_criteria: vec!["allowed() returns 42".into()],
        verify_cmd: None,
        token_budget: 1500,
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
    };

    (dir, graph, vision, step)
}

#[tokio::test]
async fn test_api_runner_rejects_bad_diff_before_disk_write_and_retries_cleanly() {
    let (dir, graph, vision, step) = setup_workspace();
    let wt_path = dir.path().to_path_buf();
    let packet = compile_surgical_context(&wt_path, &graph, &vision, &step).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let recorded = Arc::new(Mutex::new(Vec::<RecordedHttpRequest>::new()));
    let recorded_srv = Arc::clone(&recorded);
    let wt_srv = wt_path.clone();

    let server_task = tokio::spawn(async move {
        // Attempt 1: out-of-scope diff touching src/forbidden.rs
        let (mut stream1, _) = listener.accept().await.unwrap();
        let req1 = read_http_request(&mut stream1).await;
        recorded_srv.lock().unwrap().push(req1);

        let bad_diff = "```diff\n--- a/src/forbidden.rs\n+++ b/src/forbidden.rs\n@@ -1,3 +1,3 @@\n pub fn secret() -> i32 {\n-    1\n+    999\n }\n```";
        write_openai_json_response(&mut stream1, bad_diff).await;

        // Attempt 2: arrives only after Attempt 1 failed pre-write gate!
        // Verify neither file on disk was modified after Attempt 1.
        let (mut stream2, _) = listener.accept().await.unwrap();
        assert_eq!(
            fs::read_to_string(wt_srv.join("src/forbidden.rs")).unwrap(),
            "pub fn secret() -> i32 {\n    1\n}\n",
            "src/forbidden.rs must NOT be written to disk when pre-write gate rejects Attempt 1"
        );
        assert_eq!(
            fs::read_to_string(wt_srv.join("src/allowed.rs")).unwrap(),
            "pub fn allowed() -> i32 {\n    1\n}\n",
            "src/allowed.rs must NOT be written to disk after rejected Attempt 1"
        );

        let req2 = read_http_request(&mut stream2).await;
        recorded_srv.lock().unwrap().push(req2);

        let good_diff = "```diff\n--- a/src/allowed.rs\n+++ b/src/allowed.rs\n@@ -1,3 +1,3 @@\n pub fn allowed() -> i32 {\n-    1\n+    42\n }\n```";
        write_openai_json_response(&mut stream2, good_diff).await;
    });

    let cfg = HarnessConfig {
        api: Some(ApiSectionConfig {
            api_base: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".into()),
            model: Some("test-model".into()),
            max_retries: Some(1),
        }),
        ..HarnessConfig::default()
    };

    let req = RunnerRequest {
        runner: "api".into(),
        allow_auto_edit_flag: true,
        packet,
        worktree_path: wt_path.clone(),
        timeout_secs: 30,
    };

    let result = execute_api_runner(&req, &cfg, &graph, &vision, &step)
        .await
        .expect("Attempt 2 should pass pre-write gate and apply cleanly");
    server_task.await.unwrap();

    assert_eq!(result.attempts, 2);
    assert!(result.pre_write_verdict.passed);
    assert_eq!(result.applied_files, vec![PosixPath::new("src/allowed.rs")]);

    let allowed_after = fs::read_to_string(wt_path.join("src/allowed.rs")).unwrap();
    assert!(
        allowed_after.contains("42"),
        "expected patched src/allowed.rs on disk, got:\n{allowed_after}"
    );
    let forbidden_after = fs::read_to_string(wt_path.join("src/forbidden.rs")).unwrap();
    assert_eq!(
        forbidden_after, "pub fn secret() -> i32 {\n    1\n}\n",
        "src/forbidden.rs must remain untouched"
    );

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    assert!(reqs[0]
        .request_line
        .starts_with("POST /v1/chat/completions "));
    assert_eq!(reqs[0].authorization.as_deref(), Some("Bearer test-key"));
    assert!(reqs[1]
        .request_line
        .starts_with("POST /v1/chat/completions "));
    assert!(
        reqs[1].body.contains("src/forbidden.rs") && reqs[1].body.contains("allowed_files"),
        "Attempt 2 request payload must include remediation feedback from Attempt 1:\n{}",
        reqs[1].body
    );
}

#[tokio::test]
async fn test_api_runner_fails_cleanly_without_api_key() {
    let (dir, graph, vision, step) = setup_workspace();
    let wt_path = dir.path().to_path_buf();
    let packet = compile_surgical_context(&wt_path, &graph, &vision, &step).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let accepted_srv = Arc::clone(&accepted);

    let _server = tokio::spawn(async move {
        if listener.accept().await.is_ok() {
            accepted_srv.fetch_add(1, Ordering::SeqCst);
        }
    });

    let cfg = HarnessConfig {
        api: Some(ApiSectionConfig {
            api_base: Some(format!("http://{addr}/v1")),
            api_key: None,
            model: None,
            max_retries: Some(1),
        }),
        ..HarnessConfig::default()
    };

    let req = RunnerRequest {
        runner: "api".into(),
        allow_auto_edit_flag: true,
        packet,
        worktree_path: wt_path,
        timeout_secs: 10,
    };

    let err = execute_api_runner(&req, &cfg, &graph, &vision, &step)
        .await
        .expect_err("missing API key must fail loudly");

    assert!(
        matches!(err, HarnessError::RunnerFailed(_)),
        "expected RunnerFailed, got {err:?}"
    );
    let msg = err.to_string();
    assert!(
        msg.contains("ULTRON_API_KEY"),
        "error message must explicitly name ULTRON_API_KEY, got: {msg}"
    );
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        0,
        "must not make any network call when API key is missing"
    );
}

#[test]
fn test_api_runner_config_env_overrides_and_defaults() {
    let default_cfg = HarnessConfig::default();
    let from_env = ApiRunnerConfig::from_config_with_env(&default_cfg, |k| match k {
        "ULTRON_API_KEY" => Some("env-key".into()),
        _ => None,
    })
    .unwrap();
    assert_eq!(from_env.api_base, "https://api.openai.com/v1");
    assert_eq!(from_env.model, "gpt-4o-mini");
    assert_eq!(from_env.max_retries, 1);
    assert_eq!(from_env.api_key, "env-key");

    let cfg_with_section = HarnessConfig {
        api: Some(ApiSectionConfig {
            api_base: Some("http://localhost:8080/v1/".into()),
            api_key: Some("cfg-key".into()),
            model: Some("cfg-model".into()),
            max_retries: Some(2),
        }),
        ..HarnessConfig::default()
    };
    let overridden = ApiRunnerConfig::from_config_with_env(&cfg_with_section, |k| match k {
        "ULTRON_API_BASE" => Some("http://127.0.0.1:9999/v1/".into()),
        "ULTRON_API_KEY" => Some("override-key".into()),
        "ULTRON_MODEL" => Some("override-model".into()),
        _ => None,
    })
    .unwrap();
    assert_eq!(overridden.api_base, "http://127.0.0.1:9999/v1");
    assert_eq!(overridden.api_key, "override-key");
    assert_eq!(overridden.model, "override-model");
    assert_eq!(overridden.max_retries, 2);
}

#[tokio::test]
async fn test_api_runner_supports_new_and_deleted_files_and_rejects_traversal() {
    // 1. Path traversal diff is rejected before disk write and touches zero files.
    let (dir_trav, graph_trav, vision_trav, step_trav) = setup_workspace();
    let wt_trav = dir_trav.path().to_path_buf();
    let packet_trav =
        compile_surgical_context(&wt_trav, &graph_trav, &vision_trav, &step_trav).unwrap();

    let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr1 = listener1.local_addr().unwrap();
    let srv1 = tokio::spawn(async move {
        let (mut stream, _) = listener1.accept().await.unwrap();
        let _ = read_http_request(&mut stream).await;
        let trav_diff = "--- a/../escape.rs\n+++ b/../escape.rs\n@@ -0,0 +1,1 @@\n+bad\n";
        write_openai_json_response(&mut stream, trav_diff).await;
    });

    let cfg_trav = HarnessConfig {
        api: Some(ApiSectionConfig {
            api_base: Some(format!("http://{addr1}/v1")),
            api_key: Some("test-key".into()),
            model: Some("test-model".into()),
            max_retries: Some(0),
        }),
        ..HarnessConfig::default()
    };
    let err = execute_api_runner(
        &RunnerRequest {
            runner: "api".into(),
            allow_auto_edit_flag: true,
            packet: packet_trav,
            worktree_path: wt_trav.clone(),
            timeout_secs: 10,
        },
        &cfg_trav,
        &graph_trav,
        &vision_trav,
        &step_trav,
    )
    .await
    .expect_err("path traversal must be rejected");
    srv1.await.unwrap();
    assert!(matches!(err, HarnessError::RunnerFailed(_)));
    assert!(!wt_trav.parent().unwrap().join("escape.rs").exists());

    // 2. New file creation + deletion inside allowed_files succeeds cleanly.
    let (dir, graph, vision, mut step) = setup_workspace();
    step.allowed_files = vec!["src/allowed.rs".into(), "src/new_file.rs".into()];
    let wt_path = dir.path().to_path_buf();
    let packet = compile_surgical_context(&wt_path, &graph, &vision, &step).unwrap();

    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let srv2 = tokio::spawn(async move {
        let (mut stream, _) = listener2.accept().await.unwrap();
        let _ = read_http_request(&mut stream).await;
        let multi_diff = "\
--- a/src/allowed.rs
+++ /dev/null
@@ -1,3 +0,0 @@
-pub fn allowed() -> i32 {
-    1
-}
--- /dev/null
+++ b/src/new_file.rs
@@ -0,0 +1,3 @@
+pub fn created() -> i32 {
+    7
+}
";
        write_openai_json_response(&mut stream, multi_diff).await;
    });

    let cfg = HarnessConfig {
        api: Some(ApiSectionConfig {
            api_base: Some(format!("http://{addr2}/v1")),
            api_key: Some("test-key".into()),
            model: Some("test-model".into()),
            max_retries: Some(0),
        }),
        ..HarnessConfig::default()
    };

    let res = execute_api_runner(
        &RunnerRequest {
            runner: "api".into(),
            allow_auto_edit_flag: true,
            packet,
            worktree_path: wt_path.clone(),
            timeout_secs: 10,
        },
        &cfg,
        &graph,
        &vision,
        &step,
    )
    .await
    .expect("new + deleted file patch should succeed");
    srv2.await.unwrap();

    assert_eq!(res.attempts, 1);
    assert!(!wt_path.join("src/allowed.rs").exists());
    assert_eq!(
        fs::read_to_string(wt_path.join("src/new_file.rs")).unwrap(),
        "pub fn created() -> i32 {\n    7\n}\n"
    );
}

#[tokio::test]
async fn test_request_challenge_critique_ok_error_malformed_and_missing_key() {
    // 1. Missing API key fails cleanly
    let empty_cfg = ApiRunnerConfig {
        api_base: "http://127.0.0.1:9999/v1".into(),
        api_key: "   ".into(),
        model: "m".into(),
        max_retries: 0,
    };
    let err = ultron_harness::request_challenge_critique_with_config(
        &empty_cfg,
        5,
        "sys",
        "usr",
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("Missing API key"));

    // 2. 200 OK returns critique body
    let listener_ok = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_ok = listener_ok.local_addr().unwrap();
    let srv_ok = tokio::spawn(async move {
        let (mut stream, _) = listener_ok.accept().await.unwrap();
        let _ = read_http_request(&mut stream).await;
        write_openai_json_response(&mut stream, "Pin src/pricing.rs first before editing.").await;
    });
    let ok_cfg = ApiRunnerConfig {
        api_base: format!("http://{addr_ok}/v1"),
        api_key: "k".into(),
        model: "m".into(),
        max_retries: 0,
    };
    let reply = ultron_harness::request_challenge_critique_with_config(
        &ok_cfg,
        5,
        "sys",
        "usr",
    )
    .await
    .unwrap();
    srv_ok.await.unwrap();
    assert!(reply.contains("Pin src/pricing.rs first"));

    // 3. HTTP 500 error & malformed JSON return clean RunnerFailed
    let listener_500 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_500 = listener_500.local_addr().unwrap();
    let srv_500 = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        for resp_body in [
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfail",
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 9\r\nConnection: close\r\n\r\n{not_json",
        ] {
            let (mut stream, _) = listener_500.accept().await.unwrap();
            let _ = read_http_request(&mut stream).await;
            stream.write_all(resp_body.as_bytes()).await.unwrap();
        }
    });
    let bad_cfg = ApiRunnerConfig {
        api_base: format!("http://{addr_500}/v1"),
        api_key: "k".into(),
        model: "m".into(),
        max_retries: 0,
    };
    let err_500 = ultron_harness::request_challenge_critique_with_config(&bad_cfg, 5, "s", "u")
        .await
        .unwrap_err();
    assert!(err_500.to_string().contains("500"));
    let err_json = ultron_harness::request_challenge_critique_with_config(&bad_cfg, 5, "s", "u")
        .await
        .unwrap_err();
    assert!(err_json.to_string().contains("decode API JSON"));
    srv_500.await.unwrap();
}
