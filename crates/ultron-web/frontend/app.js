const state = {
  cockpit: null,
  diff: null,
  grounding: null,
  posture: "plan",
  selectedFile: null,
  selectedStepId: null,
  editingStepId: null,
  showAllFiles: false,
  showAllWarnings: false,
  atIdx: 0,
  atHits: [],
  filter: "",
  busy: false,
  offline: false,
  groundSeq: 0,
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

function initTheme() {
  const saved = window.localStorage.getItem("ultron_theme");
  const dark = saved ? saved === "dark" : window.matchMedia("(prefers-color-scheme: dark)").matches;
  applyTheme(dark ? "dark" : "light", false);
}

function applyTheme(mode, persist = true) {
  document.documentElement.dataset.theme = mode;
  if (persist) window.localStorage.setItem("ultron_theme", mode);
  const btn = $("themeToggleBtn");
  if (btn) btn.textContent = mode === "dark" ? "Light theme" : "Dark theme";
}

let toastTimer = null;
function showToast(msg, isError = false) {
  const el = $("toast");
  el.textContent = msg;
  el.className = `toast ${isError ? "err" : "ok"}`;
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => el.classList.add("hidden"), 4500);
}

function setOffline(isOffline) {
  state.offline = isOffline;
  $("offlineBanner").classList.toggle("hidden", !isOffline);
  renderTopbar();
}

async function api(url, opts = {}) {
  const res = await window.fetch(url, {
    headers: { "Content-Type": "application/json", ...opts.headers },
    ...opts,
  });
  const text = await res.text();
  let data = {};
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = { error: text };
    }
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
    return undefined;
  } finally {
    state.busy = false;
    if (btn) btn.disabled = false;
  }
}

function parseMeta(raw) {
  try {
    return JSON.parse(raw || "{}");
  } catch {
    return {};
  }
}

function statusMeta(status) {
  const map = {
    draft: ["Draft", "neutral"],
    approved: ["Ready for AI", "ok"],
    running: ["In progress", "warn"],
    gated: ["Ready to review", "warn"],
    merged: ["Accepted", "ok"],
    rolledback: ["Discarded", "neutral"],
  };
  return map[String(status || "").toLowerCase()] || [status || "Unknown", "neutral"];
}

function openDetailsKeys(container) {
  return new Set(
    Array.from(container.querySelectorAll("details[open][data-detail-key]")).map(
      (d) => d.dataset.detailKey
    )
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
    lock.textContent = "Rules changed externally";
    lock.className = "ctrl-pill err";
  } else if (c.vision?.locked) {
    lock.textContent = "Rules locked";
    lock.className = "ctrl-pill ok";
  } else {
    lock.textContent = "Rules unlocked";
    lock.className = "ctrl-pill warn";
  }

  const ag = (c.integrations?.clients || []).find((x) => x.id === "antigravity");
  const mcp = $("mcpBadge");
  if (state.offline) {
    mcp.textContent = "Server offline";
    mcp.className = "badge err";
  } else if (ag?.connected) {
    mcp.textContent = c.api_ready ? "Antigravity MCP + API" : "Antigravity MCP live";
    mcp.className = "badge ok";
  } else {
    mcp.textContent = "MCP not connected";
    mcp.className = "badge warn";
  }

  const pct = Number(st.telemetry?.avg_compression_pct || 0);
  const badge = $("savingsBadge");
  const show = st.telemetry?.total_events > 0 && pct > 0;
  badge.textContent = show ? `${pct.toFixed(0)}% focused` : "";
  badge.classList.toggle("hidden", !show);
}

function renderPostureUI() {
  document.querySelectorAll("[data-posture]").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.posture === state.posture);
  });
  const labels = { challenge: "Challenge idea", plan: "Propose plan", build: "Send steer / build" };
  $("sendPromptBtn").textContent = labels[state.posture] || "Propose plan";
}

function renderThread(scrollBottom = false) {
  const c = state.cockpit;
  const listEl = $("threadList");
  if (!c) return;
  const messages = c.chat || [];
  if (messages.length === 0) {
    listEl.innerHTML = `<div class="msg"><strong>Ready when you are</strong><div class="msg-body muted">Pin files in Focus Context or drop specs into the composer, check Grounding on the right, then run Challenge, Plan, or Build.</div></div>`;
    return;
  }
  const nearBottom = listEl.scrollHeight - listEl.scrollTop - listEl.clientHeight < 64;
  const stepsById = Object.fromEntries((c.steps || []).map((s) => [s.id, s]));
  listEl.innerHTML = messages.map((m) => renderThreadMessage(m, stepsById)).join("");
  if (scrollBottom || nearBottom) listEl.scrollTop = listEl.scrollHeight;
}

