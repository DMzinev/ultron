use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use ultron_core::{Language, PosixPath, SymbolKind, SystemGraph};
use ultron_parser::{
    build_repo_graph, parse_source, refresh_graph_files, scan_supported_files, CrossFileResolver,
};

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("{}_{}_{}", prefix, std::process::id(), id));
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

#[test]
fn test_scanner_respects_gitignore_and_skips_ultron_dir() {
    let dir = TempDir::new("ultron_scan");
    let root = dir.path();

    fs::write(root.join(".gitignore"), "ignored_dir/\n*.gen.rs\n").unwrap();
    fs::create_dir_all(root.join("ignored_dir")).unwrap();
    fs::write(root.join("ignored_dir/skip.rs"), "pub fn skipped() {}").unwrap();

    fs::create_dir_all(root.join(".ultron/worktrees/s1")).unwrap();
    fs::write(
        root.join(".ultron/worktrees/s1/foo.rs"),
        "pub fn worktree() {}",
    )
    .unwrap();

    fs::create_dir_all(root.join("target/debug")).unwrap();
    fs::write(root.join("target/debug/out.rs"), "pub fn target_out() {}").unwrap();

    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/types.gen.rs"), "pub struct Gen;").unwrap();
    fs::write(root.join("src/app.rs"), "pub fn app() {}").unwrap();

    let files = scan_supported_files(root);
    assert_eq!(
        files,
        vec![(PosixPath::new("src/app.rs"), Language::Rust)],
        "scanner should only return src/app.rs, got {:?}",
        files
    );
}

#[test]
fn test_rust_extracts_pub_fn_and_impl_method_signatures() {
    let code = r#"
pub fn login(user: &str, retries: u32) -> bool {
    retries > 0 && !user.is_empty()
}

fn helper(x: i32) -> i32 {
    x + 1
}

pub struct Auth;

pub enum Role {
    Admin,
    User,
}

pub trait Verifier {
    fn check(&self) -> bool;
}

mod nested {
    pub fn inner_ping(id: u64) -> bool {
        id > 0
    }
}

impl Auth {
    pub async fn verify(&self, token: &str) -> Result<(), Error> {
        Ok(())
    }
}
"#;
    let res = parse_source(&PosixPath::new("src/auth.rs"), code, Language::Rust).unwrap();

    assert!(res
        .symbols
        .iter()
        .any(|s| s.name == "Role" && s.kind == SymbolKind::Enum && s.is_exported));
    assert!(res
        .symbols
        .iter()
        .any(|s| s.name == "Verifier" && s.kind == SymbolKind::Trait && s.is_exported));
    let inner = res
        .symbols
        .iter()
        .find(|s| s.name == "inner_ping")
        .expect("missing mod-nested inner_ping");
    assert!(inner.is_exported);
    assert_eq!(inner.signature.as_ref().unwrap().parameters.len(), 1);

    let login = res
        .symbols
        .iter()
        .find(|s| s.name == "login")
        .expect("missing login");
    assert_eq!(login.kind, SymbolKind::Function);
    assert!(login.is_exported);
    let login_sig = login.signature.as_ref().expect("login signature missing");
    assert!(login_sig.is_public);
    assert!(!login_sig.is_async);
    assert_eq!(login_sig.parameters.len(), 2);
    assert_eq!(login_sig.parameters[0].name, "user");
    assert_eq!(
        login_sig.parameters[0].type_annotation.as_deref(),
        Some("&str")
    );
    assert_eq!(login_sig.parameters[1].name, "retries");
    assert_eq!(
        login_sig.parameters[1].type_annotation.as_deref(),
        Some("u32")
    );
    assert_eq!(login_sig.return_type.as_deref(), Some("bool"));

    let helper = res
        .symbols
        .iter()
        .find(|s| s.name == "helper")
        .expect("missing helper");
    assert!(!helper.is_exported);
    let helper_sig = helper.signature.as_ref().expect("helper signature missing");
    assert!(!helper_sig.is_public);

    let verify = res
        .symbols
        .iter()
        .find(|s| s.name == "verify")
        .expect("missing impl method verify");
    assert_eq!(verify.kind, SymbolKind::Method);
    assert_eq!(verify.qualified_name.as_deref(), Some("Auth.verify"));
    assert!(verify.is_exported);
    let verify_sig = verify.signature.as_ref().expect("verify signature missing");
    assert!(verify_sig.is_public);
    assert!(verify_sig.is_async);
    assert_eq!(verify_sig.parameters.len(), 2);
    assert_eq!(verify_sig.return_type.as_deref(), Some("Result<(), Error>"));
}

