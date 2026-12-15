const state = {
  cockpit: null,
  diff: null,
  grounding: null,
  posture: "plan",
  selectedFile: null,
  filter: "",
  busy: false,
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
  let data = {};
  if (text) {
    try { data = JSON.parse(text); }
    catch { data = { error: text }; }
  }
  if (!res.ok) throw new Error(data.error || `Request failed (${res.status})`);
  return data;
}

async function withBusy(btn, fn) {
  if (btn) btn.disabled = true;
  state.busy = true;
  try {
    return await fn();
  } catch (err) {
    showToast(err.message || "Action failed", true);
  } finally {
    state.busy = false;
    if (btn) btn.disabled = false;
  }
}

function parseMeta(raw) {
  try { return JSON.parse(raw || "{}"); }
  catch { return {}; }
}

function statusPill(status) {
  const k = String(status || "").toLowerCase();
  if (k === "draft") return ["Draft", "neutral"];
  if (k === "approved") return ["Ready for AI", "ok"];
  if (k === "running") return ["In progress", "warn"];
  if (k === "gated") return ["Ready to review", "warn"];
  if (k === "merged") return ["Accepted", "ok"];
  if (k === "rolledback") return ["Discarded", "neutral"];
  return [status || "Unknown", "neutral"];
}

function openDetailsKeys(container) {
  return new Set(
    Array.from(container.querySelectorAll("details[open][data-detail-key]"))
      .map((d) => d.dataset.detailKey)
  );
}

function restoreDetailsKeys(container, keys) {
  if (!keys.size) return;
  container.querySelectorAll("details[data-detail-key]").forEach((d) => {
    if (keys.has(d.dataset.detailKey)) d.open = true;
  });
}

function renderTopbar() {
  const c = state.cockpit;
  if (!c) return;
  const st = c.status || {};
  const parts = String(st.repo_root || "").split(/[\\/]/).filter(Boolean);
  $("repoName").textContent = parts[parts.length - 1] || "Repository";
  $("repoPath").textContent = st.repo_root || "";

  const lock = $("lockBadge");
  if (c.vision?.dirty) {
    lock.textContent = "Rules changed outside app";
    lock.className = "pill-btn err";
  } else if (c.vision?.locked) {
    lock.textContent = "Rules locked";
    lock.className = "pill-btn ok";
  } else {
    lock.textContent = "Rules unlocked";
    lock.className = "pill-btn warn";
  }

  const ag = (c.integrations?.clients || []).find((x) => x.id === "antigravity");
  const mcp = $("mcpBadge");
  if (ag?.connected) {
    mcp.textContent = c.api_ready ? "Antigravity MCP + API" : "Antigravity MCP live";
    mcp.className = "pill ok";
  } else {
    mcp.textContent = "MCP not connected";
    mcp.className = "pill warn";
  }

  const pct = Number(st.telemetry?.avg_compression_pct || 0);
  const badge = $("savingsBadge");
  if (st.telemetry?.total_events > 0 && pct > 0) {
    badge.textContent = `${pct.toFixed(0)}% focused`;
    badge.classList.remove("hidden");
  } else {
    badge.classList.add("hidden");
  }
}

function renderPostureUI() {
  document.querySelectorAll("[data-posture]").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.posture === state.posture);
  });
  const submit = $("sendPromptBtn");
  if (state.posture === "challenge") submit.textContent = "Challenge idea";
  else if (state.posture === "plan") submit.textContent = "Propose plan";
  else submit.textContent = "Send steer / build";
}