function renderThreadMessage(m, stepsById) {
  const meta = parseMeta(m.metadata_json);
  const stepCards = (meta.step_ids || [])
    .map((sid) => stepsById[sid])
    .filter(Boolean)
    .map((s) => {
      const [lbl, cls] = statusMeta(s.status);
      const isDraft = String(s.status || "").toLowerCase() === "draft";
      return `<div class="step-card">
        <div class="row between"><strong>${esc(s.title)}</strong><span class="badge ${cls}">${esc(lbl)}</span></div>
        <div class="chip-row">${(s.allowed_files || []).map((f) => `<span class="badge neutral mono">${esc(f)}</span>`).join("")}</div>
        ${isDraft ? `<div class="row">
          <button type="button" class="btn primary small-btn" data-approve-step="${esc(s.id)}">Approve</button>
          <button type="button" class="btn secondary small-btn" data-select-step="${esc(s.id)}">Inspect / edit</button>
          <button type="button" class="btn danger small-btn" data-delete-step="${esc(s.id)}">Remove</button>
        </div>` : ""}
      </div>`;
    })
    .join("");
  const badge = meta.read_only
    ? `<span class="badge warn">Read-Only Challenge</span>`
    : `<span class="badge neutral">${esc(m.posture)}</span>`;
  return `<div class="msg ${m.role === "user" ? "user" : ""}">
    <div class="row between">
      <div class="row"><strong>${m.role === "user" ? "You" : "Ultron"}</strong>${badge}</div>
      <button type="button" class="cut-btn" title="Cut turn from thread" data-cut-msg="${m.id}">×</button>
    </div>
    <div class="msg-body">${esc(m.content)}</div>
    ${stepCards ? `<div class="stack">${stepCards}</div>` : ""}
  </div>`;
}

function pickSelectedStep(steps) {
  const queue = steps.filter(
    (s) => !["merged", "rolledback"].includes(String(s.status || "").toLowerCase())
  );
  let active = queue.find((s) => s.id === state.selectedStepId);
  if (!active) {
    active =
      queue.find((s) => ["gated", "running", "approved"].includes(String(s.status || "").toLowerCase())) ||
      queue[0] ||
      null;
  }
  state.selectedStepId = active ? active.id : null;
  return { queue, active };
}

function buildStepActions(active, runners, editing) {
  const kind = String(active.status || "").toLowerCase();
  if (kind === "draft") {
    return `<button type="button" class="btn primary small-btn" data-approve-step="${esc(active.id)}">Approve</button>
      <button type="button" class="btn secondary small-btn" data-edit-step="${esc(active.id)}">${editing ? "Cancel edit" : "Edit scope"}</button>
      <button type="button" class="btn danger small-btn" data-delete-step="${esc(active.id)}">Remove</button>`;
  }
  if (kind === "approved") {
    return runners.length > 0
      ? `<select id="runnerPick" aria-label="Runner">${runners.map((r) => `<option value="${esc(r.name)}">${esc(r.name)}</option>`).join("")}</select>
         <button type="button" class="btn primary small-btn" data-run-step="${esc(active.id)}">Run step</button>`
      : `<button type="button" class="btn secondary small-btn" id="copyPromptBtn">Copy prompt</button>`;
  }
  if (kind === "running") {
    const canRerun = Boolean(active.human_feedback) && !active.runner_pid && runners.length > 0;
    return `${canRerun ? `<button type="button" class="btn primary small-btn" data-run-step="${esc(active.id)}">Re-run step</button>` : ""}
      <button type="button" class="btn primary small-btn" data-check-step="${esc(active.id)}">Check changes</button>
      <button type="button" class="btn secondary small-btn" data-cancel-step="${esc(active.id)}">Cancel run</button>
      <button type="button" class="btn danger small-btn" data-discard-step="${esc(active.id)}">Discard</button>`;
  }
  if (kind === "gated") {
    const passed = Boolean(active.last_gate?.passed);
    return `<button type="button" class="btn primary small-btn" data-accept-step="${esc(active.id)}" ${passed ? "" : "disabled"}>Accept changes</button>
      <button type="button" class="btn secondary small-btn" data-check-step="${esc(active.id)}">Check again</button>
      <button type="button" class="btn danger small-btn" data-discard-step="${esc(active.id)}">Discard</button>`;
  }
  return "";
}

