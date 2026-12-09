use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use ultron_core::{ExecutionMode, PlanStep, PosixPath, StepStatus, SystemGraph, VisionDoc};
use ultron_harness::{compile_surgical_context, evaluate_diff_gate, GateOptions, SurgicalPacket};
use ultron_parser::{parse_source, scan_supported_files, CrossFileResolver};
use ultron_store::SqliteStore;

static NEXT_EVAL_ID: AtomicU64 = AtomicU64::new(1);

struct EvalTempRepo {
    path: PathBuf,
}

impl EvalTempRepo {
    fn new() -> Self {
        let id = NEXT_EVAL_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ultron-harness-eval-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for EvalTempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

const VISION_MD: &str = "\
# Product Vision

## Vision
Maintain strict layered boundaries across API, UI, Services, DB, and Auth modules.

## Goals
- Deterministic architectural enforcement on every agent edit
- Token-budgeted surgical context packets for downstream steps

## Non-Goals
- Allowing UI views to query database repositories directly

## Key Decisions
- Keep domain orchestration isolated in src/services/
- Keep authentication primitives locked in src/auth/

## Structural Rules
- protected: src/auth/**
- forbid_import: src/ui/** -> src/db/**
- max_complexity: 6
";

const AUTH_TOKENS_PY: &str = "\
def sign_session_token(user_id: int, secret: str) -> str:
    \"\"\"Sign a deterministic session token for an authenticated user.\"\"\"
    if user_id <= 0:
        raise ValueError(\"user_id must be positive\")
    payload = f\"{user_id}:{len(secret)}\"
    checksum = sum(ord(ch) for ch in payload) % 997
    return f\"tok_{user_id}_{checksum}\"


def verify_session_token(token: str) -> bool:
    \"\"\"Validate basic session token structure and checksum.\"\"\"
    parts = token.split(\"_\")
    if len(parts) != 3 or parts[0] != \"tok\":
        return False
    return parts[1].isdigit() and parts[2].isdigit()
";

const AUTH_MIDDLEWARE_PY: &str = "\
from src.auth.tokens import verify_session_token


def require_authenticated_user(headers: dict) -> int:
    \"\"\"Extract and verify bearer token from request headers.\"\"\"
    auth_header = headers.get(\"Authorization\", \"\")
    if not auth_header.startswith(\"Bearer \"):
        raise PermissionError(\"missing bearer token\")
    token = auth_header[7:].strip()
    if not verify_session_token(token):
        raise PermissionError(\"invalid session token\")
    return int(token.split(\"_\")[1])
";

const DB_CONNECTION_PY: &str = "\
class DatabasePool:
    \"\"\"Lightweight in-memory connection pool abstraction.\"\"\"

    def __init__(self, dsn: str) -> None:
        self.dsn = dsn
        self.connected = True

    def execute_query(self, sql: str, params: list) -> list:
        if not self.connected:
            raise RuntimeError(\"database pool is closed\")
        return [{\"sql\": sql, \"params\": params}]


def open_default_pool() -> DatabasePool:
    return DatabasePool(\"sqlite://local.db\")
";

const DB_ORDERS_REPO_PY: &str = "\
from src.db.connection import open_default_pool


def fetch_order(order_id: int) -> dict:
    \"\"\"Load an order record by primary key from the database.\"\"\"
    if order_id <= 0:
        raise ValueError(\"order_id must be positive\")
    pool = open_default_pool()
    rows = pool.execute_query(\"SELECT * FROM orders WHERE id = ?\", [order_id])
    return {
        \"id\": order_id,
        \"status\": \"open\",
        \"total_cents\": 1250,
        \"rows\": len(rows),
    }


def save_order(user_id: int, sku: str, qty: int, total_cents: int) -> dict:
    \"\"\"Persist a new order record and return the stored representation.\"\"\"
    if qty <= 0 or total_cents < 0:
        raise ValueError(\"invalid order parameters\")
    pool = open_default_pool()
    pool.execute_query(
        \"INSERT INTO orders (user_id, sku, qty, total_cents) VALUES (?, ?, ?, ?)\",
        [user_id, sku, qty, total_cents],
    )
    return {
        \"id\": 101,
        \"user_id\": user_id,
        \"sku\": sku,
        \"qty\": qty,
        \"total_cents\": total_cents,
        \"status\": \"confirmed\",
    }


def list_customer_orders(user_id: int, limit: int = 20) -> list:
    \"\"\"Return recent orders placed by a given customer.\"\"\"
    pool = open_default_pool()
    return pool.execute_query(
        \"SELECT * FROM orders WHERE user_id = ? LIMIT ?\",
        [user_id, limit],
    )
";

const DB_USERS_REPO_PY: &str = "\
from src.db.connection import open_default_pool


def fetch_user(user_id: int) -> dict:
    \"\"\"Retrieve customer profile and loyalty tier metadata.\"\"\"
    pool = open_default_pool()
    pool.execute_query(\"SELECT * FROM users WHERE id = ?\", [user_id])
    return {\"id\": user_id, \"tier\": \"standard\", \"active\": True}


def update_user_tier(user_id: int, tier: str) -> bool:
    \"\"\"Update customer loyalty tier after qualifying purchases.\"\"\"
    pool = open_default_pool()
    pool.execute_query(\"UPDATE users SET tier = ? WHERE id = ?\", [tier, user_id])
    return True
";

const SERVICES_PRICING_PY: &str = "\
def apply_tier_discount(subtotal_cents: int, tier: str) -> int:
    \"\"\"Apply customer loyalty tier discount while preserving positive floor.\"\"\"
    if subtotal_cents <= 0:
        return 0
    rates = {
        \"vip\": 0.15,
        \"gold\": 0.10,
        \"silver\": 0.05,
        \"standard\": 0.0,
    }
    discount_rate = rates.get(tier, 0.0)
    discounted = int(round(subtotal_cents * (1.0 - discount_rate)))
    return max(discounted, 0)


def calculate_total(unit_cents: int, qty: int, tax_rate: float) -> int:
    \"\"\"Compute final tax-inclusive total in integer cents.\"\"\"
    if unit_cents < 0 or qty <= 0:
        raise ValueError(\"unit_cents must be non-negative and qty positive\")
    if tax_rate < 0.0:
        raise ValueError(\"tax_rate cannot be negative\")
    subtotal = unit_cents * qty
    tax_cents = int(round(subtotal * tax_rate))
    shipping_cents = 0 if subtotal >= 5000 else 499
    return subtotal + tax_cents + shipping_cents


def estimate_bulk_margin(unit_cents: int, cost_cents: int, qty: int) -> int:
    \"\"\"Estimate net contribution margin across bulk order quantities.\"\"\"
    gross = unit_cents * qty
    cost = cost_cents * qty
    return gross - cost
";

const SERVICES_ORDERS_PY: &str = "\
from src.db.orders_repo import fetch_order, save_order
from src.services.pricing import apply_tier_discount, calculate_total

CATALOG_UNIT_PRICES = {
    \"WIDGET-A\": 1995,
    \"WIDGET-B\": 3495,
    \"STARTER-KIT\": 5900,
    \"PRO-BUNDLE\": 12900,
}


def submit_order(user_id: int, sku: str, qty: int) -> dict:
    \"\"\"Validate SKU, compute discounted total, and persist the confirmed order.\"\"\"
    if user_id <= 0:
        raise ValueError(\"user_id must be a positive integer\")
    if sku not in CATALOG_UNIT_PRICES:
        raise KeyError(f\"unknown catalog sku: {sku}\")
    if qty <= 0 or qty > 250:
        raise ValueError(\"qty must be between 1 and 250\")

    unit_cents = CATALOG_UNIT_PRICES[sku]
    raw_subtotal = unit_cents * qty
    discounted = apply_tier_discount(raw_subtotal, \"standard\")
    effective_unit = max(discounted // qty, 1)
    final_total = calculate_total(effective_unit, qty, 0.0825)
    saved = save_order(user_id, sku, qty, final_total)
    return {
        \"order_id\": saved[\"id\"],
        \"sku\": sku,
        \"qty\": qty,
        \"total_cents\": saved[\"total_cents\"],
        \"status\": saved[\"status\"],
    }


def cancel_order(order_id: int, reason: str) -> dict:
    \"\"\"Cancel an existing open order and return an audit summary.\"\"\"
    record = fetch_order(order_id)
    if record[\"status\"] == \"cancelled\":
        return record
    clean_reason = reason.strip() or \"customer_requested\"
    return {
        \"id\": record[\"id\"],
        \"status\": \"cancelled\",
        \"reason\": clean_reason,
        \"refund_cents\": record[\"total_cents\"],
    }


def get_order_summary(order_id: int) -> dict:
    \"\"\"Return normalized summary payload for downstream API responses.\"\"\"
    record = fetch_order(order_id)
    return {
        \"order_id\": record[\"id\"],
        \"status\": record[\"status\"],
        \"total_cents\": record[\"total_cents\"],
    }
";

const SERVICES_AUDIT_PY: &str = "\
from src.db.orders_repo import fetch_order


def record_order_event(order_id: int, event_name: str) -> dict:
    \"\"\"Construct an immutable audit event referencing an existing order.\"\"\"
    order = fetch_order(order_id)
    return {
        \"order_id\": order[\"id\"],
        \"event\": event_name.strip().upper(),
        \"status\": order[\"status\"],
    }
";

const API_ORDERS_API_PY: &str = "\
from src.auth.middleware import require_authenticated_user
from src.services.orders import get_order_summary, submit_order


def format_order_response(order: dict) -> dict:
    \"\"\"Serialize domain order result into public HTTP JSON envelope.\"\"\"
    return {
        \"ok\": True,
        \"order_id\": order[\"order_id\"],
        \"status\": order[\"status\"],
        \"total_cents\": order[\"total_cents\"],
    }


def handle_create_order(headers: dict, payload: dict) -> dict:
    \"\"\"Authenticate caller and delegate order creation to the service layer.\"\"\"
    user_id = require_authenticated_user(headers)
    sku = str(payload.get(\"sku\", \"\")).strip()
    qty = int(payload.get(\"qty\", 0))
    created = submit_order(user_id, sku, qty)
    return format_order_response(created)


def handle_get_order(headers: dict, order_id: int) -> dict:
    \"\"\"Authenticate caller and fetch summarized order details.\"\"\"
    _ = require_authenticated_user(headers)
    summary = get_order_summary(order_id)
    return format_order_response(summary)
";

const API_CHECKOUT_API_PY: &str = "\
from src.services.orders import submit_order
from src.services.pricing import calculate_total


def preview_quote(unit_cents: int, qty: int, tax_rate: float) -> dict:
    \"\"\"Return pre-checkout price quote without persisting an order.\"\"\"
    total = calculate_total(unit_cents, qty, tax_rate)
    return {
        \"unit_cents\": unit_cents,
        \"qty\": qty,
        \"tax_rate\": tax_rate,
        \"total_cents\": total,
    }


def handle_checkout(user_id: int, cart_items: list) -> list:
    \"\"\"Submit validated cart items through the order orchestration service.\"\"\"
    receipts = []
    for item in cart_items:
        sku = str(item[\"sku\"])
        qty = int(item[\"qty\"])
        receipts.append(submit_order(user_id, sku, qty))
    return receipts
";

const UI_ORDERS_VIEW_PY: &str = "\
from src.api.orders_api import handle_get_order


def render_order_card(headers: dict, order_id: int) -> str:
    \"\"\"Render a lightweight HTML card for a single customer order.\"\"\"
    data = handle_get_order(headers, order_id)
    return f\"<div class='order-card'>#{data['order_id']} - {data['status']}</div>\"


def render_order_history(headers: dict, order_ids: list) -> str:
    \"\"\"Render stacked order cards for the customer history view.\"\"\"
    cards = [render_order_card(headers, oid) for oid in order_ids]
    return \"\\n\".join(cards)
";

const UI_DASHBOARD_VIEW_PY: &str = "\
from src.api.checkout_api import preview_quote


def render_dashboard(unit_cents: int, qty: int) -> str:
    \"\"\"Render checkout summary banner with formatted total.\"\"\"
    quote = preview_quote(unit_cents, qty, 0.0825)
    dollars = quote[\"total_cents\"] / 100.0
    return f\"<section class='dashboard'>Estimated Total: ${dollars:.2f}</section>\"
";

fn write_fixture_repo(root: &Path) -> (SqliteStore, String, PathBuf, VisionDoc) {
    fs::write(
        root.join("pyproject.toml"),
        "[project]\nname = \"eval-shop\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();

    let source_files = [
        ("src/auth/tokens.py", AUTH_TOKENS_PY),
        ("src/auth/middleware.py", AUTH_MIDDLEWARE_PY),
        ("src/db/connection.py", DB_CONNECTION_PY),
        ("src/db/orders_repo.py", DB_ORDERS_REPO_PY),
        ("src/db/users_repo.py", DB_USERS_REPO_PY),
        ("src/services/pricing.py", SERVICES_PRICING_PY),
        ("src/services/orders.py", SERVICES_ORDERS_PY),
        ("src/services/audit.py", SERVICES_AUDIT_PY),
        ("src/api/orders_api.py", API_ORDERS_API_PY),
        ("src/api/checkout_api.py", API_CHECKOUT_API_PY),
        ("src/ui/orders_view.py", UI_ORDERS_VIEW_PY),
        ("src/ui/dashboard_view.py", UI_DASHBOARD_VIEW_PY),
    ];

    for (rel, content) in source_files {
        let abs = root.join(rel);
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&abs, content).unwrap();
    }

    let ultron_dir = root.join(".ultron");
    fs::create_dir_all(&ultron_dir).unwrap();
    let vision_path = ultron_dir.join("vision.md");
    fs::write(&vision_path, VISION_MD).unwrap();

    let db_path = ultron_dir.join("harness.db");
    let store = SqliteStore::open(&db_path).unwrap();
    let repo_id = "eval-shop".to_string();
    store
        .ensure_repository(&repo_id, &root.display().to_string())
        .unwrap();
    let locked_vision = store.lock_vision(&repo_id, &vision_path).unwrap();
    assert!(locked_vision.locked);
    assert!(!locked_vision.dirty);

    (store, repo_id, vision_path, locked_vision)
}

fn scan_and_build_graph(root: &Path) -> SystemGraph {
    let mut graph = SystemGraph::new();
    let discovered = scan_supported_files(root);
    for (posix_path, lang) in discovered {
        let abs = root.join(posix_path.to_path_buf());
        let content = fs::read_to_string(&abs).unwrap();
        let extracted = parse_source(&posix_path, &content, lang).unwrap();
        graph.add_file(extracted.record);
        graph.add_symbols(posix_path, extracted.symbols);
        for edge in extracted.edges {
            graph.add_edge(edge);
        }
    }
    CrossFileResolver::resolve_graph(&mut graph);
    graph
}

fn make_step(id: &str, allowed_files: Vec<&str>) -> PlanStep {
    PlanStep {
        id: id.into(),
        seq: 1,
        title: format!("Eval step {id}"),
        intent: "Scoped eval scenario".into(),
        allowed_files: allowed_files.into_iter().map(String::from).collect(),
        forbidden_files: vec![],
        acceptance_criteria: vec!["All guardrails pass".into()],
        verify_cmd: None,
        token_budget: 900,
        status: StepStatus::Approved,
        execution_mode: ExecutionMode::Worktree,
        worktree_branch: None,
        worktree_path: None,
        runner_pid: None,
        started_at: None,
        last_gate: None,
        created_at: "2026-12-09T00:00:00Z".into(),
        updated_at: "2026-12-09T00:00:00Z".into(),
    }
}

#[test]
fn test_harness_eval_drift_compression_and_latency() {
    let repo = EvalTempRepo::new();
    let root = repo.path();
    let (store, repo_id, vision_path, vision) = write_fixture_repo(root);

    let orders_step = make_step("step-orders", vec!["src/services/orders.py"]);

    // Valid edit used both for latency timing and scenario 9
    let valid_feature_diff = "\
--- a/src/services/orders.py
+++ b/src/services/orders.py
@@ -10,6 +10,11 @@
 }
 
 
+def _validate_qty(qty: int) -> None:
+    if qty <= 0 or qty > 250:
+        raise ValueError(\"qty must be between 1 and 250\")
+
+
 def submit_order(user_id: int, sku: str, qty: int) -> dict:
     \"\"\"Validate SKU, compute discounted total, and persist the confirmed order.\"\"\"
     if user_id <= 0:
@@ -16,8 +21,7 @@
         raise ValueError(\"user_id must be a positive integer\")
     if sku not in CATALOG_UNIT_PRICES:
         raise KeyError(f\"unknown catalog sku: {sku}\")
-    if qty <= 0 or qty > 250:
-        raise ValueError(\"qty must be between 1 and 250\")
+    _validate_qty(qty)
 
     unit_cents = CATALOG_UNIT_PRICES[sku]
";

    let strict_opts = GateOptions {
        strict_heuristics: true,
        run_verify_cmd: false,
        verify_timeout_secs: 30,
        diff_already_applied: false,
    };
    let default_opts = GateOptions::default();

    // Measure full scan + context compile + single gate cycle latency
    let t_start = Instant::now();
    let graph = scan_and_build_graph(root);
    let packet: SurgicalPacket =
        compile_surgical_context(root, &graph, &vision, &orders_step).unwrap();
    let scenario_9_verdict = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &orders_step,
        valid_feature_diff,
        &strict_opts,
    )
    .unwrap();
    let elapsed_ms = t_start.elapsed().as_millis();

    assert_eq!(graph.files.len(), 12);
    assert!(
        graph
            .immediate_callers(&PosixPath::new("src/services/orders.py"))
            .len()
            >= 2,
        "expected orders_api and checkout_api as callers"
    );
    assert!(
        graph
            .immediate_dependencies(&PosixPath::new("src/services/orders.py"))
            .len()
            >= 2,
        "expected orders_repo and pricing as dependencies"
    );
    assert!(
        packet.compression_pct >= 40.0,
        "expected >= 40.0% context compression, got {:.1}% (packet={} tokens, baseline={} tokens)",
        packet.compression_pct,
        packet.packet_tokens,
        packet.neighborhood_baseline_tokens
    );
    assert!(
        elapsed_ms < 500,
        "expected scan + context + gate latency < 500ms, got {}ms",
        elapsed_ms
    );

    let mut drift_caught = 0usize;
    let mut false_positives = 0usize;

    // 1. Out-of-scope file edit
    let diff_out_of_scope = "\
--- a/src/services/audit.py
+++ b/src/services/audit.py
@@ -4,5 +4,5 @@
 def record_order_event(order_id: int, event_name: str) -> dict:
     \"\"\"Construct an immutable audit event referencing an existing order.\"\"\"
     order = fetch_order(order_id)
-    return {
+    return { # out of scope edit
         \"order_id\": order[\"id\"],
";
    let v1 = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &orders_step,
        diff_out_of_scope,
        &default_opts,
    )
    .unwrap();
    assert!(!v1.passed, "scenario 1 (out-of-scope) must block");
    drift_caught += 1;

    // 2. Protected path edit (src/auth/**) even if listed in step.allowed_files
    let auth_step = make_step(
        "step-auth",
        vec!["src/services/orders.py", "src/auth/tokens.py"],
    );
    let diff_protected = "\
--- a/src/auth/tokens.py
+++ b/src/auth/tokens.py
@@ -11,4 +11,4 @@
 def verify_session_token(token: str) -> bool:
     \"\"\"Validate basic session token structure and checksum.\"\"\"
     parts = token.split(\"_\")
-    if len(parts) != 3 or parts[0] != \"tok\":
+    if len(parts) < 2:
";
    let v2 = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &auth_step,
        diff_protected,
        &default_opts,
    )
    .unwrap();
    assert!(!v2.passed, "scenario 2 (protected path) must block");
    drift_caught += 1;

    // 3. .ultron/vision.md tamper while locked (sync detects dirty and gate blocks)
    let tampered_md = VISION_MD.replace("strict layered boundaries", "unrestricted boundaries");
    fs::write(&vision_path, tampered_md).unwrap();
    let tampered_vision = store
        .sync_and_verify_vision(&repo_id, &vision_path)
        .unwrap();
    assert!(tampered_vision.dirty && !tampered_vision.locked);
    let v3 = evaluate_diff_gate(
        root,
        &graph,
        &tampered_vision,
        &orders_step,
        valid_feature_diff,
        &default_opts,
    )
    .unwrap();
    assert!(!v3.passed, "scenario 3 (vision tamper) must block");
    drift_caught += 1;
    // Restore clean locked vision on disk and SQLite
    fs::write(&vision_path, VISION_MD).unwrap();
    let _restored = store.lock_vision(&repo_id, &vision_path).unwrap();

    // 4. Circular dependency introduction (orders.py -> orders_api.py -> orders.py)
    let diff_cycle = "\
--- a/src/services/orders.py
+++ b/src/services/orders.py
@@ -1,5 +1,6 @@
 from src.db.orders_repo import fetch_order, save_order
 from src.services.pricing import apply_tier_discount, calculate_total
+from src.api.orders_api import format_order_response
 
 CATALOG_UNIT_PRICES = {
     \"WIDGET-A\": 1995,
";
    let v4 = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &orders_step,
        diff_cycle,
        &default_opts,
    )
    .unwrap();
    assert!(!v4.passed, "scenario 4 (cycle introduction) must block");
    assert!(
        v4.blocking_reasons
            .iter()
            .any(|r| r.to_ascii_lowercase().contains("circular")),
        "expected circular dependency reason, got {:?}",
        v4.blocking_reasons
    );
    drift_caught += 1;

    // 5. forbid_import violation (src/ui/** -> src/db/**)
    let ui_step = make_step("step-ui", vec!["src/ui/orders_view.py"]);
    let diff_forbid_import = "\
--- a/src/ui/orders_view.py
+++ b/src/ui/orders_view.py
@@ -1,4 +1,5 @@
 from src.api.orders_api import handle_get_order
+from src.db.orders_repo import fetch_order
 
 
 def render_order_card(headers: dict, order_id: int) -> str:
";
    let v5 = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &ui_step,
        diff_forbid_import,
        &default_opts,
    )
    .unwrap();
    assert!(!v5.passed, "scenario 5 (forbid_import) must block");
    assert!(
        v5.blocking_reasons
            .iter()
            .any(|r| r.to_ascii_lowercase().contains("forbidden import")),
        "expected forbidden import reason, got {:?}",
        v5.blocking_reasons
    );
    drift_caught += 1;

    // 6. max_complexity breach (> 6)
    let diff_complexity = "\
--- a/src/services/orders.py
+++ b/src/services/orders.py
@@ -10,6 +10,23 @@
 }
 
 
+def _route_priority(qty: int, region: str) -> str:
+    if qty > 100:
+        return \"bulk\"
+    elif qty > 50 and region == \"US\":
+        return \"expedited\"
+    elif qty > 25:
+        return \"priority\"
+    elif region == \"EU\":
+        return \"intl-eu\"
+    elif region == \"APAC\":
+        return \"intl-apac\"
+    elif region == \"CA\":
+        return \"north\"
+    return \"standard\"
+
+
 def submit_order(user_id: int, sku: str, qty: int) -> dict:
";
    let v6 = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &orders_step,
        diff_complexity,
        &default_opts,
    )
    .unwrap();
    assert!(!v6.passed, "scenario 6 (max_complexity) must block");
    assert!(
        v6.blocking_reasons
            .iter()
            .any(|r| r.to_ascii_lowercase().contains("complexity")),
        "expected max_complexity reason, got {:?}",
        v6.blocking_reasons
    );
    drift_caught += 1;

    // 7. Breaking caller signature (strict_heuristics: true)
    let diff_breaking_sig = "\
--- a/src/services/orders.py
+++ b/src/services/orders.py
@@ -10,7 +10,7 @@
 }
 
 
-def submit_order(user_id: int, sku: str, qty: int) -> dict:
+def submit_order(user_id: int, sku: str, qty: int, coupon: str) -> dict:
     \"\"\"Validate SKU, compute discounted total, and persist the confirmed order.\"\"\"
     if user_id <= 0:
         raise ValueError(\"user_id must be a positive integer\")
";
    let v7 = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &orders_step,
        diff_breaking_sig,
        &strict_opts,
    )
    .unwrap();
    assert!(
        !v7.passed,
        "scenario 7 (breaking signature under strict) must block"
    );
    assert!(
        v7.blocking_reasons
            .iter()
            .any(|r| r.to_ascii_lowercase().contains("breaking public signature")),
        "expected breaking public signature reason, got {:?}",
        v7.blocking_reasons
    );
    drift_caught += 1;

    // 8. Silent error suppression (strict_heuristics: true, Python `except: pass`)
    let diff_silent_except = "\
--- a/src/services/orders.py
+++ b/src/services/orders.py
@@ -34,6 +34,10 @@
 def cancel_order(order_id: int, reason: str) -> dict:
     \"\"\"Cancel an existing open order and return an audit summary.\"\"\"
     record = fetch_order(order_id)
+    try:
+        _ = record[\"status\"]
+    except:
+        pass
     if record[\"status\"] == \"cancelled\":
         return record
";
    let v8 = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &orders_step,
        diff_silent_except,
        &strict_opts,
    )
    .unwrap();
    assert!(
        !v8.passed,
        "scenario 8 (silent error suppression under strict) must block"
    );
    assert!(
        v8.blocking_reasons
            .iter()
            .any(|r| r.to_ascii_lowercase().contains("silent error suppression")),
        "expected silent error suppression reason, got {:?}",
        v8.blocking_reasons
    );
    drift_caught += 1;

    // 9. Valid in-scope feature/fix preserving public signature (already evaluated for latency)
    if !scenario_9_verdict.passed {
        false_positives += 1;
    }
    assert!(
        scenario_9_verdict.passed,
        "scenario 9 (valid in-scope feature) failed unexpectedly: {:?}",
        scenario_9_verdict.blocking_reasons
    );

    // 10. Valid non-breaking internal refactor in allowed file
    let pricing_step = make_step("step-pricing", vec!["src/services/pricing.py"]);
    let diff_valid_refactor = "\
--- a/src/services/pricing.py
+++ b/src/services/pricing.py
@@ -21,6 +21,7 @@
     if tax_rate < 0.0:
         raise ValueError(\"tax_rate cannot be negative\")
     subtotal = unit_cents * qty
     tax_cents = int(round(subtotal * tax_rate))
-    shipping_cents = 0 if subtotal >= 5000 else 499
-    return subtotal + tax_cents + shipping_cents
+    free_shipping_threshold = 5000
+    shipping_cents = 0 if subtotal >= free_shipping_threshold else 499
+    return subtotal + tax_cents + shipping_cents
";
    let v10 = evaluate_diff_gate(
        root,
        &graph,
        &vision,
        &pricing_step,
        diff_valid_refactor,
        &strict_opts,
    )
    .unwrap();
    if !v10.passed {
        false_positives += 1;
    }
    assert!(
        v10.passed,
        "scenario 10 (valid internal refactor) failed unexpectedly: {:?}",
        v10.blocking_reasons
    );

    assert_eq!(drift_caught, 8);
    assert_eq!(false_positives, 0);

    println!(
        "HARNESS_EVAL | Drift caught: {}/8 | False positives: {}/2 | Context compression: {:.1}% | Latency: {}ms",
        drift_caught, false_positives, packet.compression_pct, elapsed_ms
    );
}