#[test]
fn test_python_extracts_class_method_signatures() {
    let code = r#"
class Billing:
    def charge(self, amount: int, currency: str = "USD") -> bool:
        return amount > 0

    async def refund(self, tx_id: str, *tags: str) -> None:
        pass
"#;
    let res = parse_source(&PosixPath::new("billing.py"), code, Language::Python).unwrap();

    assert!(res
        .symbols
        .iter()
        .any(|s| s.name == "Billing" && s.kind == SymbolKind::Class));

    let charge = res
        .symbols
        .iter()
        .find(|s| s.name == "charge")
        .expect("missing charge");
    assert_eq!(charge.kind, SymbolKind::Method);
    assert_eq!(charge.qualified_name.as_deref(), Some("Billing.charge"));
    let sig = charge.signature.as_ref().expect("charge signature missing");
    assert_eq!(sig.min_args(), 2);
    assert_eq!(sig.max_args(), Some(3));
    assert_eq!(sig.return_type.as_deref(), Some("bool"));
    assert!(!sig.is_async);

    let refund = res
        .symbols
        .iter()
        .find(|s| s.name == "refund")
        .expect("missing refund");
    let refund_sig = refund.signature.as_ref().expect("refund signature missing");
    assert!(refund_sig.is_async);
    assert_eq!(refund_sig.min_args(), 2);
    assert_eq!(refund_sig.max_args(), None);
}

#[test]
fn test_ts_extracts_exported_fn_and_class_method_signatures() {
    let code = r#"
export async function fetchOrder(id: string): Promise<Order> {
    return {} as Order;
}

function internalHelper(x: number): number {
    return x;
}

export class Store {
    save(key: string, val: number): void {}
}
"#;
    let res = parse_source(&PosixPath::new("src/store.ts"), code, Language::TypeScript).unwrap();

    let fetch = res
        .symbols
        .iter()
        .find(|s| s.name == "fetchOrder")
        .expect("missing fetchOrder");
    assert!(fetch.is_exported);
    let fetch_sig = fetch.signature.as_ref().expect("fetchOrder signature");
    assert!(fetch_sig.is_async);
    assert!(fetch_sig.is_public);
    assert_eq!(fetch_sig.parameters.len(), 1);
    assert_eq!(fetch_sig.parameters[0].name, "id");
    assert_eq!(fetch_sig.return_type.as_deref(), Some("Promise<Order>"));

    let helper = res
        .symbols
        .iter()
        .find(|s| s.name == "internalHelper")
        .expect("missing internalHelper");
    assert!(!helper.is_exported);
    assert!(!helper.signature.as_ref().unwrap().is_public);

    let store = res
        .symbols
        .iter()
        .find(|s| s.name == "Store")
        .expect("missing Store");
    assert_eq!(store.kind, SymbolKind::Class);
    assert!(store.is_exported);

    let save = res
        .symbols
        .iter()
        .find(|s| s.name == "save")
        .expect("missing Store.save");
    assert_eq!(save.kind, SymbolKind::Method);
    assert_eq!(save.qualified_name.as_deref(), Some("Store.save"));
    let save_sig = save.signature.as_ref().expect("save signature");
    assert_eq!(save_sig.parameters.len(), 2);
    assert_eq!(save_sig.return_type.as_deref(), Some("void"));
}