function renderStepChecks(checks) {
  return checks
    .map((ck) => {
      const st = ck.status || (ck.passed ? "pass" : "fail");
      const icon = st === "pass" ? "✓" : st === "not_run" ? "○" : "✕";
      return `<div class="check-row ${esc(st)}">
        <strong>${icon}</strong>
        <div><div><strong>${esc(ck.label)}</strong></div><div class="small muted">${esc(ck.detail)}</div></div>
      </div>`;
    })
    .join("");
}

function renderStepDiffHtml(diff) {
  if (!diff?.diff) return "";
  return diff.diff
    .split("\n")
    .map((line) => {
      const cName = line.startsWith("+") && !line.startsWith("+++") ? "diff-add"
        : line.startsWith("-") && !line.startsWith("---") ? "diff-del" : "";
      return cName ? `<span class="${cName}">${esc(line)}</span>` : esc(line);
    })
    .join("\n");
}

function renderStepAbstractionBox(activeId, abs) {
  if (!abs) return "";
  const absCls = abs.level === "tight" ? "ok" : abs.level === "layered" ? "warn" : "err";
  return `<div class="scope-box stack tight-gap">
    <div class="row between"><strong>Code Abstraction</strong><span class="badge ${absCls}">${esc(abs.label)}</span></div>
    <div class="small">${esc(abs.summary)}</div>
    ${abs.flatten_prompt ? `<div><button type="button" class="btn secondary small-btn" data-flatten-step="${esc(activeId)}">Flatten / Keep Concrete</button></div>` : ""}
  </div>`;
}

function renderScopeEditor(active, editing) {
  if (!editing) return "";
  return `<div class="scope-box stack tight-gap">
    <label for="editAllowedInput">Writable files (comma or newline separated)</label>
    <textarea id="editAllowedInput" rows="2">${esc((active.allowed_files || []).join("\n"))}</textarea>
    <label for="editVerifyInput">Verify command</label>
    <input id="editVerifyInput" type="text" value="${esc(active.verify_cmd || "")}" placeholder="e.g. cargo test">
    <div class="row"><button type="button" class="btn primary small-btn" data-save-scope="${esc(active.id)}">Save scope</button></div>
  </div>`;
}

function renderStepHeaderAndScope(active, actions) {
  const [lbl, cls] = statusMeta(active.status);
  const scopeChips = (active.allowed_files || []).map((f) => `<span class="badge neutral mono">${esc(f)}</span>`).join("");
  const verifyLabel = active.verify_cmd ? `<span class="mono">${esc(active.verify_cmd)}</span>` : "No test command configured";
  return `<div class="row between">
      <div><span class="mono small muted">#${active.seq} · ${esc(active.id)}</span> <strong>${esc(active.title)}</strong> <span class="badge ${cls}">${esc(lbl)}</span></div>
      <div class="row">${actions}</div>
    </div>
    <div class="scope-box stack tight-gap small">
      <div><strong>Goal:</strong> ${esc(active.intent || active.title)}</div>
      <div class="row"><strong>Writable scope:</strong> ${scopeChips || `<span class="badge warn">No writable files scoped</span>`}</div>
      <div><strong>Verify:</strong> ${verifyLabel}</div>
    </div>`;
}

function renderActiveStep() {
  const c = state.cockpit;
  const panel = $("stepQueuePanel");
  const host = $("activeStepCard");
  if (!c) return;
  const openKeys = openDetailsKeys(host);
  const { queue, active } = pickSelectedStep(c.steps || []);
  panel.classList.toggle("hidden", queue.length === 0);
  if (!active) {
    host.innerHTML = "";
    return;
  }

  $("stepQueueLabel").textContent = `Steps (${queue.length} active or queued)`;
  $("stepQueueBar").innerHTML = queue
    .map((s) => `<button type="button" class="${s.id === active.id ? "chip active" : "chip"}" data-select-step="${esc(s.id)}">#${s.seq} · ${esc(statusMeta(s.status)[0])} · ${esc(s.title.slice(0, 34))}</button>`)
    .join("");

  const editing = state.editingStepId === active.id;
  const diff = state.diff && state.diff.step_id === active.id ? state.diff : null;
  const runners = (c.status?.runners || []).filter((r) => r.name !== "packet" && r.allow_auto_edit);
  const actions = buildStepActions(active, runners, editing);
  const changesHtml = (diff?.change_summary || []).map((ch) => `<div class="small"><span class="mono"><strong>${esc(ch.path)}</strong></span> (+${ch.lines_added}/-${ch.lines_removed}): ${esc(ch.headline)}</div>`).join("");
  const diffHtml = renderStepDiffHtml(diff);
  const checksHtml = diff?.plain_checks?.length ? `<div class="stack tight-gap">${renderStepChecks(diff.plain_checks)}</div>` : "";

  host.innerHTML = `<div class="step-card">
    ${renderStepHeaderAndScope(active, actions)}
    ${renderScopeEditor(active, editing)}
    ${active.human_feedback ? `<div class="warn-banner"><strong>Steer sent:</strong> ${esc(active.human_feedback)}</div>` : ""}
    ${active.agent_summary ? `<div class="small muted"><strong>AI:</strong> ${esc(active.agent_summary)}</div>` : ""}
    ${renderStepAbstractionBox(active.id, diff?.abstraction)}
    ${checksHtml}
    ${changesHtml ? `<div class="stack tight-gap">${changesHtml}</div>` : ""}
    ${diffHtml ? `<details data-detail-key="active-diff"><summary class="small muted">Inspect code diff</summary><pre class="diff-box">${diffHtml}</pre></details>` : ""}
    ${diff?.agent_prompt ? `<details data-detail-key="active-prompt"><summary class="small muted">Manual prompt fallback</summary><pre class="code-box">${esc(diff.agent_prompt)}</pre></details>` : ""}
  </div>`;
  restoreDetailsKeys(host, openKeys);
}