function renderThread() {
  const c = state.cockpit;
  const listEl = $("threadList");
  if (!c) return;
  const messages = c.chat || [];
  if (messages.length === 0) {
    listEl.innerHTML = `<div class="msg"><strong>Ready when you are</strong><div class="msg-body muted">Pin files in Focus Context or drop specs into the composer, check Grounding on the right, then run Challenge, Plan, or Build.</div></div>`;
  } else {
    const stepsById = Object.fromEntries((c.steps || []).map((s) => [s.id, s]));
    listEl.innerHTML = messages.map((m) => {
      const meta = parseMeta(m.metadata_json);
      const stepCards = (meta.step_ids || []).map((sid) => {
        const s = stepsById[sid];
        if (!s) return "";
        const [lbl, cls] = statusPill(s.status);
        const kind = String(s.status || "").toLowerCase();
        return `<div class="step-card">
          <div class="row between"><strong>${esc(s.title)}</strong><span class="pill ${cls}">${esc(lbl)}</span></div>
          <div class="chip-row">${(s.allowed_files || []).map((f) => `<span class="pill neutral">${esc(f)}</span>`).join("")}</div>
          ${kind === "draft" ? `<div class="row">
            <button type="button" class="btn primary small-btn" data-approve-step="${esc(s.id)}">Approve</button>
            <button type="button" class="btn danger small-btn" data-delete-step="${esc(s.id)}">Remove</button>
          </div>` : ""}
        </div>`;
      }).join("");
      const badge = meta.read_only
        ? `<span class="pill warn">Read-Only Challenge</span>`
        : `<span class="pill neutral">${esc(m.posture)}</span>`;
      return `<div class="msg ${m.role === "user" ? "user" : ""}">
        <div class="row between">
          <div class="row"><strong>${m.role === "user" ? "You" : "Ultron"}</strong>${badge}</div>
          <button type="button" class="cut-btn" title="Cut turn from thread" data-cut-msg="${m.id}">×</button>
        </div>
        <div class="msg-body">${esc(m.content)}</div>
        ${stepCards ? `<div class="stack">${stepCards}</div>` : ""}
      </div>`;
    }).join("");
    listEl.scrollTop = listEl.scrollHeight;
  }
}

function renderActiveStep() {
  const c = state.cockpit;
  const host = $("activeStepCard");
  if (!c) return;
  const openKeys = openDetailsKeys(host);
  const steps = c.steps || [];
  const active = steps.find((s) => ["gated", "running", "approved"].includes(String(s.status || "").toLowerCase()))
    || [...steps].reverse().find((s) => String(s.status || "").toLowerCase() === "draft");

  if (!active) {
    host.innerHTML = "";
    return;
  }
  const kind = String(active.status || "").toLowerCase();
  const [lbl, cls] = statusPill(active.status);
  const diff = state.diff && state.diff.step_id === active.id ? state.diff : null;
  const runners = (c.status?.runners || []).filter((r) => r.name !== "packet" && r.allow_auto_edit);
  let actions = "";
  if (kind === "draft") {
    actions = `<button type="button" class="btn primary small-btn" data-approve-step="${esc(active.id)}">Approve</button>
      <button type="button" class="btn danger small-btn" data-delete-step="${esc(active.id)}">Remove</button>`;
  } else if (kind === "approved") {
    actions = runners.length > 0
      ? `<select id="runnerPick">${runners.map((r) => `<option value="${esc(r.name)}">${esc(r.name)}</option>`).join("")}</select>
         <button type="button" class="btn primary small-btn" data-run-step="${esc(active.id)}">Run step</button>`
      : `<button type="button" class="btn secondary small-btn" id="copyPromptBtn">Copy prompt</button>`;
  } else if (kind === "running") {
    const canRerun = Boolean(active.human_feedback) && !active.runner_pid && runners.length > 0;
    actions = `${canRerun ? `<button type="button" class="btn primary small-btn" data-run-step="${esc(active.id)}">Re-run step</button>` : ""}
      <button type="button" class="btn primary small-btn" data-check-step="${esc(active.id)}">Check changes</button>
      <button type="button" class="btn secondary small-btn" data-cancel-step="${esc(active.id)}">Cancel run</button>
      <button type="button" class="btn danger small-btn" data-discard-step="${esc(active.id)}">Discard</button>`;
  } else if (kind === "gated") {
    const passed = Boolean(active.last_gate?.passed);
    actions = `<button type="button" class="btn primary small-btn" data-accept-step="${esc(active.id)}" ${passed ? "" : "disabled"}>Accept changes</button>
      <button type="button" class="btn secondary small-btn" data-check-step="${esc(active.id)}">Check again</button>
      <button type="button" class="btn danger small-btn" data-discard-step="${esc(active.id)}">Discard</button>`;
  }

  const abs = diff?.abstraction;
  const absCls = abs?.level === "tight" ? "ok" : abs?.level === "layered" ? "warn" : "err";
  const absHtml = abs ? `<div class="step-card">
    <div class="row between"><strong>Code Abstraction</strong><span class="pill ${absCls}">${esc(abs.label)}</span></div>
    <div class="small">${esc(abs.summary)}</div>
    ${abs.flatten_prompt ? `<div><button type="button" class="btn secondary small-btn" data-flatten-step="${esc(active.id)}">Flatten / Keep Concrete</button></div>` : ""}
  </div>` : "";

  const checksHtml = (diff?.plain_checks || []).map((ck) => `
    <div class="check-row ${ck.passed ? "pass" : "fail"}">
      <strong>${ck.passed ? "✓" : "✕"}</strong>
      <div><div><strong>${esc(ck.label)}</strong></div><div class="small muted">${esc(ck.detail)}</div></div>
    </div>`).join("");

  const changesHtml = (diff?.change_summary || []).map((ch) =>
    `<div class="small"><span class="mono"><strong>${esc(ch.path)}</strong></span> (+${ch.lines_added}/-${ch.lines_removed}): ${esc(ch.headline)}</div>`
  ).join("");

  const diffHtml = diff?.diff ? diff.diff.split("\n").map((line) => {
    const cName = line.startsWith("+") && !line.startsWith("+++") ? "diff-add"
      : line.startsWith("-") && !line.startsWith("---") ? "diff-del" : "";
    return cName ? `<span class="${cName}">${esc(line)}</span>` : esc(line);
  }).join("\n") : "";

  host.innerHTML = `<div class="step-card">
    <div class="row between">
      <div><strong>${esc(active.title)}</strong> <span class="pill ${cls}">${esc(lbl)}</span></div>
      <div class="row">${actions}</div>
    </div>
    ${active.human_feedback ? `<div class="warn-banner"><strong>Steer sent:</strong> ${esc(active.human_feedback)}</div>` : ""}
    ${active.agent_summary ? `<div class="small muted"><strong>AI:</strong> ${esc(active.agent_summary)}</div>` : ""}
    ${absHtml}
    ${checksHtml ? `<div class="stack">${checksHtml}</div>` : ""}
    ${changesHtml ? `<div class="stack">${changesHtml}</div>` : ""}
    ${diffHtml ? `<details data-detail-key="active-diff"><summary class="small muted">Inspect code diff</summary><pre class="diff-box">${diffHtml}</pre></details>` : ""}
    ${diff?.agent_prompt ? `<details data-detail-key="active-prompt"><summary class="small muted">Manual prompt fallback</summary><pre class="code-box">${esc(diff.agent_prompt)}</pre></details>` : ""}
  </div>`;
  restoreDetailsKeys(host, openKeys);
}

