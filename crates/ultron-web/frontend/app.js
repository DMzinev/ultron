const state = {
  tab: "understand",
  status: null,
  codebase: null,
  vision: null,
  steps: [],
  integrations: null,
  area: "all",
  search: "",
  selectedFile: null,
  editingStepId: null,
  reviewStepId: null,
  reviewDiff: null,
  revision: null,
};

const $ = (id) => document.getElementById(id);

function esc(v) {
  return String(v ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function normStatus(s) {
  return String(s || "").toLowerCase();
}

function statusMeta(s) {
  const k = normStatus(s);
  if (k === "draft") return ["Draft", "neutral"];
  if (k === "approved") return ["Ready for AI", "ok"];
  if (k === "running") return ["In progress", "warn"];
  if (k === "gated") return ["Ready to review", "warn"];
  if (k === "merged") return ["Accepted", "ok"];
  if (k === "rolledback") return ["Discarded", "neutral"];
  return [s || "Unknown", "neutral"];
}

function showToast(msg, isError = false) {
  const el = $("toast");
  el.textContent = msg;
  el.className = `toast ${isError ? "err" : "ok"}`;
  clearTimeout(showToast._timer);
  showToast._timer = setTimeout(() => el.classList.add("hidden"), 4500);
}

async function api(url, opts = {}) {
  const res = await fetch(url, {
    headers: { "Content-Type": "application/json", ...(opts.headers || {}) },
    ...opts,
  });
  const text = await res.text();
  const data = text ? JSON.parse(text) : {};
  if (!res.ok) throw new Error(data.error || `Request failed (${res.status})`);
  return data;
}

async function copyText(text, label) {
  try {
    await navigator.clipboard.writeText(text);
    showToast(`${label} copied.`);
  } catch {
    showToast("Copy failed — select and copy manually.", true);
  }
}

function switchTab(name) {
  state.tab = name;
  document.querySelectorAll(".tab").forEach((btn) => {
    const active = btn.dataset.tab === name;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-selected", active ? "true" : "false");
  });
  document.querySelectorAll(".tab-panel").forEach((p) => {
    p.classList.toggle("active", p.id === `tab-${name}`);
  });
  if (name === "review") loadReviewDiff();
}

function renderTopbar() {
  const st = state.status;
  if (!st) return;
  const parts = String(st.repo_root || "").split(/[\\/]/).filter(Boolean);
  $("repoName").textContent = parts[parts.length - 1] || "Repository";
  $("repoPath").textContent = st.repo_root || "";

  const lock = $("lockBadge");
  if (state.vision?.dirty) {
    lock.textContent = "Rules changed outside app";
    lock.className = "pill err";
  } else if (state.vision?.locked) {
    lock.textContent = "Rules locked";
    lock.className = "pill ok";
  } else {
    lock.textContent = "Rules unlocked";
    lock.className = "pill warn";
  }

  const pct = Number(st.telemetry?.avg_compression_pct || 0);
  const badge = $("savingsBadge");
  if (st.telemetry?.total_events > 0 && pct > 0) {
    badge.textContent = `${pct.toFixed(0)}% less AI context read`;
    badge.classList.remove("hidden");
  } else {
    badge.classList.add("hidden");
  }

  $("planCount").textContent = String(state.steps.length);
  $("planCount").classList.toggle("hidden", state.steps.length === 0);
  const hasReview = state.steps.some((s) => ["running", "gated"].includes(normStatus(s.status)));
  $("reviewDot").classList.toggle("hidden", !hasReview);
}

function renderUnderstand() {
  const cb = state.codebase;
  if (!cb) return;
  $("statFiles").textContent = cb.total_files ?? 0;
  $("statEdges").textContent = cb.total_edges ?? 0;
  $("statHealth").textContent = `${Math.round(cb.health_score ?? 100)}%`;
  const protCount = (cb.files || []).filter((f) => f.is_protected).length;
  $("statProtected").textContent = protCount;

  const warnBox = $("warningsBox");
  if ((cb.warnings || []).length === 0) {
    warnBox.classList.add("hidden");
    warnBox.innerHTML = "";
  } else {
    warnBox.classList.remove("hidden");
    warnBox.innerHTML = `<strong>Heads up</strong>` + cb.warnings.map((w) => `
      <div>
        <div><strong>${esc(w.title)}:</strong> ${esc(w.explanation)}</div>
        <div class="chip-row">${(w.files || []).map((f) =>
          `<button type="button" class="chip" data-pick-file="${esc(f)}">${esc(f)}</button>`
        ).join("")}</div>
      </div>`).join("");
  }

  const areas = [{ name: "all", file_count: (cb.files || []).length }, ...(cb.areas || [])];
  $("areaPills").innerHTML = areas.map((a) => `
    <button type="button" class="chip ${state.area === a.name ? "active" : ""}" data-area="${esc(a.name)}">
      ${esc(a.name === "all" ? "All files" : a.name)} (${a.file_count})
    </button>`).join("");

  const q = state.search.trim().toLowerCase();
  const visible = (cb.files || []).filter((f) => {
    if (state.area !== "all" && f.area !== state.area) return false;
    if (!q) return true;
    return f.path.toLowerCase().includes(q) ||
      (f.symbols || []).some((s) => s.toLowerCase().includes(q));
  });

  if (!state.selectedFile && visible.length > 0) state.selectedFile = visible[0].path;
  const listEl = $("fileList");
  listEl.innerHTML = visible.length === 0
    ? `<p class="muted">No files match that filter.</p>`
    : visible.map((f) => `
      <button type="button" class="file-item ${state.selectedFile === f.path ? "selected" : ""}" data-pick-file="${esc(f.path)}">
        <span class="file-path">${esc(f.path)}</span>
        <span class="row">
          ${f.caller_count > 0 ? `<span class="pill neutral">Used by ${f.caller_count}</span>` : ""}
          ${f.is_protected ? `<span class="pill ok">Protected</span>` : ""}
        </span>
      </button>`).join("");

  const sel = (cb.files || []).find((f) => f.path === state.selectedFile);
  const det = $("fileDetail");
  if (!sel) {
    det.innerHTML = `<p class="muted">Select a file on the left to inspect its functions and connections.</p>`;
    return;
  }

  const chipGroup = (items, emptyMsg) => items.length === 0
    ? `<span class="muted small">${emptyMsg}</span>`
    : items.map((p) => `<button type="button" class="chip" data-pick-file="${esc(p)}">${esc(p)}</button>`).join("");

  det.innerHTML = `
    <div class="stack">
      <div class="row between">
        <div>
          <div class="file-path"><strong>${esc(sel.path)}</strong></div>
          <div class="muted small">${esc(sel.language)} · ${sel.line_count} lines · Area: ${esc(sel.area)}</div>
        </div>
        <div class="row">
          <button type="button" class="btn ${sel.is_protected ? "secondary" : "primary"}" id="detailProtectBtn" data-path="${esc(sel.path)}" data-next="${!sel.is_protected}">
            ${sel.is_protected ? "Unprotect file" : "Protect file"}
          </button>
          <button type="button" class="btn secondary" id="planFromFileBtn" data-path="${esc(sel.path)}">Plan a change here</button>
        </div>
      </div>
      ${sel.risk_note ? `<div class="warn-banner">${esc(sel.risk_note)}</div>` : ""}
      <div>
        <h3>What's inside</h3>
        <div class="chip-row">${(sel.symbols || []).length === 0
          ? `<span class="muted small">No top-level functions detected</span>`
          : sel.symbols.map((s) => `<span class="pill neutral">${esc(s)}</span>`).join("")}</div>
      </div>
      <div><h3>Used by (${sel.caller_count})</h3><div class="chip-row">${chipGroup(sel.callers || [], "No internal callers found")}</div></div>
      <div><h3>Depends on (${(sel.dependencies || []).length})</h3><div class="chip-row">${chipGroup(sel.dependencies || [], "No internal imports found")}</div></div>
    </div>`;
}

function renderPlan() {
  const el = $("stepsList");
  if (state.steps.length === 0) {
    el.innerHTML = `<p class="muted">No steps planned yet. Describe what you want to build above and click <strong>Propose plan</strong>.</p>`;
    return;
  }

  el.innerHTML = state.steps.map((s) => {
    const [label, cls] = statusMeta(s.status);
    const kind = normStatus(s.status);
    if (state.editingStepId === s.id && kind === "draft") {
      return `
        <form class="step-card" data-edit-form="${esc(s.id)}">
          <label>Title</label>
          <input name="title" value="${esc(s.title)}" required>
          <label>What should change</label>
          <input name="intent" value="${esc(s.intent)}">
          <label>Allowed files (comma-separated)</label>
          <input name="allowed" value="${esc((s.allowed_files || []).join(", "))}">
          <label>Test command</label>
          <input name="verify" value="${esc(s.verify_cmd || "")}">
          <div class="row">
            <button type="submit" class="btn primary small-btn">Save changes</button>
            <button type="button" class="btn secondary small-btn" data-cancel-edit="1">Cancel</button>
          </div>
        </form>`;
    }

    let actions = "";
    if (kind === "draft") {
      actions = `
        <button type="button" class="btn primary small-btn" data-approve-step="${esc(s.id)}">Approve step</button>
        <button type="button" class="btn secondary small-btn" data-edit-step="${esc(s.id)}">Edit</button>
        <button type="button" class="btn danger small-btn" data-delete-step="${esc(s.id)}">Remove</button>`;
    } else if (kind === "approved") {
      actions = `
        <button type="button" class="btn primary small-btn" data-open-review="${esc(s.id)}">Open in Review</button>`;
    } else if (kind === "running" || kind === "gated") {
      actions = `<button type="button" class="btn primary small-btn" data-open-review="${esc(s.id)}">Open in Review</button>`;
    }

    return `
      <div class="step-card">
        <div class="row between">
          <strong>${esc(s.title)}</strong>
          <span class="pill ${cls}">${esc(label)}</span>
        </div>
        <div class="muted">${esc(s.intent)}</div>
        <div class="chip-row">
          ${(s.allowed_files || []).map((f) => `<span class="pill neutral">${esc(f)}</span>`).join("")}
          ${s.verify_cmd ? `<span class="pill ok">Check: ${esc(s.verify_cmd)}</span>` : ""}
        </div>
        ${actions ? `<div class="row">${actions}</div>` : ""}
      </div>`;
  }).join("");
}

function chooseDefaultReviewStep() {
  if (state.reviewStepId && state.steps.some((s) => s.id === state.reviewStepId)) return;
  const pri = state.steps.find((s) => ["gated", "running", "approved"].includes(normStatus(s.status)));
  state.reviewStepId = pri ? pri.id : (state.steps[state.steps.length - 1]?.id || null);
}

function renderDiffText(diff) {
  if (!diff || !diff.trim()) return `<p class="muted small">No file edits captured yet.</p>`;
  const html = diff.split("\n").map((line) => {
    const cls = line.startsWith("+") && !line.startsWith("+++") ? "diff-add"
      : line.startsWith("-") && !line.startsWith("---") ? "diff-del" : "";
    return cls ? `<span class="${cls}">${esc(line)}</span>` : esc(line);
  }).join("\n");
  return `<pre class="diff-box">${html}</pre>`;
}

function renderReview() {
  chooseDefaultReviewStep();
  const sel = $("reviewStepSelect");
  sel.innerHTML = state.steps.length === 0
    ? `<option value="">No steps yet</option>`
    : state.steps.map((s) => `<option value="${esc(s.id)}" ${s.id === state.reviewStepId ? "selected" : ""}>${esc(s.title)} (${esc(statusMeta(s.status)[0])})</option>`).join("");

  const step = state.steps.find((s) => s.id === state.reviewStepId);
  const banner = $("reviewLockBanner");
  const needsLock = step && ["approved", "running", "gated"].includes(normStatus(step.status)) && (!state.vision?.locked || state.vision?.dirty);
  banner.classList.toggle("hidden", !needsLock);

  const body = $("reviewBody");
  if (!step) {
    body.innerHTML = `<div class="stack"><p class="muted">No step ready for review yet. Start by creating or approving a step in Plan.</p><div><button type="button" class="btn primary" id="goPlanBtn">Go to Plan</button></div></div>`;
    return;
  }

  const kind = normStatus(step.status);
  const diffData = state.reviewDiff && state.reviewDiff.step_id === step.id ? state.reviewDiff : null;
  const runners = (state.status?.runners || []).filter((r) => r.name !== "packet" && r.allow_auto_edit);
  const hasConnectedClient = (state.integrations?.clients || []).some((c) => c.connected);
  let actionBar = "";

  if (kind === "approved") {
    const runnerSel = runners.length > 0
      ? `<select id="runnerPick">${runners.map((r) => `<option value="${esc(r.name)}">${esc(r.name)}</option>`).join("")}</select><button type="button" class="btn primary" data-run-step="${esc(step.id)}">Run step</button>`
      : "";
    const fallbackCopy = hasConnectedClient ? "" : `<button type="button" class="btn primary" id="copyAgentPromptBtn">Copy prompt for AI</button>`;
    actionBar = `${runnerSel}${fallbackCopy}`;
  } else if (kind === "running") {
    actionBar = `
      <button type="button" class="btn primary" data-check-step="${esc(step.id)}">Check changes</button>
      <button type="button" class="btn secondary" data-cancel-step="${esc(step.id)}">Cancel run</button>
      <button type="button" class="btn danger" data-discard-step="${esc(step.id)}">Discard changes</button>`;
  } else if (kind === "gated") {
    const passed = Boolean(step.last_gate?.passed);
    actionBar = `
      <button type="button" class="btn primary" data-accept-step="${esc(step.id)}" ${passed ? "" : "disabled"}>Accept changes</button>
      <button type="button" class="btn secondary" data-check-step="${esc(step.id)}">Check again</button>
      <button type="button" class="btn danger" data-discard-step="${esc(step.id)}">Discard changes</button>`;
  }

  const liveBanner = kind === "approved" && hasConnectedClient
    ? `<div class="step-card"><strong>Ready for your connected AI assistant</strong><div class="muted small">Your assistant can pick up this step directly through Ultron — no copy-paste needed. This view refreshes live as it works.</div></div>`
    : "";
  const summaryHtml = step.agent_summary
    ? `<div class="step-card"><strong>AI summary</strong><div>${esc(step.agent_summary)}</div></div>`
    : "";
  const feedbackNotice = step.human_feedback
    ? `<div class="warn-banner"><strong>Requested changes sent to AI:</strong> ${esc(step.human_feedback)}</div>`
    : "";
  const feedbackFormHtml = (kind === "gated" || kind === "running") ? `
    <form class="row" data-feedback-form="${esc(step.id)}">
      <input name="feedback" type="text" placeholder="Ask AI to adjust something (sent directly through Ultron)..." required>
      <button type="submit" class="btn secondary small-btn">Request changes</button>
    </form>` : "";

  const checks = diffData?.plain_checks || [];
  const checksHtml = checks.length === 0 ? "" : `
    <div>
      <h3>Safety checks</h3>
      <div class="stack">${checks.map((c) => `
        <div class="check-row ${c.passed ? "pass" : "fail"}">
          <strong>${c.passed ? "✓" : "✕"}</strong>
          <div><div><strong>${esc(c.label)}</strong></div><div class="small muted">${esc(c.detail)}</div></div>
        </div>`).join("")}</div>
    </div>`;

  const changes = diffData?.change_summary || [];
  const changesHtml = changes.length === 0 ? "" : `
    <div>
      <h3>What changed</h3>
      <div class="stack">${changes.map((c) => `
        <div class="step-card">
          <div class="row between"><span class="file-path"><strong>${esc(c.path)}</strong></span><span class="pill neutral">+${c.lines_added} / -${c.lines_removed}</span></div>
          <div>${esc(c.headline)}</div>
        </div>`).join("")}</div>
    </div>`;

  const promptHtml = diffData?.agent_prompt ? `
    <details>
      <summary>Manual prompt fallback (for unconnected chat tools)</summary>
      <div class="stack drawer-body">
        <div class="row between"><span class="muted small">Only needed if your assistant isn't connected via MCP.</span><button type="button" class="btn secondary small-btn" id="copyPromptInlineBtn">Copy prompt</button></div>
        <pre class="code-box">${esc(diffData.agent_prompt)}</pre>
      </div>
    </details>` : "";

  body.innerHTML = `
    <div class="row between">
      <div><strong>${esc(step.title)}</strong> <span class="pill ${statusMeta(step.status)[1]}">${esc(statusMeta(step.status)[0])}</span></div>
      <div class="row">${actionBar}</div>
    </div>
    <p class="muted">${esc(step.intent)}</p>
    ${liveBanner}
    ${feedbackNotice}
    ${summaryHtml}
    ${checksHtml}
    ${feedbackFormHtml}
    ${changesHtml}
    <details><summary>Inspect code diff</summary>${renderDiffText(diffData?.diff || "")}</details>
    ${promptHtml}`;
}

function renderRules() {
  const v = state.vision;
  if (v) {
    $("vSummary").value = v.summary || "";
    $("vGoals").value = (v.goals || []).join("\n");
    $("vNonGoals").value = (v.non_goals || []).join("\n");
    $("toggleLockBtn").textContent = v.locked ? "Unlock rules" : "Lock rules";

    const prot = [];
    const forbid = [];
    (v.rules || []).forEach((r, idx) => {
      if (r.ProtectedPath) prot.push({ idx, path: r.ProtectedPath });
      if (r.ForbidImport) forbid.push({ idx, ...r.ForbidImport });
    });

    $("protectedChips").innerHTML = prot.length === 0
      ? `<span class="muted small">No protected files yet.</span>`
      : prot.map((p) => `<span class="chip">${esc(p.path)} <button type="button" class="rm" aria-label="Remove" data-rm-rule="${p.idx}">×</button></span>`).join("");

    $("forbidChips").innerHTML = forbid.length === 0
      ? `<span class="muted small">No blocked imports yet.</span>`
      : forbid.map((f) => `<span class="chip">${esc(f.from)} → ${esc(f.to)} <button type="button" class="rm" aria-label="Remove" data-rm-rule="${f.idx}">×</button></span>`).join("");
  }

  const intl = state.integrations;
  if (intl) {
    $("clientsList").innerHTML = (intl.clients || []).map((c) => `
      <div class="row between">
        <div>
          <strong>${esc(c.label)}</strong>
          <span class="pill neutral">${c.global ? "Global" : "Project"}</span>
          <span class="muted small">${esc(c.config_path)}</span>
        </div>
        <button type="button" class="btn ${c.connected ? "secondary" : "primary"} small-btn" data-connect-client="${esc(c.id)}" data-global="${c.global ? "true" : "false"}">
          ${c.connected ? "Reconnect" : "Connect"}
        </button>
      </div>`).join("");

    const hookInstalled = intl.hook_status === "installed";
    $("hookStatusText").textContent = hookInstalled
      ? "Active — commits outside approved steps are blocked."
      : intl.hook_status === "foreign_hook"
        ? "A custom pre-commit hook already exists."
        : "Off — enable to verify staged commits automatically.";
    $("toggleHookBtn").textContent = hookInstalled ? "Disable commit check" : "Enable commit check";
    $("toggleHookBtn").dataset.enabled = String(!hookInstalled);
    $("genericSnippet").textContent = intl.generic_snippet || "";
    $("starterPromptBox").textContent = intl.starter_prompt || "";
  }
}

async function loadReviewDiff() {
  chooseDefaultReviewStep();
  if (!state.reviewStepId) {
    state.reviewDiff = null;
    renderReview();
    return;
  }
  try {
    state.reviewDiff = await api(`/api/v1/steps/${encodeURIComponent(state.reviewStepId)}/diff`);
  } catch (e) {
    showToast(e.message, true);
  }
  renderReview();
}

async function refreshAll() {
  const [status, codebase, vision, steps, integrations] = await Promise.all([
    api("/api/v1/status"),
    api("/api/v1/codebase"),
    api("/api/v1/vision").catch(() => null),
    api("/api/v1/steps"),
    api("/api/v1/integrations").catch(() => null),
  ]);
  state.status = status;
  state.revision = status.revision || null;
  state.codebase = codebase;
  state.vision = vision;
  state.steps = steps;
  state.integrations = integrations;
  renderTopbar();
  renderUnderstand();
  renderPlan();
  renderRules();
  await loadReviewDiff();
}

async function saveRulesDoc(mutator, msg) {
  const v = state.vision;
  if (!v) return;
  const next = JSON.parse(JSON.stringify(v));
  mutator(next);
  state.vision = await api("/api/v1/vision", {
    method: "PUT",
    body: JSON.stringify({
      summary: next.summary,
      goals: next.goals,
      non_goals: next.non_goals,
      decisions: next.decisions,
      rules: next.rules,
      locked: next.locked,
      expected_hash: v.content_hash,
    }),
  });
  await refreshAll();
  showToast(msg);
}

document.querySelectorAll(".tab").forEach((btn) => {
  btn.addEventListener("click", () => switchTab(btn.dataset.tab));
});
$("refreshMapBtn").addEventListener("click", () => refreshAll().then(() => showToast("Codebase map updated.")));
$("fileSearch").addEventListener("input", (e) => { state.search = e.target.value; renderUnderstand(); });
$("reviewStepSelect").addEventListener("change", (e) => { state.reviewStepId = e.target.value || null; loadReviewDiff(); });
$("reviewLockBtn").addEventListener("click", async () => {
  try { await api("/api/v1/vision/lock", { method: "POST" }); await refreshAll(); showToast("Project rules locked."); }
  catch (e) { showToast(e.message, true); }
});
$("toggleLockBtn").addEventListener("click", async () => {
  try {
    const ep = state.vision?.locked ? "/api/v1/vision/unlock" : "/api/v1/vision/lock";
    await api(ep, { method: "POST" });
    await refreshAll();
    showToast(state.vision?.locked ? "Rules locked." : "Rules unlocked for editing.");
  } catch (e) { showToast(e.message, true); }
});
$("saveVisionBtn").addEventListener("click", async () => {
  try {
    await saveRulesDoc((d) => {
      d.summary = $("vSummary").value.trim();
      d.goals = $("vGoals").value.split("\n").map((s) => s.trim()).filter(Boolean);
      d.non_goals = $("vNonGoals").value.split("\n").map((s) => s.trim()).filter(Boolean);
    }, "Project rules saved.");
  } catch (e) { showToast(e.message, true); }
});
$("addProtectBtn").addEventListener("click", async () => {
  const path = $("protectPathInput").value.trim();
  if (!path) return;
  try {
    await api("/api/v1/rules/protect", { method: "POST", body: JSON.stringify({ path, protected: true }) });
    $("protectPathInput").value = "";
    await refreshAll();
    showToast(`Protected ${path}.`);
  } catch (e) { showToast(e.message, true); }
});
$("addForbidBtn").addEventListener("click", async () => {
  const from = $("forbidFromInput").value.trim();
  const to = $("forbidToInput").value.trim();
  if (!from || !to) return;
  try {
    await saveRulesDoc((d) => {
      d.rules.push({ ForbidImport: { from, to } });
    }, "Added blocked connection rule.");
    $("forbidFromInput").value = "";
    $("forbidToInput").value = "";
  } catch (e) { showToast(e.message, true); }
});
$("toggleHookBtn").addEventListener("click", async (e) => {
  const enabled = e.currentTarget.dataset.enabled === "true";
  try { await api("/api/v1/hook", { method: "POST", body: JSON.stringify({ enabled }) }); await refreshAll(); showToast(enabled ? "Commit safety check enabled." : "Commit safety check disabled."); }
  catch (err) { showToast(err.message, true); }
});
$("copyStarterBtn").addEventListener("click", () => copyText(state.integrations?.starter_prompt || "", "Starter prompt"));

$("proposeForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const goal = $("goalInput").value.trim();
  if (!goal) return showToast("Describe what you want to build or fix first.", true);
  try {
    const res = await api("/api/v1/plan/propose", { method: "POST", body: JSON.stringify({ goal }) });
    $("goalInput").value = "";
    await refreshAll();
    showToast(`Proposed ${(res.steps || []).length} draft step(s).`);
  } catch (err) { showToast(err.message, true); }
});

$("manualStepForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const title = $("mTitle").value.trim();
  if (!title) return showToast("Step title is required.", true);
  try {
    await api("/api/v1/steps", {
      method: "POST",
      body: JSON.stringify({
        title,
        intent: $("mIntent").value.trim() || title,
        allowed_files: $("mAllow").value.split(",").map((s) => s.trim()).filter(Boolean),
        verify_cmd: $("mVerify").value.trim() || null,
      }),
    });
    e.target.reset();
    await refreshAll();
    showToast("Draft step added.");
  } catch (err) { showToast(err.message, true); }
});