function renderGroundingCard(c) {
  $("strictGateToggle").checked = Boolean(c.settings?.strict_gate);
  const g = state.grounding;
  const gPill = $("groundingPill");
  const absDiff = state.diff?.abstraction;
  const gBox = $("groundingBox");

  if (g?.error) {
    gPill.textContent = "Check error";
    gPill.className = "badge err";
    gBox.textContent = g.error;
  } else if (g) {
    const gCls = g.level === "concrete" ? "ok" : g.level === "needs_focus" ? "warn" : "err";
    gPill.textContent = `${g.label} (${g.score}/100)`;
    gPill.className = `badge ${gCls}`;
    const sugg = (g.suggested_files || []).map((f) => `<button type="button" class="chip" data-pin-file="${esc(f)}">+ Pin ${esc(f)}</button>`).join("");
    gBox.innerHTML = `<div class="stack tight-gap">
      <div>${esc(g.recommendation)}</div>
      <div class="muted">${(g.reasons || []).map(esc).join(" · ")}</div>
      ${sugg ? `<div class="chip-row">${sugg}</div>` : ""}
    </div>`;
  } else if (absDiff) {
    const aCls = absDiff.level === "tight" ? "ok" : absDiff.level === "layered" ? "warn" : "err";
    gPill.textContent = `Diff: ${absDiff.label}`;
    gPill.className = `badge ${aCls}`;
    gBox.textContent = absDiff.summary;
  } else {
    gPill.textContent = "Waiting";
    gPill.className = "badge neutral";
    gBox.innerHTML = `<span class="muted">Type a goal or pin files to measure concreteness and blast radius.</span>`;
  }
}

function renderRepoFileRow(f, isPin) {
  return `<div class="file-item ${state.selectedFile === f.path ? "selected" : ""}">
    <button type="button" class="file-name-btn mono" data-inspect="${esc(f.path)}">${esc(f.path)}</button>
    <div class="row">
      ${f.caller_count > 0 ? `<span class="badge neutral">${f.caller_count} callers</span>` : ""}
      ${f.is_protected ? `<span class="badge ok">Protected</span>` : ""}
      <button type="button" class="btn small-btn ${isPin ? "primary" : "secondary"}" data-toggle-pin="${esc(f.path)}" data-pin-kind="file" data-next-pin="${!isPin}">${isPin ? "Pinned" : "Pin"}</button>
    </div>
  </div>`;
}

function renderFocusCard(c) {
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

  const limit = state.showAllFiles ? visible.length : 40;
  const shown = visible.slice(0, limit);
  $("repoFilesMeta").innerHTML = visible.length > 40
    ? `<span>Showing ${shown.length} of ${visible.length} files</span><button type="button" class="btn secondary small-btn" id="toggleAllFilesBtn">${state.showAllFiles ? "Show 40" : `Show all ${visible.length}`}</button>`
    : `<span>${visible.length} file(s)</span>`;

  $("repoFilesList").innerHTML = shown.length === 0
    ? `<span class="muted small">No matching files.</span>`
    : shown.map((f) => renderRepoFileRow(f, pinSet.has(f.path))).join("");

  const docs = c.docs || [];
  $("docsList").innerHTML = docs.length === 0
    ? `<span class="muted">No local docs yet. Drop files into the prompt composer.</span>`
    : docs.map((d) => {
      const isDocPin = pinSet.has(d.doc_path);
      return `<div class="row between">
        <span class="mono">${esc(d.doc_path)}</span>
        <div class="row">
          <span class="badge ${d.status === "ok" ? "ok" : "warn"}">${esc(d.status)} · ${d.md_tokens}t</span>
          <button type="button" class="btn small-btn ${isDocPin ? "primary" : "secondary"}" data-toggle-pin="${esc(d.doc_path)}" data-pin-kind="doc" data-next-pin="${!isDocPin}">${isDocPin ? "Pinned" : "Pin"}</button>
        </div>
      </div>`;
    }).join("");
}