function renderRail() {
  const c = state.cockpit;
  if (!c) return;
  $("strictGateToggle").checked = Boolean(c.settings?.strict_gate);

  const g = state.grounding;
  const gPill = $("groundingPill");
  const absDiff = state.diff?.abstraction;
  const gBox = $("groundingBox");
  if (g) {
    const gCls = g.level === "concrete" ? "ok" : g.level === "needs_focus" ? "warn" : "err";
    gPill.textContent = `${g.label} (${g.score}/100)`;
    gPill.className = `pill ${gCls}`;
    const sugg = (g.suggested_files || []).map((f) =>
      `<button type="button" class="chip" data-pin-file="${esc(f)}">+ Pin ${esc(f)}</button>`
    ).join("");
    gBox.innerHTML = `<div class="stack">
      <div>${esc(g.recommendation)}</div>
      <div class="muted">${(g.reasons || []).map(esc).join(" · ")}</div>
      ${sugg ? `<div class="chip-row">${sugg}</div>` : ""}
    </div>`;
  } else if (absDiff) {
    const aCls = absDiff.level === "tight" ? "ok" : absDiff.level === "layered" ? "warn" : "err";
    gPill.textContent = `Diff: ${absDiff.label}`;
    gPill.className = `pill ${aCls}`;
    gBox.innerHTML = `<div>${esc(absDiff.summary)}</div>`;
  } else {
    gPill.textContent = "Waiting";
    gPill.className = "pill neutral";
    gBox.innerHTML = `<span class="muted">Type a goal or pin files to measure concreteness and blast radius.</span>`;
  }

  const pins = c.focus_pins || [];
  $("focusCount").textContent = `${pins.length} pinned`;
  $("pinnedChips").innerHTML = pins.length === 0
    ? `<span class="muted small">No files pinned — click below or type @file.</span>`
    : pins.map((p) => `<span class="chip active">${esc(p.path)} <button type="button" class="rm" data-unpin="${esc(p.path)}" data-pin-kind="${esc(p.kind)}">×</button></span>`).join("");

  const pinSet = new Set(pins.map((p) => p.path));
  const files = c.codebase?.files || [];
  const q = state.filter.trim().toLowerCase();
  const visible = files.filter((f) => !q || f.path.toLowerCase().includes(q)
    || (f.symbols || []).some((s) => s.toLowerCase().includes(q)));
  if (!state.selectedFile && visible.length) state.selectedFile = visible[0].path;
  $("repoFilesList").innerHTML = visible.length === 0
    ? `<span class="muted small">No matching files.</span>`
    : visible.slice(0, 60).map((f) => {
      const isPin = pinSet.has(f.path);
      return `<div class="file-item ${state.selectedFile === f.path ? "selected" : ""}">
        <button type="button" class="cut-btn mono" style="text-align:left;flex:1" data-inspect="${esc(f.path)}">${esc(f.path)}</button>
        <div class="row">
          ${f.caller_count > 0 ? `<span class="pill neutral">${f.caller_count}c</span>` : ""}
          ${f.is_protected ? `<span class="pill ok">Prot</span>` : ""}
          <button type="button" class="btn small-btn ${isPin ? "primary" : "secondary"}" data-toggle-pin="${esc(f.path)}" data-next-pin="${!isPin}">${isPin ? "Pinned" : "Pin"}</button>
        </div>
      </div>`;
    }).join("");

  const docs = c.docs || [];
  $("docsList").innerHTML = docs.length === 0
    ? `<span class="muted">No local docs yet. Drop files into the prompt composer.</span>`
    : docs.map((d) => `<div class="row between">
      <span class="mono">${esc(d.doc_path)}</span>
      <span class="pill ${d.status === "ok" ? "ok" : "warn"}">${esc(d.status)} · ${d.md_tokens}t</span>
    </div>`).join("");

  const hp = Math.round(c.codebase?.health_score ?? 100);
  const hEl = $("healthStat");
  hEl.textContent = `${hp}% health`;
  hEl.className = `pill ${hp >= 80 ? "ok" : hp >= 55 ? "warn" : "err"}`;

  const warns = c.codebase?.warnings || [];
  $("warningsList").innerHTML = warns.slice(0, 4).map((w) =>
    `<div class="warn-banner"><strong>${esc(w.title)}:</strong> ${esc(w.explanation)}</div>`
  ).join("");

  const sel = files.find((f) => f.path === state.selectedFile);
  $("inspectBox").innerHTML = !sel
    ? `<span class="muted">Select a file above to see callers, dependencies, and Protect toggle.</span>`
    : `<div class="row between">
        <strong class="mono">${esc(sel.path)}</strong>
        <button type="button" class="btn secondary small-btn" data-protect-file="${esc(sel.path)}" data-next="${!sel.is_protected}">${sel.is_protected ? "Unprotect" : "Protect"}</button>
      </div>
      <div>Used by (${sel.caller_count}): ${esc((sel.callers || []).join(", ") || "none")}</div>
      <div>Depends on (${(sel.dependencies || []).length}): ${esc((sel.dependencies || []).join(", ") || "none")}</div>`;
}