document.addEventListener("submit", async (e) => {
  const feedbackId = e.target.dataset.feedbackForm;
  if (feedbackId) {
    e.preventDefault();
    const feedback = String(new FormData(e.target).get("feedback") || "").trim();
    if (!feedback) return;
    try {
      await api(`/api/v1/steps/${encodeURIComponent(feedbackId)}/feedback`, {
        method: "POST",
        body: JSON.stringify({ feedback }),
      });
      await refreshAll();
      showToast("Feedback saved — your AI assistant will receive it on its next Ultron check.");
    } catch (err) { showToast(err.message, true); }
    return;
  }

  const id = e.target.dataset.editForm;
  if (!id) return;
  e.preventDefault();
  const fd = new FormData(e.target);
  try {
    await api(`/api/v1/steps/${encodeURIComponent(id)}`, {
      method: "PUT",
      body: JSON.stringify({
        title: String(fd.get("title") || "").trim(),
        intent: String(fd.get("intent") || "").trim(),
        allowed_files: String(fd.get("allowed") || "").split(",").map((s) => s.trim()).filter(Boolean),
        forbidden_files: state.steps.find((s) => s.id === id)?.forbidden_files || [],
        verify_cmd: String(fd.get("verify") || "").trim() || null,
      }),
    });
    state.editingStepId = null;
    await refreshAll();
    showToast("Step updated.");
  } catch (err) { showToast(err.message, true); }
});