function renderBlastCard(c) {
  const hp = Math.round(c.codebase?.health_score ?? 100);
  const hEl = $("healthStat");
  hEl.textContent = `${hp}% health`;
  hEl.className = `badge ${hp >= 80 ? "ok" : hp >= 55 ? "warn" : "err"}`;

  const files = c.codebase?.files || [];
  const sel = files.find((f) => f.path === state.selectedFile);
  $("inspectBox").innerHTML = !sel
    ? `<span class="muted">Select a file above to see callers, dependencies, and Protect toggle.</span>`
    : `<div class="row between">
        <strong class="mono">${esc(sel.path)}</strong>
        <button type="button" class="btn secondary small-btn" data-protect-file="${esc(sel.path)}" data-next="${!sel.is_protected}">${sel.is_protected ? "Unprotect" : "Protect"}</button>
      </div>
      <div>Used by (${sel.caller_count}): ${esc((sel.callers || []).join(", ") || "none")}</div>
      <div>Depends on (${(sel.dependencies || []).length}): ${esc((sel.dependencies || []).join(", ") || "none")}</div>`;

  const warns = c.codebase?.warnings || [];
  const shownWarns = state.showAllWarnings ? warns : warns.slice(0, 3);
  $("warningsMeta").innerHTML = warns.length > 3
    ? `<span>${warns.length} warnings (showing ${shownWarns.length})</span><button type="button" class="btn secondary small-btn" id="toggleAllWarnsBtn">${state.showAllWarnings ? "Collapse" : "Show all"}</button>`
    : `<span>${warns.length} warning(s)</span>`;
  $("warningsList").innerHTML = shownWarns
    .map((w) => {
      const target = w.files?.[0] || "";
      return `<button type="button" class="warn-btn" data-inspect="${esc(target)}"><strong>${esc(w.title)}:</strong> ${esc(w.explanation)}</button>`;
    })
    .join("");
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
    $("protectedChips").innerHTML = prot.map((p) => `<span class="chip">${esc(p.path)} <button type="button" class="rm" data-rm-rule="${p.idx}">×</button></span>`).join("") || `<span class="muted small">None</span>`;
    $("forbidChips").innerHTML = forbid.map((f) => `<span class="chip">${esc(f.from)} → ${esc(f.to)} <button type="button" class="rm" data-rm-rule="${f.idx}">×</button></span>`).join("") || `<span class="muted small">None</span>`;
  }
  const intl = c.integrations;
  if (intl) {
    $("clientsList").innerHTML = (intl.clients || [])
      .map((cl) => `<div class="row between">
        <span><strong>${esc(cl.label)}</strong></span>
        <button type="button" class="btn ${cl.connected ? "secondary" : "primary"} small-btn" data-connect="${esc(cl.id)}" data-global="${cl.global}">
          ${cl.connected ? "Reconnect" : "Connect"}
        </button>
      </div>`)
      .join("");
    const on = intl.hook_status === "installed";
    $("hookStatusText").textContent = on ? "Git commit hook active" : "Git commit hook off";
    $("toggleHookBtn").textContent = on ? "Disable hook" : "Enable hook";
    $("toggleHookBtn").dataset.enabled = String(!on);
    $("starterPromptBox").textContent = intl.starter_prompt || "";
    $("genericSnippet").textContent = intl.generic_snippet || "";
  }
}

async function refreshAll(opts = {}) {
  const data = await api("/api/v1/cockpit");
  state.cockpit = data;
  state.revision = data.status?.revision || null;
  if (state.offline) setOffline(false);
  if (data.settings?.posture) state.posture = data.settings.posture;

  const { active } = pickSelectedStep(data.steps || []);
  const shouldDiff = active && ["running", "gated", "approved"].includes(String(active.status || "").toLowerCase());
  state.diff = shouldDiff
    ? await api(`/api/v1/steps/${encodeURIComponent(active.id)}/diff`).catch((err) => {
        showToast(`Could not load step diff: ${err.message}`, true);
        return null;
      })
    : null;

  renderTopbar();
  renderPostureUI();
  renderActiveStep();
  renderThread(Boolean(opts.scrollBottom));
  renderGroundingCard(data);
  renderFocusCard(data);
  renderBlastCard(data);
  if (!$("rulesModal").open || opts.syncModal) renderRulesModal();
}

