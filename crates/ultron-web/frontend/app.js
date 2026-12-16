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
    approved: ["Ready", "ok"],
    running: ["Running", "warn"],
    gated: ["Review", "warn"],
    merged: ["Done", "ok"],
    rolledback: ["Undone", "neutral"],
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
  const nameEl = $("repoName");
  nameEl.textContent = parts[parts.length - 1] || "Repository";
  nameEl.title = st.repo_root || "";

  const ag = (c.integrations?.clients || []).find((x) => x.id === "antigravity");
  const mcp = $("mcpBadge");
  if (state.offline) {
    mcp.textContent = "Server offline";
    mcp.className = "badge err";
  } else if (ag?.connected) {
    mcp.textContent = c.api_ready ? "Antigravity + API" : "Antigravity live";
    mcp.className = "badge ok";
  } else {
    mcp.textContent = "MCP not connected";
    mcp.className = "badge warn";
  }

  const pinCount = (c.focus_pins || []).length;
  const docCount = (c.docs || []).length;
  const totalAttached = pinCount + docCount;
  $("openFilesBtn").textContent = totalAttached > 0 ? `Files (${totalAttached})` : "Files";

  const needsSetup = c.vision?.dirty || !c.vision?.locked;
  $("openSettingsBtn").textContent = needsSetup ? "Settings !" : "Settings";
}

function renderPostureUI() {
  document.querySelectorAll("[data-posture]").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.posture === state.posture);
  });
  const labels = { challenge: "Ask", plan: "Plan", build: "Build" };
  $("sendPromptBtn").textContent = labels[state.posture] || "Plan";
}

function renderThread(scrollBottom = false) {
  const c = state.cockpit;
  const listEl = $("threadList");
  if (!c) return;
  const messages = c.chat || [];
  if (messages.length === 0) {
    listEl.innerHTML = `<div class="empty-state">
      <h2>Text Ultron what you want to build or check</h2>
      <div class="small muted">Ask reads safely without touching files. Plan breaks a goal into scoped steps. Build prepares a step for Antigravity or an API runner. Drop docs or type @ anytime.</div>
    </div>`;
    return;
  }
  const nearBottom = listEl.scrollHeight - listEl.scrollTop - listEl.clientHeight < 64;
  const stepsById = Object.fromEntries((c.steps || []).map((s) => [s.id, s]));
  listEl.innerHTML = messages.map((m) => renderThreadMessage(m, stepsById)).join("");
  if (scrollBottom || nearBottom) listEl.scrollTop = listEl.scrollHeight;
}