function renderRulesModal() {
  const c = state.cockpit;
  if (!c) return;
  const v = c.vision;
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
    $("protectedChips").innerHTML = prot.map((p) =>
      `<span class="chip">${esc(p.path)} <button type="button" class="rm" data-rm-rule="${p.idx}">×</button></span>`
    ).join("") || `<span class="muted small">None</span>`;
    $("forbidChips").innerHTML = forbid.map((f) =>
      `<span class="chip">${esc(f.from)} → ${esc(f.to)} <button type="button" class="rm" data-rm-rule="${f.idx}">×</button></span>`
    ).join("") || `<span class="muted small">None</span>`;
  }
  const intl = c.integrations;
  if (intl) {
    $("clientsList").innerHTML = (intl.clients || []).map((cl) => `
      <div class="row between">
        <span><strong>${esc(cl.label)}</strong></span>
        <button type="button" class="btn ${cl.connected ? "secondary" : "primary"} small-btn" data-connect="${esc(cl.id)}" data-global="${cl.global}">
          ${cl.connected ? "Reconnect" : "Connect"}
        </button>
      </div>`).join("");
    const on = intl.hook_status === "installed";
    $("hookStatusText").textContent = on ? "Git commit hook active" : "Git commit hook off";
    $("toggleHookBtn").textContent = on ? "Disable hook" : "Enable hook";
    $("toggleHookBtn").dataset.enabled = String(!on);
    $("starterPromptBox").textContent = intl.starter_prompt || "";
    $("genericSnippet").textContent = intl.generic_snippet || "";
  }
}