#[test]
fn test_go_java_c_cpp_still_parse_cleanly() {
    let go = parse_source(
        &PosixPath::new("main.go"),
        "package main\nfunc Ping() int { return 1 }\n",
        Language::Go,
    )
    .unwrap();
    assert!(go.symbols.iter().any(|s| s.name == "Ping"));

    let java = parse_source(
        &PosixPath::new("App.java"),
        "public class App { public void run() {} }\n",
        Language::Java,
    )
    .unwrap();
    assert!(java.symbols.iter().any(|s| s.name == "App"));
    assert!(java.symbols.iter().any(|s| s.name == "run"));

    let c = parse_source(
        &PosixPath::new("calc.c"),
        "int add(int a, int b) { return a + b; }\n",
        Language::C,
    )
    .unwrap();
    assert!(c.symbols.iter().any(|s| s.name == "add"));

    let cpp = parse_source(
        &PosixPath::new("engine.cpp"),
        "class Engine { public: int id; };\nint init() { return 0; }\n",
        Language::Cpp,
    )
    .unwrap();
    assert!(cpp.symbols.iter().any(|s| s.name == "Engine"));
    assert!(cpp.symbols.iter().any(|s| s.name == "init"));
}

#[test]
fn test_refresh_graph_files_updates_without_duplicating_symbols() {
    let dir = TempDir::new("ultron_refresh");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
    fs::write(
        root.join("src/b.rs"),
        "use crate::a;\npub fn beta() -> i32 { a::alpha() }\n",
    )
    .unwrap();

    let mut graph = SystemGraph::new();
    for (rel, lang) in scan_supported_files(root) {
        let content = fs::read_to_string(root.join(rel.to_path_buf())).unwrap();
        let extracted = parse_source(&rel, &content, lang).unwrap();
        graph.add_file(extracted.record);
        graph.add_symbols(rel.clone(), extracted.symbols);
        for edge in extracted.edges {
            graph.add_edge(edge);
        }
    }
    CrossFileResolver::resolve_graph(&mut graph);

    let path_a = PosixPath::new("src/a.rs");
    let path_b = PosixPath::new("src/b.rs");
    assert_eq!(graph.symbols[&path_a].len(), 1);
    assert!(graph.immediate_callers(&path_a).contains(&path_b));

    // Modify src/a.rs and refresh twice to ensure idempotence and no duplication
    fs::write(
        root.join("src/a.rs"),
        "pub fn alpha_v2(n: i32) -> i32 { n }\n",
    )
    .unwrap();
    let updated = refresh_graph_files(root, &mut graph, std::slice::from_ref(&path_a)).unwrap();
    assert_eq!(updated, 1);
    let updated2 = refresh_graph_files(root, &mut graph, std::slice::from_ref(&path_a)).unwrap();
    assert_eq!(updated2, 1);

    let syms_a = &graph.symbols[&path_a];
    assert_eq!(
        syms_a.len(),
        1,
        "symbols should not duplicate: {:?}",
        syms_a
    );
    assert_eq!(syms_a[0].name, "alpha_v2");
    assert_eq!(syms_a[0].signature.as_ref().unwrap().parameters.len(), 1);

    // Refresh src/b.rs too and ensure edges don't multiply unboundedly
    refresh_graph_files(root, &mut graph, std::slice::from_ref(&path_b)).unwrap();
    let deps_b = graph.immediate_dependencies(&path_b);
    assert!(deps_b.contains(&path_a));

    // Delete src/a.rs and refresh -> cleaned out
    fs::remove_file(root.join("src/a.rs")).unwrap();
    refresh_graph_files(root, &mut graph, std::slice::from_ref(&path_a)).unwrap();
    assert!(!graph.symbols.contains_key(&path_a));
    assert!(!graph.files.contains_key(&path_a));
}