function renderTranslationExtras(meta) {
  const t = meta.translation;
  const parts = [];
  if (t?.mapped_terms?.length) {
    const pills = t.mapped_terms
      .slice(0, 4)
      .map(([slang, tech]) => `<span class="badge neutral">${esc(slang)} → ${esc(tech)}</span>`)
      .join("");
    parts.push(`<div class="chip-row">${pills}</div>`);
  }
  if (meta.needs_clarification && meta.suggested_files?.length) {
    const sugg = meta.suggested_files
      .map((f) => `<button type="button" class="chip" data-pin-file="${esc(f)}">+ @${esc(f)}</button>`)
      .join("");
    parts.push(`<div class="chip-row">${sugg}</div>`);
  }
  if (t?.technical_spec) {
    const targets = t.target_files?.length
      ? `<div class="mono muted">${t.target_files.map(esc).join(", ")}</div>`
      : "";
    parts.push(`<details><summary class="small muted">Technical brief for AI</summary><div class="scope-box small stack tight-gap"><div>${esc(t.technical_spec)}</div>${targets}</div></details>`);
  }
  return parts.join("");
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
          <button type="button" class="btn secondary small-btn" data-edit-step="${esc(s.id)}">Edit</button>
          <button type="button" class="btn danger small-btn" data-delete-step="${esc(s.id)}">Cancel</button>
        </div>` : ""}
      </div>`;
    })
    .join("");
  const modeLabel = meta.read_only ? "Ask" : m.posture === "build" ? "Build" : m.posture === "plan" ? "Plan" : m.posture;
  return `<div class="msg ${m.role === "user" ? "user" : ""}">
    <div class="row between">
      <div class="row"><strong>${m.role === "user" ? "You" : "Ultron"}</strong><span class="badge ${meta.read_only ? "warn" : "neutral"}">${esc(modeLabel)}</span></div>
      <button type="button" class="cut-btn" title="Remove message" data-cut-msg="${m.id}">×</button>
    </div>
    <div class="msg-body">${esc(m.content)}</div>
    ${renderTranslationExtras(meta)}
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
      <button type="button" class="btn secondary small-btn" data-edit-step="${esc(active.id)}">${editing ? "Done" : "Edit"}</button>
      <button type="button" class="btn danger small-btn" data-delete-step="${esc(active.id)}">Cancel</button>`;
  }
  if (kind === "approved") {
    return runners.length > 0
      ? `<select id="runnerPick" aria-label="Runner">${runners.map((r) => `<option value="${esc(r.name)}">${esc(r.name)}</option>`).join("")}</select>
         <button type="button" class="btn primary small-btn" data-run-step="${esc(active.id)}">Run</button>`
      : `<button type="button" class="btn secondary small-btn" id="copyPromptBtn">Copy task prompt</button>`;
  }
  if (kind === "running") {
    const canRerun = Boolean(active.human_feedback) && !active.runner_pid && runners.length > 0;
    return `${canRerun ? `<button type="button" class="btn primary small-btn" data-run-step="${esc(active.id)}">Re-run</button>` : ""}
      <button type="button" class="btn primary small-btn" data-check-step="${esc(active.id)}">Check</button>
      <button type="button" class="btn secondary small-btn" data-cancel-step="${esc(active.id)}">Stop</button>
      <button type="button" class="btn danger small-btn" data-discard-step="${esc(active.id)}">Undo</button>`;
  }
  if (kind === "gated") {
    const passed = Boolean(active.last_gate?.passed);
    return `<button type="button" class="btn primary small-btn" data-accept-step="${esc(active.id)}" ${passed ? "" : "disabled"}>Keep</button>
      <button type="button" class="btn secondary small-btn" data-check-step="${esc(active.id)}">Re-check</button>
      <button type="button" class="btn danger small-btn" data-discard-step="${esc(active.id)}">Undo</button>`;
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

function renderScopeEditor(active, editing) {
  if (!editing) return "";
  return `<div class="scope-box stack tight-gap">
    <label for="editAllowedInput">Files it can touch (one per line or comma)</label>
    <textarea id="editAllowedInput" rows="2">${esc((active.allowed_files || []).join("\n"))}</textarea>
    <label for="editVerifyInput">Test command</label>
    <input id="editVerifyInput" type="text" value="${esc(active.verify_cmd || "")}" placeholder="e.g. cargo test">
    <div class="row"><button type="button" class="btn primary small-btn" data-save-scope="${esc(active.id)}">Save</button></div>
  </div>`;
}

function renderHumanSummaryBox(hs) {
  if (!hs?.headline) return "";
  const changed = hs.what_changed?.length
    ? `<div class="small">${hs.what_changed.map((x) => `<div>• ${esc(x)}</div>`).join("")}</div>`
    : "";
  const issues = hs.plain_issues?.length
    ? `<div class="warn-banner">${hs.plain_issues.map((x) => `<div>• ${esc(x)}</div>`).join("")}</div>`
    : "";
  return `<div class="scope-box stack tight-gap">
    <div><strong>${esc(hs.headline)}</strong></div>
    ${changed}${issues}
    <div class="small muted">${esc(hs.next_action || "")}</div>
  </div>`;
}

function renderStepDetails(active, diff, actions, editing) {
  const [lbl, cls] = statusMeta(active.status);
  const scopeChips = (active.allowed_files || []).map((f) => `<span class="badge neutral mono">${esc(f)}</span>`).join("");
  const verifyLabel = active.verify_cmd ? `<span class="mono">${esc(active.verify_cmd)}</span>` : "None";
  const abs = diff?.abstraction;
  const absCls = abs?.level === "tight" ? "ok" : abs?.level === "layered" ? "warn" : "err";
  const absBtn = abs?.flatten_prompt ? `<div><button type="button" class="btn secondary small-btn" data-flatten-step="${esc(active.id)}">Simplify changes</button></div>` : "";
  const absBox = abs && abs.level !== "tight"
    ? `<div class="scope-box stack tight-gap"><div class="row between"><strong>Complexity note</strong><span class="badge ${absCls}">${esc(abs.label)}</span></div><div class="small">${esc(abs.summary)}</div>${absBtn}</div>`
    : "";
  const checks = diff?.plain_checks?.length
    ? `<details data-detail-key="checks"><summary class="small muted">Technical checks (${diff.plain_checks.length})</summary><div class="stack tight-gap">${renderStepChecks(diff.plain_checks)}</div></details>`
    : "";
  const diffHtml = renderStepDiffHtml(diff);
  const diffBlock = diffHtml ? `<details data-detail-key="diff"><summary class="small muted">Changes</summary><pre class="diff-box">${diffHtml}</pre></details>` : "";
  const promptFallback = diff?.agent_prompt ? `<details data-detail-key="prompt"><summary class="small muted">Manual prompt for AI</summary><pre class="code-box">${esc(diff.agent_prompt)}</pre></details>` : "";
  return `<div class="row between">
      <div><strong>${esc(active.title)}</strong> <span class="badge ${cls}">${esc(lbl)}</span></div>
      <div class="row">${actions}</div>
    </div>
    <div class="scope-box stack tight-gap small">
      <div><strong>Goal:</strong> ${esc(active.intent || active.title)}</div>
      <div class="row"><strong>Files:</strong> ${scopeChips || `<span class="muted">none</span>`}</div>
      <div><strong>Check:</strong> ${verifyLabel}</div>
    </div>
    ${renderScopeEditor(active, editing)}${renderHumanSummaryBox(diff?.human_summary)}${checks}${absBox}${diffBlock}${promptFallback}`;
}

function collectChatStepIds(chat) {
  const ids = new Set();
  for (const m of chat || []) {
    for (const sid of parseMeta(m.metadata_json).step_ids || []) ids.add(sid);
  }
  return ids;
}

function shouldShowQueuePanel(queue, chatStepIds) {
  if (queue.length === 0) return false;
  if (state.editingStepId) return true;
  if (queue.some((s) => String(s.status || "").toLowerCase() !== "draft")) return true;
  return queue.some((s) => !chatStepIds.has(s.id));
}

function renderActiveStep() {
  const c = state.cockpit;
  const panel = $("stepQueuePanel");
  const card = $("activeStepCard");
  if (!c) return;
  const { queue, active } = pickSelectedStep(c.steps || []);
  const showPanel = shouldShowQueuePanel(queue, collectChatStepIds(c.chat));
  panel.classList.toggle("hidden", !showPanel);
  if (!active || !showPanel) {
    card.innerHTML = "";
    return;
  }

  $("stepQueueLabel").textContent = queue.length === 1 ? "Active task" : `Tasks (${queue.length})`;
  $("stepQueueBar").innerHTML = queue.length > 1
    ? queue.map((s) => {
        const [lbl] = statusMeta(s.status);
        const on = s.id === active.id;
        return `<button type="button" class="chip ${on ? "active" : ""}" data-select-step="${esc(s.id)}">#${s.seq} · ${esc(lbl)} · ${esc(s.title.slice(0, 28))}</button>`;
      }).join("")
    : "";

  const openKeys = openDetailsKeys(card);
  const runners = c.status?.runners || [];
  const editing = state.editingStepId === active.id && String(active.status || "").toLowerCase() === "draft";
  const diff = state.diff && state.diff.step_id === active.id ? state.diff : null;
  card.innerHTML = renderStepDetails(active, diff, buildStepActions(active, runners, editing), editing);
  restoreDetailsKeys(card, openKeys);
}

function renderComposerMeta(c) {
  const pins = c.focus_pins || [];
  const chipsEl = $("pinnedChips");
  chipsEl.classList.toggle("hidden", pins.length === 0);
  chipsEl.innerHTML = pins
    .map((p) => `<span class="chip active">${esc(p.path)} <button type="button" class="rm" data-unpin="${esc(p.path)}" data-pin-kind="${esc(p.kind)}">×</button></span>`)
    .join("");

  const gBar = $("groundingBar");
  const hasText = Boolean($("promptInput").value.trim());
  const g = state.grounding;
  if (!hasText) {
    gBar.classList.add("hidden");
    gBar.innerHTML = "";
    return;
  }
  if (g?.error) {
    gBar.classList.remove("hidden");
    gBar.innerHTML = `<span class="err badge">${esc(g.error)}</span>`;
    return;
  }
  if (g) {
    const [badgeText, cls] = g.level === "concrete" ? ["Focused", "ok"]
      : g.level === "needs_focus" ? ["Narrow down", "warn"] : ["Clarify", "neutral"];
    const sugg = (g.suggested_files || [])
      .map((f) => `<button type="button" class="chip" data-pin-file="${esc(f)}">+ @${esc(f)}</button>`)
      .join("");
    gBar.classList.remove("hidden");
    gBar.innerHTML = `<span><span class="badge ${cls}">${esc(badgeText)}</span> ${esc(g.recommendation)}</span>${sugg ? `<div class="chip-row">${sugg}</div>` : ""}`;
    return;
  }
  gBar.classList.add("hidden");
}

function renderFileRow(f, isPin) {
  return `<div class="file-item ${state.selectedFile === f.path ? "selected" : ""}">
    <button type="button" class="file-name-btn mono" data-inspect="${esc(f.path)}">${esc(f.path)}</button>
    <div class="row">
      ${f.caller_count > 0 ? `<span class="badge neutral">${f.caller_count} callers</span>` : ""}
      ${f.is_protected ? `<span class="badge ok">Protected</span>` : ""}
      <button type="button" class="btn small-btn ${isPin ? "primary" : "secondary"}" data-toggle-pin="${esc(f.path)}" data-pin-kind="file" data-next-pin="${!isPin}">${isPin ? "Pinned" : "Pin"}</button>
    </div>
  </div>`;
}

function renderAttachedDocs(docs, pinSet) {
  $("docsList").innerHTML = docs.length === 0
    ? `<span class="muted">No docs attached yet. Drop files in the chat box to embed.</span>`
    : docs.map((d) => {
      const isDocPin = pinSet.has(d.doc_path);
      const [docLbl, docCls] = d.status === "ok" ? ["Ready", "ok"]
        : d.status === "needs_ocr" ? ["Needs OCR", "warn"] : ["Unsupported", "warn"];
      return `<div class="row between">
        <span class="mono">${esc(d.doc_path)}</span>
        <div class="row">
          <span class="badge ${docCls}">${esc(docLbl)}</span>
          <button type="button" class="btn small-btn ${isDocPin ? "primary" : "secondary"}" data-toggle-pin="${esc(d.doc_path)}" data-pin-kind="doc" data-next-pin="${!isDocPin}">${isDocPin ? "Pinned" : "Pin"}</button>
        </div>
      </div>`;
    }).join("");
}

function renderFilesDrawer(c) {
  const pinSet = new Set((c.focus_pins || []).map((p) => p.path));
  const files = c.codebase?.files || [];
  const q = state.filter.trim().toLowerCase();
  const visible = files.filter((f) => !q || f.path.toLowerCase().includes(q)
    || (f.symbols || []).some((s) => s.toLowerCase().includes(q)));
  if (!state.selectedFile && visible.length) state.selectedFile = visible[0].path;

  const shown = visible.slice(0, state.showAllFiles ? visible.length : 40);
  $("repoFilesMeta").innerHTML = visible.length > 40
    ? `<span>Showing ${shown.length} of ${visible.length} files</span><button type="button" class="btn secondary small-btn" id="toggleAllFilesBtn">${state.showAllFiles ? "Show 40" : `Show all ${visible.length}`}</button>`
    : `<span>${visible.length} file(s)</span>`;

  $("repoFilesList").innerHTML = shown.length === 0
    ? `<span class="muted small">No matching files.</span>`
    : shown.map((f) => renderFileRow(f, pinSet.has(f.path))).join("");

  renderAttachedDocs(c.docs || [], pinSet);
  renderDrawerHealth(c, files);
}

function renderDrawerHealth(c, files) {
  const hp = Math.round(c.codebase?.health_score ?? 100);
  const hEl = $("healthStat");
  hEl.textContent = `${hp}% health`;
  hEl.className = `badge ${hp >= 80 ? "ok" : hp >= 55 ? "warn" : "err"}`;

  const sel = files.find((f) => f.path === state.selectedFile);
  $("inspectBox").innerHTML = !sel
    ? `<span class="muted">Click any file above to inspect callers, dependencies, or protect it.</span>`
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
    .map((w) => `<button type="button" class="warn-btn" data-inspect="${esc(w.files?.[0] || "")}"><strong>${esc(w.title)}:</strong> ${esc(w.explanation)}</button>`)
    .join("");
}

function renderVisionSection(v) {
  const lock = $("lockStatusBadge");
  if (!v) return;
  const [text, cls] = v.dirty ? ["Rules changed externally", "badge err"]
    : v.locked ? ["Rules locked", "badge ok"]
    : ["Rules unlocked", "badge warn"];
  lock.textContent = text;
  lock.className = cls;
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

function renderIntegrationsSection(intl) {
  if (!intl) return;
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

function renderSettingsModal() {
  const c = state.cockpit;
  if (!c) return;
  const st = c.status || {};
  const pct = Number(st.telemetry?.avg_compression_pct || 0);
  const badge = $("savingsBadge");
  const show = st.telemetry?.total_events > 0 && pct > 0;
  badge.textContent = show ? `${pct.toFixed(0)}% focused` : "";
  badge.classList.toggle("hidden", !show);
  renderVisionSection(c.vision);
  renderIntegrationsSection(c.integrations);
}

async function loadStepDiff(step) {
  const needsDiff = step && ["running", "gated", "approved"].includes(String(step.status || "").toLowerCase());
  state.diff = needsDiff
    ? await api(`/api/v1/steps/${encodeURIComponent(step.id)}/diff`).catch((err) => {
        showToast(`Could not load task changes: ${err.message}`, true);
        return null;
      })
    : null;
}

async function refreshAll(opts = {}) {
  const data = await api("/api/v1/cockpit");
  state.cockpit = data;
  state.revision = data.status?.revision || null;
  if (state.offline) setOffline(false);
  if (data.settings?.posture) state.posture = data.settings.posture;
  $("strictGateToggle").checked = Boolean(data.settings?.strict_gate);

  const { active } = pickSelectedStep(data.steps || []);
  await loadStepDiff(active);

  renderTopbar();
  renderPostureUI();
  renderActiveStep();
  renderThread(Boolean(opts.scrollBottom));
  renderComposerMeta(data);
  renderFilesDrawer(data);
  if (!$("rulesModal").open || opts.syncModal) renderSettingsModal();
}

let groundTimer = null;
function scheduleGrounding() {
  window.clearTimeout(groundTimer);
  const goal = $("promptInput").value;
  if (!goal.trim()) {
    state.groundSeq += 1;
    state.grounding = null;
    if (state.cockpit) renderComposerMeta(state.cockpit);
    return;
  }
  const seq = ++state.groundSeq;
  groundTimer = window.setTimeout(async () => {
    try {
      const rep = await api("/api/v1/cockpit/grounding", {
        method: "POST",
        body: JSON.stringify({ goal }),
      });
      if (seq !== state.groundSeq) return;
      state.grounding = rep;
    } catch (err) {
      if (seq !== state.groundSeq) return;
      state.grounding = { error: err.message || "Clarity check unavailable" };
    }
    if (state.cockpit) renderComposerMeta(state.cockpit);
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
    showToast(`Attached ${file.name} (.ultron/docs)`);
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

function hideAtPicker() {
  $("atPicker").classList.add("hidden");
  state.atHits = [];
  state.atIdx = 0;
}

function renderAtPicker() {
  const inp = $("promptInput");
  const pos = inp.selectionStart ?? inp.value.length;
  const match = inp.value.slice(0, pos).match(/@([^\s@]*)$/);
  const files = state.cockpit?.codebase?.files || [];
  if (!match || !files.length) return hideAtPicker();
  const q = match[1].toLowerCase();
  state.atHits = files.filter((f) => f.path.toLowerCase().includes(q)).slice(0, 8);
  if (!state.atHits.length) return hideAtPicker();
  state.atIdx = Math.min(state.atIdx, state.atHits.length - 1);
  const picker = $("atPicker");
  picker.innerHTML = state.atHits
    .map((f, idx) => `<button type="button" class="at-item mono ${idx === state.atIdx ? "active" : ""}" data-at-pick="${esc(f.path)}">@${esc(f.path)}</button>`)
    .join("");
  picker.classList.remove("hidden");
}

function applyAtPick(path) {
  const inp = $("promptInput");
  const pos = inp.selectionStart ?? inp.value.length;
  const before = inp.value.slice(0, pos).replace(/@[^\s@]*$/, `@${path} `);
  inp.value = before + inp.value.slice(pos);
  inp.selectionStart = inp.selectionEnd = before.length;
  hideAtPicker();
  api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path, kind: "file", pinned: true }) })
    .then(() => refreshAll())
    .then(() => scheduleGrounding())
    .catch((err) => showToast(err.message, true));
}

function handlePromptKeydown(e) {
  const pickerOpen = !$("atPicker").classList.contains("hidden") && state.atHits.length > 0;
  if (pickerOpen && ["ArrowDown", "ArrowUp", "Enter", "Escape"].includes(e.key)) {
    e.preventDefault();
    if (e.key === "Escape") return hideAtPicker();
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
    showToast("Saved task scope.");
    return refreshAll();
  });
}

const CLICK_HANDLERS = [
  ["themeToggleBtn", (b) => b.id === "themeToggleBtn", () => applyTheme(document.documentElement.dataset.theme === "dark" ? "light" : "dark")],
  ["openFiles", (b) => b.id === "openFilesBtn", () => { if (state.cockpit) renderFilesDrawer(state.cockpit); $("filesDrawer").showModal(); }],
  ["closeFiles", (b) => b.id === "closeFilesBtn", () => $("filesDrawer").close()],
  ["openSettings", (b) => b.id === "openSettingsBtn", () => { renderSettingsModal(); $("rulesModal").showModal(); }],
  ["closeSettings", (b) => b.id === "closeRulesBtn", () => $("rulesModal").close()],
  ["toggleFiles", (b) => b.id === "toggleAllFilesBtn", () => { state.showAllFiles = !state.showAllFiles; if (state.cockpit) renderFilesDrawer(state.cockpit); }],
  ["toggleWarns", (b) => b.id === "toggleAllWarnsBtn", () => { state.showAllWarnings = !state.showAllWarnings; if (state.cockpit) renderFilesDrawer(state.cockpit); }],
  ["posture", (b) => Boolean(b.dataset.posture), (b) => {
    state.posture = b.dataset.posture;
    if (state.cockpit?.settings) state.cockpit.settings.posture = state.posture;
    renderPostureUI();
    api("/api/v1/cockpit/settings", { method: "PUT", body: JSON.stringify({ posture: state.posture, strict_gate: Boolean(state.cockpit?.settings?.strict_gate) }) }).catch((err) => showToast(`Could not save mode: ${err.message}`, true));
  }],
  ["inspect", (b) => Boolean(b.dataset.inspect), (b) => { state.selectedFile = b.dataset.inspect; if (state.cockpit) renderFilesDrawer(state.cockpit); }],
  ["selectStep", (b) => Boolean(b.dataset.selectStep), (b) => withBusy(null, async () => {
    state.selectedStepId = b.dataset.selectStep;
    state.editingStepId = null;
    const step = (state.cockpit?.steps || []).find((s) => s.id === state.selectedStepId);
    await loadStepDiff(step);
    renderActiveStep();
  })],
  ["editStep", (b) => Boolean(b.dataset.editStep), (b) => {
    state.selectedStepId = b.dataset.editStep;
    state.editingStepId = state.editingStepId === b.dataset.editStep ? null : b.dataset.editStep;
    renderActiveStep();
  }],
  ["saveScope", (b) => Boolean(b.dataset.saveScope), (b) => withBusy(b, () => submitScopeEdit(b.dataset.saveScope))],
  ["atPick", (b) => Boolean(b.dataset.atPick), (b) => applyAtPick(b.dataset.atPick)],
  ["pinFile", (b) => Boolean(b.dataset.pinFile), (b) => withBusy(b, async () => { await api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path: b.dataset.pinFile, kind: "file", pinned: true }) }); await refreshAll(); scheduleGrounding(); })],
  ["togglePin", (b) => Boolean(b.dataset.togglePin), (b) => withBusy(b, async () => { await api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path: b.dataset.togglePin, kind: b.dataset.pinKind || "file", pinned: b.dataset.nextPin === "true" }) }); await refreshAll(); scheduleGrounding(); })],
  ["unpin", (b) => Boolean(b.dataset.unpin), (b) => withBusy(b, async () => { await api("/api/v1/focus", { method: "POST", body: JSON.stringify({ path: b.dataset.unpin, kind: b.dataset.pinKind || "file", pinned: false }) }); await refreshAll(); scheduleGrounding(); })],
  ["cutMsg", (b) => Boolean(b.dataset.cutMsg), (b) => withBusy(b, () => api(`/api/v1/chat/${b.dataset.cutMsg}`, { method: "DELETE" }).then(() => refreshAll()))],
  ["toggleLock", (b) => b.id === "toggleLockBtn", (b) => withBusy(b, () => api(state.cockpit?.vision?.locked ? "/api/v1/vision/unlock" : "/api/v1/vision/lock", { method: "POST" }).then(() => refreshAll({ syncModal: true })))],
  ["protectFile", (b) => Boolean(b.dataset.protectFile), (b) => withBusy(b, () => api("/api/v1/rules/protect", { method: "POST", body: JSON.stringify({ path: b.dataset.protectFile, protected: b.dataset.next === "true" }) }).then(() => refreshAll()))],
  ["approveStep", (b) => Boolean(b.dataset.approveStep), (b) => withBusy(b, async () => { await api(`/api/v1/steps/${encodeURIComponent(b.dataset.approveStep)}/approve-plan`, { method: "POST" }); state.selectedStepId = b.dataset.approveStep; await refreshAll(); showToast("Task approved."); })],
  ["deleteStep", (b) => Boolean(b.dataset.deleteStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.deleteStep)}`, { method: "DELETE" }).then(() => refreshAll()))],
  ["runStep", (b) => Boolean(b.dataset.runStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.runStep)}/run`, { method: "POST", body: JSON.stringify({ runner: $("runnerPick")?.value || "api" }) }).then(() => refreshAll()))],
  ["checkStep", (b) => Boolean(b.dataset.checkStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.checkStep)}/gate`, { method: "POST", body: JSON.stringify({ run_verify_cmd: true }) }).then(() => refreshAll()))],
  ["acceptStep", (b) => Boolean(b.dataset.acceptStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.acceptStep)}/merge`, { method: "POST", body: JSON.stringify({ force: false }) }).then(() => refreshAll()).then(() => showToast("Changes kept.")))],
  ["discardStep", (b) => Boolean(b.dataset.discardStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.discardStep)}/rollback`, { method: "POST" }).then(() => refreshAll()).then(() => showToast("Changes undone.")))],
  ["cancelStep", (b) => Boolean(b.dataset.cancelStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.cancelStep)}/abort`, { method: "POST" }).then(() => refreshAll()).then(() => showToast("Task stopped.")))],
  ["flattenStep", (b) => Boolean(b.dataset.flattenStep), (b) => withBusy(b, () => api(`/api/v1/steps/${encodeURIComponent(b.dataset.flattenStep)}/feedback`, { method: "POST", body: JSON.stringify({ feedback: state.diff?.abstraction?.flatten_prompt || "Simplify over-abstracted wrappers into concrete code." }) }).then(() => refreshAll()).then(() => showToast("Asked AI to simplify.")))],
  ["copyPrompt", (b) => b.id === "copyPromptBtn", () => window.navigator.clipboard.writeText(state.diff?.agent_prompt || "").then(() => showToast("Prompt copied.")).catch(() => showToast("Copy failed — expand Manual prompt.", true))],
  ["rmRule", (b) => b.dataset.rmRule !== undefined, (b) => withBusy(b, () => saveVisionDoc((d) => { d.rules.splice(Number(b.dataset.rmRule), 1); }, "Rule removed."))],
  ["connect", (b) => Boolean(b.dataset.connect), (b) => withBusy(b, () => api("/api/v1/connect", { method: "POST", body: JSON.stringify({ client: b.dataset.connect, global: b.dataset.global === "true", sync_instructions: true }) }).then(() => refreshAll({ syncModal: true })).then(() => showToast(`Connected ${b.dataset.connect}.`)))],
];