async function refreshAll() {
  const data = await api("/api/v1/cockpit");
  state.cockpit = data;
  state.revision = data.status?.revision || null;
  if (data.settings?.posture) state.posture = data.settings.posture;

  const active = (data.steps || []).find((s) =>
    ["gated", "running", "approved"].includes(String(s.status || "").toLowerCase())
  );
  state.diff = active
    ? await api(`/api/v1/steps/${encodeURIComponent(active.id)}/diff`).catch(() => null)
    : null;

  renderTopbar();
  renderPostureUI();
  renderThread();
  renderActiveStep();
  renderRail();
  renderRulesModal();
}

let groundTimer = null;
function scheduleGrounding() {
  clearTimeout(groundTimer);
  groundTimer = setTimeout(async () => {
    try {
      state.grounding = await api("/api/v1/cockpit/grounding", {
        method: "POST",
        body: JSON.stringify({ goal: $("promptInput").value }),
      });
      renderRail();
    } catch {}
  }, 240);
}

async function uploadFiles(fileList) {
  for (const file of Array.from(fileList || [])) {
    const buf = await file.arrayBuffer();
    const bytes = new Uint8Array(buf);
    let b64 = "";
    for (let i = 0; i < bytes.length; i += 0x8000) {
      b64 += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    }
    await api("/api/v1/docs/upload", {
      method: "POST",
      body: JSON.stringify({ filename: file.name, content_base64: btoa(b64) }),
    });
    showToast(`Embedded ${file.name} into .ultron/docs/`);
  }
  await refreshAll();
}