document.addEventListener("click", async (e) => {
  const t = e.target.closest("button");
  if (!t) return;
  try {
    if (t.dataset.area) { state.area = t.dataset.area; renderUnderstand(); }
    else if (t.dataset.pickFile) { state.selectedFile = t.dataset.pickFile; renderUnderstand(); }
    else if (t.id === "detailProtectBtn") {
      await api("/api/v1/rules/protect", { method: "POST", body: JSON.stringify({ path: t.dataset.path, protected: t.dataset.next === "true" }) });
      await refreshAll();
      showToast(t.dataset.next === "true" ? "File protected." : "File unprotected.");
    } else if (t.id === "planFromFileBtn") {
      $("goalInput").value = `Update ${t.dataset.path} `;
      switchTab("plan");
      $("goalInput").focus();
    } else if (t.id === "goPlanBtn") { switchTab("plan"); }
    else if (t.dataset.editStep) { state.editingStepId = t.dataset.editStep; renderPlan(); }
    else if (t.dataset.cancelEdit) { state.editingStepId = null; renderPlan(); }
    else if (t.dataset.deleteStep) {
      await api(`/api/v1/steps/${encodeURIComponent(t.dataset.deleteStep)}`, { method: "DELETE" });
      await refreshAll();
      showToast("Draft step removed.");
    } else if (t.dataset.approveStep) {
      await api(`/api/v1/steps/${encodeURIComponent(t.dataset.approveStep)}/approve-plan`, { method: "POST" });
      state.reviewStepId = t.dataset.approveStep;
      await refreshAll();
      showToast("Step approved and ready for AI.");
    } else if (t.dataset.openReview) {
      state.reviewStepId = t.dataset.openReview;
      switchTab("review");
    } else if (t.id === "copyAgentPromptBtn" || t.id === "copyPromptInlineBtn") {
      await copyText(state.reviewDiff?.agent_prompt || "", "Prompt for AI");
    } else if (t.dataset.runStep) {
      const runner = $("runnerPick")?.value || "api";
      await api(`/api/v1/steps/${encodeURIComponent(t.dataset.runStep)}/run`, { method: "POST", body: JSON.stringify({ runner }) });
      await refreshAll();
      showToast("Step finished — inspect changes below.");
    } else if (t.dataset.checkStep) {
      await api(`/api/v1/steps/${encodeURIComponent(t.dataset.checkStep)}/gate`, { method: "POST", body: JSON.stringify({ run_verify_cmd: true }) });
      await refreshAll();
      showToast("Safety checks updated.");
    } else if (t.dataset.acceptStep) {
      await api(`/api/v1/steps/${encodeURIComponent(t.dataset.acceptStep)}/merge`, { method: "POST", body: JSON.stringify({ force: false }) });
      await refreshAll();
      showToast("Changes accepted into project.");
    } else if (t.dataset.discardStep) {
      await api(`/api/v1/steps/${encodeURIComponent(t.dataset.discardStep)}/rollback`, { method: "POST" });
      await refreshAll();
      showToast("Changes discarded.");
    } else if (t.dataset.cancelStep) {
      await api(`/api/v1/steps/${encodeURIComponent(t.dataset.cancelStep)}/abort`, { method: "POST" });
      await refreshAll();
      showToast("Run cancelled.");
    } else if (t.dataset.rmRule !== undefined) {
      const idx = Number(t.dataset.rmRule);
      await saveRulesDoc((d) => { d.rules.splice(idx, 1); }, "Rule removed.");
    } else if (t.dataset.connectClient) {
      const global = t.dataset.global === "true";
      const out = await api("/api/v1/connect", { method: "POST", body: JSON.stringify({ client: t.dataset.connectClient, global, sync_instructions: true }) });
      await refreshAll();
      const extra = (out.synced_instruction_files || []).length > 1 ? " & synced auto-loaded rules" : "";
      showToast(`Connected ${out.client}${extra}.`);
    }
  } catch (err) { showToast(err.message, true); }
});

setInterval(async () => {
  if (document.hidden || state.editingStepId) return;
  const activeTag = document.activeElement?.tagName;
  if (activeTag === "INPUT" || activeTag === "TEXTAREA") return;
  try {
    const res = await api("/api/v1/revision");
    if (state.revision && res.revision && res.revision !== state.revision) {
      await refreshAll();
    }
  } catch {}
}, 2500);

refreshAll().catch((err) => showToast(err.message, true));