let groundTimer = null;
function scheduleGrounding() {
  window.clearTimeout(groundTimer);
  const seq = ++state.groundSeq;
  groundTimer = window.setTimeout(async () => {
    try {
      const rep = await api("/api/v1/cockpit/grounding", {
        method: "POST",
        body: JSON.stringify({ goal: $("promptInput").value }),
      });
      if (seq !== state.groundSeq) return;
      state.grounding = rep;
    } catch (err) {
      if (seq !== state.groundSeq) return;
      state.grounding = { error: err.message || "Grounding check unavailable" };
    }
    if (state.cockpit) renderGroundingCard(state.cockpit);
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
      body: JSON.stringify({ filename: file.name, content_base64: window.btoa(b64) }),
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
  await refreshAll({ syncModal: true });
  showToast(msg);
}

function renderAtPicker() {
  const inp = $("promptInput");
  const pos = inp.selectionStart ?? inp.value.length;
  const match = inp.value.slice(0, pos).match(/@([^\s@]*)$/);
  const picker = $("atPicker");
  const files = state.cockpit?.codebase?.files || [];
  if (!match || !files.length) {
    state.atHits = [];
    return picker.classList.add("hidden");
  }
  const q = match[1].toLowerCase();
  state.atHits = files.filter((f) => f.path.toLowerCase().includes(q)).slice(0, 8);
  if (!state.atHits.length) return picker.classList.add("hidden");
  state.atIdx = Math.min(state.atIdx, state.atHits.length - 1);
  picker.innerHTML = state.atHits
    .map((f, idx) => `<button type="button" class="at-item mono ${idx === state.atIdx ? "active" : ""}" data-at-pick="${esc(f.path)}">@${esc(f.path)}</button>`)
    .join("");
  picker.classList.remove("hidden");
}

function applyAtPick(path) {
  const inp = $("promptInput");
  const pos = inp.selectionStart ?? inp.value.length;
  const before = inp.value.slice(0, pos).replace(/@[^\s@]*$/, `@${path} `);
  const after = inp.value.slice(pos);
  inp.value = before + after;
  inp.selectionStart = inp.selectionEnd = before.length;
  $("atPicker").classList.add("hidden");
  state.atHits = [];
  api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path, kind: "file", pinned: true }) })
    .then(() => refreshAll())
    .then(() => scheduleGrounding())
    .catch((err) => showToast(err.message, true));
}

function handlePromptKeydown(e) {
  const pickerOpen = !$("atPicker").classList.contains("hidden") && state.atHits.length > 0;
  if (pickerOpen && ["ArrowDown", "ArrowUp", "Enter", "Escape"].includes(e.key)) {
    e.preventDefault();
    if (e.key === "Escape") return $("atPicker").classList.add("hidden");
    if (e.key === "ArrowDown") state.atIdx = (state.atIdx + 1) % state.atHits.length;
    if (e.key === "ArrowUp") state.atIdx = (state.atIdx - 1 + state.atHits.length) % state.atHits.length;
    if (e.key === "Enter") return applyAtPick(state.atHits[state.atIdx].path);
    return renderAtPicker();
  }
  if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
    e.preventDefault();
    $("promptForm").requestSubmit();
  }
}

function submitScopeEdit(stepId) {
  const s = (state.cockpit?.steps || []).find((x) => x.id === stepId);
  if (!s) return Promise.resolve();
  const allowed = $("editAllowedInput").value.split(/[\n,]/).map((x) => x.trim()).filter(Boolean);
  const verify = $("editVerifyInput").value.trim() || null;
  return api(`/api/v1/steps/${encodeURIComponent(stepId)}`, {
    method: "PUT",
    body: JSON.stringify({ title: s.title, intent: s.intent, allowed_files: allowed, forbidden_files: s.forbidden_files || [], verify_cmd: verify }),
  }).then(() => {
    state.editingStepId = null;
    showToast("Updated step scope.");
    return refreshAll();
  });
}