function bindEvents() {
  $("promptForm").addEventListener("submit", (e) => {
    e.preventDefault();
    const message = $("promptInput").value.trim();
    if (!message) return showToast("Type a message first.", true);
    withBusy($("sendPromptBtn"), async () => {
      const out = await api("/api/v1/cockpit/prompt", { method: "POST", body: JSON.stringify({ message, posture: state.posture }) });
      $("promptInput").value = "";
      state.grounding = null;
      if (out.steps?.[0]?.id) state.selectedStepId = out.steps[0].id;
      await refreshAll({ scrollBottom: true });
    });
  });

  $("promptInput").addEventListener("input", () => { scheduleGrounding(); renderAtPicker(); });
  $("promptInput").addEventListener("keydown", handlePromptKeydown);
  $("fileFilterInput").addEventListener("input", (e) => { state.filter = e.target.value; if (state.cockpit) renderFilesDrawer(state.cockpit); });
  $("strictGateToggle").addEventListener("change", (e) => withBusy(e.currentTarget, async () => {
    await api("/api/v1/cockpit/settings", { method: "PUT", body: JSON.stringify({ posture: state.posture, strict_gate: e.target.checked }) });
    await refreshAll();
    showToast(e.target.checked ? "Strict checks enabled." : "Strict checks set to advisory.");
  }));

  $("attachDocBtn").addEventListener("click", () => $("docFileInput").click());
  $("drawerAttachBtn").addEventListener("click", () => $("docFileInput").click());
  $("docFileInput").addEventListener("change", (e) => {
    const inp = e.currentTarget;
    withBusy($("attachDocBtn"), () => uploadFiles(inp.files)).finally(() => { inp.value = ""; });
  });
  $("clearChatBtn").addEventListener("click", () => withBusy($("clearChatBtn"), async () => {
    await api("/api/v1/chat/clear", { method: "POST" });
    await refreshAll();
    showToast("Started fresh chat.");
  }));

  const composer = $("promptForm");
  composer.addEventListener("dragover", (e) => { e.preventDefault(); composer.classList.add("drag-over"); });
  composer.addEventListener("dragleave", () => composer.classList.remove("drag-over"));
  composer.addEventListener("drop", (e) => { e.preventDefault(); composer.classList.remove("drag-over"); withBusy($("attachDocBtn"), () => uploadFiles(e.dataTransfer?.files)); });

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
  $("toggleHookBtn").addEventListener("click", (e) => withBusy(e.currentTarget, () => api("/api/v1/hook", { method: "POST", body: JSON.stringify({ enabled: e.currentTarget.dataset.enabled === "true" }) }).then(() => refreshAll({ syncModal: true }))));

  ["filesDrawer", "rulesModal"].forEach((id) => {
    $(id).addEventListener("click", (e) => { if (e.target.id === id) $(id).close(); });
  });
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
    if (state.revision && res.revision && res.revision !== state.revision) await refreshAll();
  } catch {
    if (!state.offline) setOffline(true);
  }
}, 2500);

initTheme();
bindEvents();
refreshAll().catch((err) => showToast(err.message, true));
