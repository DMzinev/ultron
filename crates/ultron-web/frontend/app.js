const state = {
  vision: null,
  steps: [],
  runners: [],
  selectedId: null,
  packetView: null,
};

const $ = (id) => document.getElementById(id);

function esc(s) {
  return String(s ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

function toast(msg, isErr = false) {
  const el = $('toast');
  el.textContent = msg;
  el.className = isErr ? 'toast error' : 'toast';
  clearTimeout(toast._t);
  toast._t = setTimeout(() => el.classList.add('hidden'), 5000);
}

async function api(path, opts = {}) {
  const res = await fetch(path, {
    headers: { 'Content-Type': 'application/json', ...(opts.headers || {}) },
    ...opts,
  });
  const text = await res.text();
  let data = null;
  try { data = text ? JSON.parse(text) : null; } catch { data = text; }
  if (!res.ok) {
    const errMsg = (data && data.error) ? data.error : `HTTP ${res.status}`;
    throw new Error(errMsg);
  }
  return data;
}

function parseRules(raw) {
  return raw.split('\n').map((l) => l.trim()).filter(Boolean).map((line) => {
    if (line.startsWith('protected:')) {
      return { ProtectedPath: line.slice(10).trim() };
    }
    if (line.startsWith('forbid_import:')) {
      const [from, to] = line.slice(14).split('->');
      if (!to) throw new Error(`Invalid forbid_import rule: ${line}`);
      return { ForbidImport: { from: from.trim(), to: to.trim() } };
    }
    if (line.startsWith('max_complexity:')) {
      const n = Number.parseInt(line.slice(15).trim(), 10);
      if (!Number.isFinite(n)) throw new Error(`Invalid max_complexity: ${line}`);
      return { MaxComplexity: n };
    }
    throw new Error(`Unknown rule format: ${line}`);
  });
}

function formatRule(r) {
  if (r.ProtectedPath) return `protected: ${r.ProtectedPath}`;
  if (r.ForbidImport) return `forbid_import: ${r.ForbidImport.from} -> ${r.ForbidImport.to}`;
  if (r.MaxComplexity !== undefined) return `max_complexity: ${r.MaxComplexity}`;
  return JSON.stringify(r);
}

function renderDiffText(diffText) {
  if (!diffText) {
    $('diff-view').textContent = 'No diff changes in worktree yet.';
    return;
  }
  const html = diffText.split('\n').map((line) => {
    const safe = esc(line);
    if (line.startsWith('+') && !line.startsWith('+++')) return `<span class="diff-add">${safe}</span>`;
    if (line.startsWith('-') && !line.startsWith('---')) return `<span class="diff-del">${safe}</span>`;
    if (line.startsWith('@@')) return `<span class="diff-hunk">${safe}</span>`;
    return safe;
  }).join('\n');
  $('diff-view').innerHTML = html;
}

function renderSelectedStep() {
  const step = state.steps.find((s) => s.id === state.selectedId) || null;
  $('selected-step-label').textContent = step ? `${step.id} [${step.status}]` : 'no step selected';
  const has = Boolean(step);
  $('btn-approve-plan').disabled = !has || step.status !== 'Draft';
  $('btn-run-step').disabled = !has || !['Approved', 'Gated'].includes(step.status);
  $('btn-gate-step').disabled = !has || !['Running', 'Gated'].includes(step.status);
  $('btn-merge-step').disabled = !has || step.status !== 'Gated';
  $('btn-rollback-step').disabled = !has || !['Running', 'Gated'].includes(step.status);
  $('btn-abort-step').disabled = !has || step.status !== 'Running';

  const vp = $('verdict-panel');
  if (!step) {
    vp.textContent = 'Select a step to inspect gate verdict and diff.';
    renderDiffText('');
    return;
  }
  const g = step.last_gate;
  if (!g) {
    vp.innerHTML = `<div class="muted">No gate verdict recorded yet for <b>${esc(step.id)}</b>.</div>`;
  } else {
    const cls = g.passed ? 'ok' : 'danger';
    const label = g.passed ? 'GATE PASSED' : 'GATE BLOCKED';
    const reasons = (g.blocking_reasons || []).map((r) => `<li>${esc(r)}</li>`).join('');
    const warns = (g.warnings || []).map((w) => `<li class="muted">[warn] ${esc(w)}</li>`).join('');
    const verify = g.verify_exit_code !== null && g.verify_exit_code !== undefined
      ? `<div class="mono muted">verify exit: ${esc(g.verify_exit_code)}</div>` : '';
    const tail = g.verify_output_tail ? `<pre class="mono">${esc(g.verify_output_tail)}</pre>` : '';
    vp.innerHTML = `<span class="pill ${cls}">${label}</span> ${verify}${reasons ? `<ul>${reasons}</ul>` : ''}${warns ? `<ul>${warns}</ul>` : ''}${tail}`;
  }
}

async function loadStepDiff(stepId) {
  if (!stepId) return;
  try {
    const res = await api(`/api/v1/steps/${encodeURIComponent(stepId)}/diff`);
    $('diff-title').textContent = `Worktree Diff (${res.touched_files.length} file(s))`;
    renderDiffText(res.diff);
  } catch (err) {
    toast(err.message, true);
  }
}

async function refreshAll() {
  try {
    const [status, steps] = await Promise.all([api('/api/v1/status'), api('/api/v1/steps')]);
    $('repo-meta').textContent = `${status.repo_root} (${status.files_count} files, ${status.edges_count} edges)`;
    const hb = $('health-badge');
    hb.textContent = `Health ${status.health_score.toFixed(1)}% (${status.cycles_count} cycles)`;
    hb.className = `pill ${status.cycles_count === 0 && status.health_score >= 80 ? 'ok' : 'warn'}`;

    const v = status.vision;
    state.vision = v;
    const vb = $('vision-badge');
    if (!v) {
      vb.textContent = 'Vision uninitialized';
      vb.className = 'pill warn';
    } else if (v.dirty) {
      vb.textContent = 'Vision DIRTY';
      vb.className = 'pill danger';
    } else if (v.locked) {
      vb.textContent = 'Vision LOCKED';
      vb.className = 'pill ok';
    } else {
      vb.textContent = 'Vision UNLOCKED';
      vb.className = 'pill warn';
    }

    if (v) {
      $('v-summary').value = v.summary || '';
      $('v-goals').value = (v.goals || []).join('\n');
      $('v-nongoals').value = (v.non_goals || []).join('\n');
      $('v-decisions').value = (v.decisions || []).join('\n');
      $('v-rules').value = (v.rules || []).map(formatRule).join('\n');
      $('v-hash').textContent = `hash: ${v.content_hash.slice(0, 12)}`;
    }

    const t = status.telemetry;
    $('tel-packet').textContent = t.total_packet_tokens;
    $('tel-baseline').textContent = t.total_baseline_tokens;
    $('tel-saved').textContent = `${t.avg_compression_pct.toFixed(1)}%`;
    $('tel-gate').textContent = `${t.gate_pass_count} / ${t.gate_fail_count}`;
    $('tel-active').textContent = status.active_step ? `${status.active_step.id} (${status.active_step.status})` : 'none';

    state.runners = status.runners || [];
    const sel = $('runner-select');
    const prevRunner = sel.value;
    sel.innerHTML = state.runners.map((r) => {
      const label = r.allow_auto_edit ? r.name : `${r.name} (opt-in req)`;
      return `<option value="${esc(r.name)}">${esc(label)}</option>`;
    }).join('');
    if (prevRunner && state.runners.some((r) => r.name === prevRunner)) sel.value = prevRunner;

    state.steps = steps || [];
    $('steps-count').textContent = `${state.steps.length} step(s)`;
    if (!state.selectedId && state.steps.length > 0) {
      state.selectedId = (status.active_step && status.active_step.id) || state.steps[state.steps.length - 1].id;
    }

    $('steps-list').innerHTML = state.steps.length === 0
      ? '<div class="muted">No steps yet. Add a draft step below.</div>'
      : state.steps.map((s) => `
          <div class="step-card ${s.id === state.selectedId ? 'active' : ''}" data-id="${esc(s.id)}">
            <div class="step-card-top">
              <strong>#${s.seq} ${esc(s.id)} — ${esc(s.title)}</strong>
              <span class="pill">${esc(s.status)}</span>
            </div>
            <div class="muted mono">${esc((s.allowed_files || []).join(', ') || '*')}</div>
          </div>
        `).join('');

    document.querySelectorAll('.step-card').forEach((el) => {
      el.addEventListener('click', () => {
        state.selectedId = el.dataset.id;
        renderSelectedStep();
        loadStepDiff(state.selectedId);
        document.querySelectorAll('.step-card').forEach((c) => c.classList.toggle('active', c.dataset.id === state.selectedId));
      });
    });

    renderSelectedStep();
    if (state.selectedId && !state.packetView) await loadStepDiff(state.selectedId);
  } catch (err) {
    toast(err.message, true);
  }
}

$('btn-refresh').addEventListener('click', () => { state.packetView = null; refreshAll(); });
$('btn-reload-diff').addEventListener('click', () => { state.packetView = null; loadStepDiff(state.selectedId); });

$('vision-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  try {
    const rules = parseRules($('v-rules').value);
    const lines = (id) => $(id).value.split('\n').map((s) => s.trim()).filter(Boolean);
    const saved = await api('/api/v1/vision', {
      method: 'PUT',
      body: JSON.stringify({
        summary: $('v-summary').value,
        goals: lines('v-goals'),
        non_goals: lines('v-nongoals'),
        decisions: lines('v-decisions'),
        rules,
        locked: false,
        expected_hash: state.vision ? state.vision.content_hash : null,
      }),
    });
    state.vision = saved;
    toast('Vision updated.');
    await refreshAll();
  } catch (err) { toast(err.message, true); }
});