const CLICK_HANDLERS = [
  ["themeToggleBtn", (b) => b.id === "themeToggleBtn", () => applyTheme(document.documentElement.dataset.theme === "dark" ? "light" : "dark")],
  ["openModal", (b) => b.id === "openRulesBtn" || b.id === "lockBadge", () => {
    renderRulesModal();
    $("rulesModal").showModal();
  }],
  ["toggleFiles", (b) => b.id === "toggleAllFilesBtn", () => {
    state.showAllFiles = !state.showAllFiles;
    if (state.cockpit) renderFocusCard(state.cockpit);
  }],
  ["toggleWarns", (b) => b.id === "toggleAllWarnsBtn", () => {
    state.showAllWarnings = !state.showAllWarnings;
    if (state.cockpit) renderBlastCard(state.cockpit);
  }],
  ["posture", (b) => Boolean(b.dataset.posture), (b) => {
    state.posture = b.dataset.posture; renderPostureUI();
    api("/api/v1/cockpit/settings", { method: "PUT", body: JSON.stringify({ posture: state.posture, strict_gate: Boolean(state.cockpit?.settings?.strict_gate) }) }).catch((err) => showToast(`Could not save posture: ${err.message}`, true));
  }],
  ["inspect", (b) => Boolean(b.dataset.inspect), (b) => {
    state.selectedFile = b.dataset.inspect;
    if (state.cockpit) { renderFocusCard(state.cockpit); renderBlastCard(state.cockpit); }
  }],
  ["selectStep", (b) => Boolean(b.dataset.selectStep), (b) => { state.selectedStepId = b.dataset.selectStep; state.editingStepId = null; withBusy(null, () => refreshAll()); }],
  ["editStep", (b) => Boolean(b.dataset.editStep), (b) => { state.editingStepId = state.editingStepId === b.dataset.editStep ? null : b.dataset.editStep; renderActiveStep(); }],
  ["saveScope", (b) => Boolean(b.dataset.saveScope), (b) => withBusy(b, () => submitScopeEdit(b.dataset.saveScope))],
  ["atPick", (b) => Boolean(b.dataset.atPick), (b) => applyAtPick(b.dataset.atPick)],
  ["pinFile", (b) => Boolean(b.dataset.pinFile), (b) => withBusy(b, async () => { await api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path: b.dataset.pinFile, kind: "file", pinned: true }) }); await refreshAll(); scheduleGrounding(); })],
  ["togglePin", (b) => Boolean(b.dataset.togglePin), (b) => withBusy(b, async () => { await api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path: b.dataset.togglePin, kind: b.dataset.pinKind || "file", pinned: b.dataset.nextPin === "true" }) }); await refreshAll(); scheduleGrounding(); })],
  ["unpin", (b) => Boolean(b.dataset.unpin), (b) => withBusy(b, async () => { await api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path: b.dataset.unpin, kind: b.dataset.pinKind || "file", pinned: false }) }); await refreshAll(); scheduleGrounding(); })],
  ["cutMsg", (b) => Boolean(b.dataset.cutMsg), (b) => withBusy(b, () => api(`/api/v1/chat/${b.dataset.cutMsg}`, { method: "DELETE" }).then(() => refreshAll()))],
  ["toggleLock", (b) => b.id === "toggleLockBtn", (b) => withBusy(b, async () => { await api(state.cockpit?.vision?.locked ? "/api/v1/vision/unlock" : "/api/v1/vision/lock", { method: "POST" }); await refreshAll({ syncModal: true }); })],
  ["protectFile", (b) => Boolean(b.dataset.protectFile), (b) => withBusy(b, () => api("/api/v1/rules/protect", { method: "POST", body: JSON.stringify({ path: b.dataset.protectFile, protected: b.dataset.next === "true" }) }).then(() => refreshAll()))],
  ["approveStep", (b) => Boolean(b.dataset.approveStep), (b) => withBusy(b, async () => { await api(`/api/v1/steps/${encodeURIComponent(b.dataset.approveStep)}/approve-plan`, { method: "POST" }); state.selectedStepId = b.dataset.approveStep; await refreshAll(); showToast("Step approved for Antigravity."); })],
  ["deleteStep", (b) => Boolean(b.dataset.deleteStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.deleteStep)}`, { method: "DELETE" }).then(() => refreshAll()))],
  ["runStep", (b) => Boolean(b.dataset.runStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.runStep)}/run`, { method: "POST", body: JSON.stringify({ runner: $("runnerPick")?.value || "api" }) }).then(() => refreshAll()))],
  ["checkStep", (b) => Boolean(b.dataset.checkStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.checkStep)}/gate`, { method: "POST", body: JSON.stringify({ run_verify_cmd: true }) }).then(() => refreshAll()))],
  ["acceptStep", (b) => Boolean(b.dataset.acceptStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.acceptStep)}/merge`, { method: "POST", body: JSON.stringify({ force: false }) }).then(() => refreshAll()).then(() => showToast("Changes accepted.")))],
  ["discardStep", (b) => Boolean(b.dataset.discardStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.discardStep)}/rollback`, { method: "POST" }).then(() => refreshAll()).then(() => showToast("Changes discarded.")))],
  ["cancelStep", (b) => Boolean(b.dataset.cancelStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.cancelStep)}/abort`, { method: "POST" }).then(() => refreshAll()).then(() => showToast("Run cancelled.")))],
  ["flattenStep", (b) => Boolean(b.dataset.flattenStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.flattenStep)}/feedback`, { method: "POST", body: JSON.stringify({ feedback: state.diff?.abstraction?.flatten_prompt || "Simplify over-abstracted wrappers into concrete code." }) }).then(() => refreshAll()).then(() => showToast("Flatten steer sent.")))],
  ["copyPrompt", (b) => b.id === "copyPromptBtn", () => window.navigator.clipboard.writeText(state.diff?.agent_prompt || "").then(() => showToast("Prompt copied.")).catch(() => showToast("Copy failed — expand Manual prompt fallback.", true))],
  ["rmRule", (b) => b.dataset.rmRule !== undefined, (b) => withBusy(b, () => saveVisionDoc((d) => { d.rules.splice(Number(b.dataset.rmRule), 1); }, "Rule removed."))],
  ["connect", (b) => Boolean(b.dataset.connect), (b) => withBusy(b, () => api("/api/v1/connect", { method: "POST", body: JSON.stringify({ client: b.dataset.connect, global: b.dataset.global === "true", sync_instructions: true }) }).then(() => refreshAll({ syncModal: true })).then(() => showToast(`Connected ${b.dataset.connect}.`)))],
];

function bindEvents() {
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
      if (out.steps?.[0]?.id) state.selectedStepId = out.steps[0].id;
      await refreshAll({ scrollBottom: true });
    });
  });

  $("promptInput").addEventListener("input", () => {
    scheduleGrounding();
    renderAtPicker();
  });
  $("promptInput").addEventListener("keydown", handlePromptKeydown);

  $("fileFilterInput").addEventListener("input", (e) => {
    state.filter = e.target.value;
    if (state.cockpit) renderFocusCard(state.cockpit);
  });

  $("strictGateToggle").addEventListener("change", (e) => withBusy(e.currentTarget, async () => {
    await api("/api/v1/cockpit/settings", {
      method: "PUT",
      body: JSON.stringify({ posture: state.posture, strict_gate: e.target.checked }),
    });
    await refreshAll();
    showToast(e.target.checked ? "Strict Gate enabled." : "Strict Gate set to advisory.");
  }));

  $("closeRulesBtn").addEventListener("click", () => $("rulesModal").close());
  $("attachDocBtn").addEventListener("click", () => $("docFileInput").click());
  $("docFileInput").addEventListener("change", (e) => {
    const inp = e.currentTarget;
    withBusy($("attachDocBtn"), () => uploadFiles(inp.files)).finally(() => {
      inp.value = "";
    });
  });

  $("clearChatBtn").addEventListener("click", () => withBusy($("clearChatBtn"), async () => {
    await api("/api/v1/chat/clear", { method: "POST" });
    await refreshAll();
    showToast("Cleared thread for a fresh start.");
  }));

  const composer = $("promptForm");
  composer.addEventListener("dragover", (e) => {
    e.preventDefault();
    composer.classList.add("drag-over");
  });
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
    await refreshAll({ syncModal: true });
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
    await api("/api/v1/hook", { method: "POST", body: JSON.stringify({ enabled: e.currentTarget.dataset.enabled === "true" }) });
    await refreshAll({ syncModal: true });
  }));

  document.addEventListener("click", (e) => {
    const b = e.target.closest("button");
    if (!b) return;
    const hit = CLICK_HANDLERS.find(([, match]) => match(b));
    if (hit) hit[2](b);
  });
}

window.setInterval(async () => {
  if (document.hidden || state.busy) return;
  const tag = document.activeElement?.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA") return;
  try {
    const res = await api("/api/v1/revision");
    if (state.offline) setOffline(false);
    if (state.revision && res.revision && res.revision !== state.revision) {
      await refreshAll();
    }
  } catch {
    if (!state.offline) setOffline(true);
  }
}, 2500);

initTheme();
bindEvents();
refreshAll().catch((err) => showToast(err.message, true));