#[test]
fn test_rust_grouped_use_barrel_and_inline_test_mod_no_false_cycles() {
    let dir = TempDir::new("rust_resolver");
    let root = dir.path();
    fs::create_dir_all(root.join("src/sub")).unwrap();

    fs::write(
        root.join("src/lib.rs"),
        "pub mod alpha;\npub mod beta;\npub mod sub;\npub use alpha::core_fn;\npub use other_crate::ext_fn;\n",
    )
    .unwrap();
    fs::write(
        root.join("src/alpha.rs"),
        "use std::collections::{HashMap, HashSet};\npub fn core_fn() -> i32 { 1 }\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn it_works() { assert_eq!(core_fn(), 1); }\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/beta.rs"),
        "use crate::alpha::{self, core_fn};\nuse crate::sub::nested_fn;\npub fn run() -> i32 { core_fn() + nested_fn() }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/sub/mod.rs"),
        "pub mod helper;\npub use helper::nested_fn;\nuse super::alpha::core_fn;\n",
    )
    .unwrap();
    fs::write(
        root.join("src/sub/helper.rs"),
        "use super::super::alpha::core_fn;\npub fn nested_fn() -> i32 { core_fn() }\n",
    )
    .unwrap();

    let graph = build_repo_graph(root).unwrap();
    let alpha = PosixPath::new("src/alpha.rs");
    let beta = PosixPath::new("src/beta.rs");
    let sub_mod = PosixPath::new("src/sub/mod.rs");
    let sub_helper = PosixPath::new("src/sub/helper.rs");

    assert_eq!(graph.file_count(), 5);
    assert!(graph.immediate_dependencies(&beta).contains(&alpha));
    assert!(graph.immediate_dependencies(&beta).contains(&sub_mod));
    assert!(graph.immediate_dependencies(&sub_mod).contains(&alpha));
    assert!(graph.immediate_dependencies(&sub_helper).contains(&alpha));
    assert!(
        !graph.immediate_callers(&alpha).contains(&alpha),
        "#[cfg(test)] use super::* must not create self-edge"
    );
    assert!(
        ultron_core::detect_cycles(&graph).is_empty(),
        "barrel pub use must not fabricate cycles: {:?}",
        ultron_core::detect_cycles(&graph)
    );
}

#[test]
fn test_ts_js_relative_reexport_require_and_collision_isolation() {
    let dir = TempDir::new("ts_collision");
    let root = dir.path();
    fs::create_dir_all(root.join("src/a")).unwrap();
    fs::create_dir_all(root.join("src/b")).unwrap();

    fs::write(
        root.join("src/a/index.ts"),
        "export const aVal = 1;\nexport function transform() { return 1; }\n",
    )
    .unwrap();
    fs::write(root.join("src/b/index.ts"), "export const bVal = 2;\n").unwrap();
    fs::write(
        root.join("src/a/consumer.ts"),
        "import { transform } from './index';\nexport { aVal } from './index';\nconst helper = require('../b/index');\nconst dynMod = require(someVar);\n",
    )
    .unwrap();

    let graph = build_repo_graph(root).unwrap();
    let a_idx = PosixPath::new("src/a/index.ts");
    let b_idx = PosixPath::new("src/b/index.ts");
    let consumer = PosixPath::new("src/a/consumer.ts");

    let deps = graph.immediate_dependencies(&consumer);
    assert!(
        deps.contains(&a_idx),
        "expected src/a/index.ts, got {deps:?}"
    );
    assert!(
        deps.contains(&b_idx),
        "expected src/b/index.ts, got {deps:?}"
    );

    // Unresolved colliding basename must NOT cross-contaminate
    assert_eq!(
        CrossFileResolver::resolve_target(&consumer, &PosixPath::new("index"), &graph),
        None
    );
}

#[test]
fn test_python_relative_and_multi_imports() {
    let dir = TempDir::new("py_imports");
    let root = dir.path();
    fs::create_dir_all(root.join("pkg/sub")).unwrap();

    fs::write(root.join("pkg/shared.py"), "def helper():\n    return 1\n").unwrap();
    fs::write(
        root.join("pkg/sub/sibling.py"),
        "def ping():\n    return 2\n",
    )
    .unwrap();
    fs::write(
        root.join("pkg/sub/main.py"),
        "import os, sys\nfrom . import sibling\nfrom ..shared import helper\n",
    )
    .unwrap();

    let graph = build_repo_graph(root).unwrap();
    let main_py = PosixPath::new("pkg/sub/main.py");
    let deps = graph.immediate_dependencies(&main_py);
    assert!(deps.contains(&PosixPath::new("pkg/sub/sibling.py")));
    assert!(deps.contains(&PosixPath::new("pkg/shared.py")));
    assert_eq!(graph.file_count(), 3);
}