async function saveVisionDoc(mutator, msg) {
  const v = state.cockpit?.vision;
  if (!v) return;
  const next = JSON.parse(JSON.stringify(v));
  mutator(next);
  await api("/api/v1/vision", {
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

$("promptForm").addEventListener("submit", (e) => {
  e.preventDefault();
  const message = $("promptInput").value.trim();
  if (!message) return showToast("Enter a prompt first.", true);
  withBusy($("sendPromptBtn"), async () => {
    const out = await api("/api/v1/cockpit/prompt", {
      method: "POST",
      body: JSON.stringify({ message, posture: state.posture }),
    });
    $("promptInput").value = "";
    state.grounding = out.grounding || null;
    await refreshAll();
  });
});

$("promptInput").addEventListener("input", () => {
  scheduleGrounding();
  const val = $("promptInput").value;
  const match = val.match(/@([^\s@]*)$/);
  const picker = $("atPicker");
  const files = state.cockpit?.codebase?.files || [];
  if (!match || !files.length) return picker.classList.add("hidden");
  const q = match[1].toLowerCase();
  const hits = files.filter((f) => f.path.toLowerCase().includes(q)).slice(0, 8);
  if (!hits.length) return picker.classList.add("hidden");
  picker.innerHTML = hits.map((f) =>
    `<button type="button" class="at-item mono" data-at-pick="${esc(f.path)}">@${esc(f.path)}</button>`
  ).join("");
  picker.classList.remove("hidden");
});

$("fileFilterInput").addEventListener("input", (e) => { state.filter = e.target.value; renderRail(); });
$("strictGateToggle").addEventListener("change", (e) => withBusy(null, async () => {
  await api("/api/v1/cockpit/settings", {
    method: "PUT",
    body: JSON.stringify({ posture: state.posture, strict_gate: e.target.checked }),
  });
  await refreshAll();
  showToast(e.target.checked ? "Strict Gate enabled." : "Strict Gate set to advisory.");
}));

$("openRulesBtn").addEventListener("click", () => $("rulesModal").showModal());
$("closeRulesBtn").addEventListener("click", () => $("rulesModal").close());
$("attachDocBtn").addEventListener("click", () => $("docFileInput").click());
$("docFileInput").addEventListener("change", (e) => withBusy($("attachDocBtn"), () => uploadFiles(e.target.files)));
$("clearChatBtn").addEventListener("click", () => withBusy($("clearChatBtn"), async () => {
  await api("/api/v1/chat/clear", { method: "POST" });
  await refreshAll();
  showToast("Cleared thread for a fresh start.");
}));

const composer = $("promptForm");
composer.addEventListener("dragover", (e) => { e.preventDefault(); composer.classList.add("drag-over"); });
composer.addEventListener("dragleave", () => composer.classList.remove("drag-over"));
composer.addEventListener("drop", (e) => {
  e.preventDefault();
  composer.classList.remove("drag-over");
  withBusy($("attachDocBtn"), () => uploadFiles(e.dataTransfer?.files));
});

$("saveVisionBtn").addEventListener("click", () => withBusy($("saveVisionBtn"), () => saveVisionDoc((d) => {
  d.summary = $("vSummary").value.trim();
  d.goals = $("vGoals").value.split("\n").map((s) => s.trim()).filter(Boolean);
  d.non_goals = $("vNonGoals").value.split("\n").map((s) => s.trim()).filter(Boolean);
}, "Rules saved.")));
$("addProtectBtn").addEventListener("click", () => withBusy($("addProtectBtn"), async () => {
  const path = $("protectPathInput").value.trim();
  if (!path) return;
  await api("/api/v1/rules/protect", { method: "POST", body: JSON.stringify({ path, protected: true }) });
  $("protectPathInput").value = "";
  await refreshAll();
  showToast(`Protected ${path}.`);
}));
$("addForbidBtn").addEventListener("click", () => withBusy($("addForbidBtn"), async () => {
  const from = $("forbidFromInput").value.trim();
  const to = $("forbidToInput").value.trim();
  if (!from || !to) return;
  await saveVisionDoc((d) => { d.rules.push({ ForbidImport: { from, to } }); }, "Added blocked import.");
  $("forbidFromInput").value = "";
  $("forbidToInput").value = "";
}));
$("toggleHookBtn").addEventListener("click", (e) => withBusy(e.currentTarget, async () => {
  const enabled = e.currentTarget.dataset.enabled === "true";
  await api("/api/v1/hook", { method: "POST", body: JSON.stringify({ enabled }) });
  await refreshAll();
}));

document.addEventListener("click", (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  if (b.dataset.posture) {
    state.posture = b.dataset.posture;
    renderPostureUI();
    api("/api/v1/cockpit/settings", {
      method: "PUT",
      body: JSON.stringify({ posture: state.posture, strict_gate: Boolean(state.cockpit?.settings?.strict_gate) }),
    }).catch(() => {});
  } else if (b.dataset.inspect) {
    state.selectedFile = b.dataset.inspect;
    renderRail();
  } else if (b.dataset.atPick) {
    const inp = $("promptInput");
    inp.value = inp.value.replace(/@[^\s@]*$/, `@${b.dataset.atPick} `);
    $("atPicker").classList.add("hidden");
    api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path: b.dataset.atPick, kind: "file", pinned: true }) })
      .then(() => { refreshAll(); scheduleGrounding(); }).catch((err) => showToast(err.message, true));
  } else if (b.dataset.pinFile) {
    withBusy(b, async () => {
      await api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path: b.dataset.pinFile, kind: "file", pinned: true }) });
      await refreshAll(); scheduleGrounding();
    });
  } else if (b.dataset.togglePin) {
    withBusy(b, async () => {
      await api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path: b.dataset.togglePin, kind: "file", pinned: b.dataset.nextPin === "true" }) });
      await refreshAll(); scheduleGrounding();
    });
  } else if (b.dataset.unpin) {
    withBusy(b, async () => {
      await api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path: b.dataset.unpin, kind: b.dataset.pinKind || "file", pinned: false }) });
      await refreshAll(); scheduleGrounding();
    });
  } else if (b.dataset.cutMsg) {
    withBusy(b, async () => { await api(`/api/v1/chat/${b.dataset.cutMsg}`, { method: "DELETE" }); await refreshAll(); });
  } else if (b.id === "lockBadge" || b.id === "toggleLockBtn") {
    withBusy(b, async () => {
      const ep = state.cockpit?.vision?.locked ? "/api/v1/vision/unlock" : "/api/v1/vision/lock";
      await api(ep, { method: "POST" }); await refreshAll();
    });
  } else if (b.dataset.protectFile) {
    withBusy(b, async () => {
      await api("/api/v1/rules/protect", { method: "POST", body: JSON.stringify({ path: b.dataset.protectFile, protected: b.dataset.next === "true" }) });
      await refreshAll();
    });
  } else if (b.dataset.approveStep) {
    withBusy(b, async () => { await api(`/api/v1/steps/${encodeURIComponent(b.dataset.approveStep)}/approve-plan`, { method: "POST" }); await refreshAll(); showToast("Step approved for Antigravity."); });
  } else if (b.dataset.deleteStep) {
    withBusy(b, async () => { await api(`/api/v1/steps/${encodeURIComponent(b.dataset.deleteStep)}`, { method: "DELETE" }); await refreshAll(); });
  } else if (b.dataset.runStep) {
    withBusy(b, async () => { await api(`/api/v1/steps/${encodeURIComponent(b.dataset.runStep)}/run`, { method: "POST", body: JSON.stringify({ runner: $("runnerPick")?.value || "api" }) }); await refreshAll(); });
  } else if (b.dataset.checkStep) {
    withBusy(b, async () => { await api(`/api/v1/steps/${encodeURIComponent(b.dataset.checkStep)}/gate`, { method: "POST", body: JSON.stringify({ run_verify_cmd: true }) }); await refreshAll(); });
  } else if (b.dataset.acceptStep) {
    withBusy(b, async () => { await api(`/api/v1/steps/${encodeURIComponent(b.dataset.acceptStep)}/merge`, { method: "POST", body: JSON.stringify({ force: false }) }); await refreshAll(); showToast("Changes accepted."); });
  } else if (b.dataset.discardStep) {
    withBusy(b, async () => { await api(`/api/v1/steps/${encodeURIComponent(b.dataset.discardStep)}/rollback`, { method: "POST" }); await refreshAll(); showToast("Changes discarded."); });
  } else if (b.dataset.cancelStep) {
    withBusy(b, async () => { await api(`/api/v1/steps/${encodeURIComponent(b.dataset.cancelStep)}/abort`, { method: "POST" }); await refreshAll(); showToast("Run cancelled."); });
  } else if (b.dataset.flattenStep) {
    const prompt = state.diff?.abstraction?.flatten_prompt || "Simplify over-abstracted wrappers into concrete code.";
    withBusy(b, async () => {
      await api(`/api/v1/steps/${encodeURIComponent(b.dataset.flattenStep)}/feedback`, { method: "POST", body: JSON.stringify({ feedback: prompt }) });
      await refreshAll();
      showToast("Flatten steer sent — Antigravity or Re-run will simplify.");
    });
  } else if (b.id === "copyPromptBtn") {
    navigator.clipboard.writeText(state.diff?.agent_prompt || "")
      .then(() => showToast("Prompt copied."))
      .catch(() => showToast("Copy failed — expand Manual prompt fallback.", true));
  } else if (b.dataset.rmRule !== undefined) {
    withBusy(b, () => saveVisionDoc((d) => { d.rules.splice(Number(b.dataset.rmRule), 1); }, "Rule removed."));
  } else if (b.dataset.connect) {
    withBusy(b, async () => {
      await api("/api/v1/connect", { method: "POST", body: JSON.stringify({ client: b.dataset.connect, global: b.dataset.global === "true", sync_instructions: true }) });
      await refreshAll();
      showToast(`Connected ${b.dataset.connect}.`);
    });
  }
});

setInterval(async () => {
  if (document.hidden || state.busy) return;
  const tag = document.activeElement?.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA") return;
  try {
    const res = await api("/api/v1/revision");
    if (state.revision && res.revision && res.revision !== state.revision) {
      await refreshAll();
    }
  } catch {}
}, 2500);

refreshAll().catch((err) => showToast(err.message, true));