$('btn-lock-vision').addEventListener('click', async () => {
  try { await api('/api/v1/vision/lock', { method: 'POST' }); toast('Vision locked.'); await refreshAll(); }
  catch (err) { toast(err.message, true); }
});

$('btn-unlock-vision').addEventListener('click', async () => {
  try { await api('/api/v1/vision/unlock', { method: 'POST' }); toast('Vision unlocked.'); await refreshAll(); }
  catch (err) { toast(err.message, true); }
});

$('step-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  try {
    const csv = (id) => $(id).value.split(',').map((s) => s.trim()).filter(Boolean);
    const step = await api('/api/v1/steps', {
      method: 'POST',
      body: JSON.stringify({
        title: $('s-title').value,
        intent: $('s-intent').value || null,
        allowed_files: csv('s-allow'),
        forbidden_files: csv('s-forbid'),
        verify_cmd: $('s-verify').value || null,
        token_budget: Number.parseInt($('s-budget').value, 10) || 1500,
      }),
    });
    state.selectedId = step.id;
    $('step-form').reset();
    $('s-budget').value = 1500;
    toast(`Created ${step.id}.`);
    await refreshAll();
  } catch (err) { toast(err.message, true); }
});

async function stepAction(suffix, bodyObj) {
  if (!state.selectedId) return;
  try {
    const res = await api(`/api/v1/steps/${encodeURIComponent(state.selectedId)}/${suffix}`, {
      method: 'POST',
      body: bodyObj ? JSON.stringify(bodyObj) : undefined,
    });
    if (suffix === 'run' && res.runner === 'packet') {
      state.packetView = res.rendered;
      $('diff-title').textContent = `Surgical Packet (${res.packet.packet_tokens} tokens, ${res.packet.compression_pct.toFixed(1)}% saved)`;
      $('diff-view').textContent = res.rendered || '';
    } else {
      state.packetView = null;
    }
    toast(`Action '${suffix}' succeeded for ${state.selectedId}.`);
    await refreshAll();
  } catch (err) { toast(err.message, true); }
}

$('btn-approve-plan').addEventListener('click', () => stepAction('approve-plan'));
$('btn-run-step').addEventListener('click', () => stepAction('run', { runner: $('runner-select').value }));
$('btn-gate-step').addEventListener('click', () => stepAction('gate', { run_verify_cmd: true }));
$('btn-merge-step').addEventListener('click', () => stepAction('merge'));
$('btn-rollback-step').addEventListener('click', () => stepAction('rollback'));
$('btn-abort-step').addEventListener('click', () => stepAction('abort'));

refreshAll();
