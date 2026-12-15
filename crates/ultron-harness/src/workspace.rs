//! Canonical workspace & step lifecycle service shared by CLI, Web, and MCP adapters.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use ultron_core::{
    normalize_repo_root, repo_id_for_root, strip_windows_verbatim, ExecutionMode, GateVerdict,
    PlanStep, PosixPath, StepStatus, SystemGraph, TelemetryEvent, VisionDoc,
};
use ultron_store::SqliteStore;

use crate::config::HarnessConfig;
use crate::context::{compile_surgical_context_with_focus, SurgicalPacket};
use crate::diff::parse_unified_diff;
use crate::docs::{slice_docs_for_query, DocSlice};
use crate::error::{HarnessError, Result};
use crate::gate::{evaluate_diff_gate, GateOptions};
use crate::worktree::WorktreeManager;

/// Outcome of gating a step against its live working tree or worktree diff.
#[derive(Debug, Clone)]
pub struct GateStepOutcome {
    pub step: PlanStep,
    pub verdict: GateVerdict,
    pub diff_text: String,
    pub diff_root: PathBuf,
}

/// Outcome of claiming or returning an active step for an MCP/agent session.
#[derive(Debug, Clone)]
pub struct ClaimOutcome {
    pub active_step: Option<PlanStep>,
    pub claimed: bool,
}

/// Resolve the filesystem root where `step`'s edits live (`worktree_path` for Worktree mode,
/// `repo_root` for Direct mode).
pub fn step_diff_root(repo_root: &Path, step: &PlanStep) -> PathBuf {
    match (step.execution_mode, step.worktree_path.as_deref()) {
        (ExecutionMode::Worktree, Some(wt)) => {
            let p = PathBuf::from(wt);
            if p.is_absolute() {
                p
            } else {
                repo_root.join(p)
            }
        }
        _ => repo_root.to_path_buf(),
    }
}

/// Read small allowed or pinned files (up to `max_bytes_per_file` and `max_total_bytes`) so an
/// MCP agent receives full source context in one call without symlinks escaping `diff_root`.
pub fn read_target_file_contents(
    diff_root: &Path,
    allowed_files: &[String],
    max_bytes_per_file: usize,
    max_total_bytes: usize,
) -> BTreeMap<String, String> {
    let mut contents = BTreeMap::new();
    let mut total = 0usize;
    let Ok(canon_root_raw) = fs::canonicalize(diff_root) else {
        return contents;
    };
    let canon_root = strip_windows_verbatim(canon_root_raw);

    for raw in allowed_files {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.contains(['*', '?', '[', '{', ':'])
            || trimmed.starts_with('/')
            || trimmed.starts_with('\\')
        {
            continue;
        }
        let norm = PosixPath::new(trimmed).as_str().to_string();
        if norm.is_empty() || norm.contains("..") || norm.contains(':') {
            continue;
        }
        let rel_path = Path::new(&norm);
        if rel_path.is_absolute()
            || rel_path
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            continue;
        }

        let abs = canon_root.join(rel_path);
        let Ok(meta) = fs::symlink_metadata(&abs) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Ok(canon_abs_raw) = fs::canonicalize(&abs) else {
            continue;
        };
        let canon_abs = strip_windows_verbatim(canon_abs_raw);
        if !canon_abs.starts_with(&canon_root) {
            continue;
        }
        let file_len = meta.len() as usize;
        if file_len > max_bytes_per_file {
            continue;
        }
        if total + file_len > max_total_bytes {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&canon_abs) {
            total += text.len();
            contents.insert(norm, text);
        }
    }

    contents
}

/// Canonical repository handle unifying store opening, vision verification, and step lifecycle.
pub struct HarnessWorkspace {
    pub repo_root: PathBuf,
    pub repo_id: String,
    pub store: SqliteStore,
}

impl HarnessWorkspace {
    /// Open `.ultron/harness.db` for `repo_root` and ensure the repository row exists.
    pub fn open(repo_root: &Path) -> Result<Self> {
        let canonical = normalize_repo_root(repo_root);
        let ultron_dir = canonical.join(".ultron");
        fs::create_dir_all(&ultron_dir)?;
        let store = SqliteStore::open(ultron_dir.join("harness.db"))?;
        let repo_id = repo_id_for_root(&canonical);
        store.ensure_repository(&repo_id, &canonical.to_string_lossy())?;
        Ok(Self {
            repo_root: canonical,
            repo_id,
            store,
        })
    }

    pub fn vision_path(&self) -> PathBuf {
        self.repo_root.join(".ultron").join("vision.md")
    }

    /// Sync and verify `.ultron/vision.md`, failing if uninitialized.
    pub fn require_vision(&self) -> Result<VisionDoc> {
        let vp = self.vision_path();
        if !vp.is_file() {
            return Err(HarnessError::RunnerFailed(format!(
                "No .ultron/vision.md found in '{}'. Run `ultron init` first.",
                self.repo_root.display()
            )));
        }
        Ok(self.store.sync_and_verify_vision(&self.repo_id, &vp)?)
    }

    /// Sync `.ultron/vision.md` and enforce that it is locked and untampered (fail-closed).
    pub fn require_locked_clean_vision(&self) -> Result<VisionDoc> {
        let vision = self.require_vision()?;
        if !vision.locked || vision.dirty {
            return Err(HarnessError::RunnerFailed(
                "Vision lock check failed: .ultron/vision.md is unlocked or modified (dirty). Lock vision first."
                    .to_string(),
            ));
        }
        Ok(vision)
    }

    /// Load `.ultron/vision.md` when present, or return an empty fallback vision.
    pub fn load_vision_or_empty(&self) -> Result<VisionDoc> {
        let vp = self.vision_path();
        if vp.is_file() {
            Ok(self.store.sync_and_verify_vision(&self.repo_id, &vp)?)
        } else {
            Ok(VisionDoc::empty())
        }
    }

    /// Fetch a step belonging to this repository using a direct indexed query.
    pub fn get_step(&self, step_id: &str) -> Result<PlanStep> {
        self.store
            .get_step_for_repo(&self.repo_id, step_id)?
            .ok_or_else(|| {
                HarnessError::RunnerFailed(format!(
                    "Step '{step_id}' not found in repository '{}'",
                    self.repo_id
                ))
            })
    }

    /// Return the currently active (`Running`/`Gated`) step, or claim the next `Approved` step
    /// in either `Direct` or isolated `Worktree` mode when `claim == true`.
    pub fn claim_or_get_active(
        &self,
        claim: bool,
        requested_id: Option<&str>,
        mode: ExecutionMode,
    ) -> Result<ClaimOutcome> {
        let active = self.store.get_active_step(&self.repo_id)?;
        if !claim {
            return Ok(ClaimOutcome {
                active_step: active,
                claimed: false,
            });
        }

        let _vision = self.require_locked_clean_vision()?;

        if let Some(existing) = active {
            if let Some(req) = requested_id {
                if existing.id != req {
                    return Err(HarnessError::RunnerFailed(format!(
                        "Cannot claim '{req}': step '{}' is already '{}'",
                        existing.id,
                        existing.status.as_str()
                    )));
                }
            }
            return Ok(ClaimOutcome {
                active_step: Some(existing),
                claimed: false,
            });
        }

        let target = match requested_id {
            Some(id) => {
                let step = self.get_step(id)?;
                if step.status != StepStatus::Approved {
                    return Err(HarnessError::RunnerFailed(format!(
                        "Step '{}' cannot be claimed from status '{}' (must be 'approved')",
                        step.id,
                        step.status.as_str()
                    )));
                }
                step
            }
            None => match self
                .store
                .list_steps(&self.repo_id)?
                .into_iter()
                .find(|s| s.status == StepStatus::Approved)
            {
                Some(step) => step,
                None => {
                    return Ok(ClaimOutcome {
                        active_step: None,
                        claimed: false,
                    });
                }
            },
        };

        let wt_existed_before = self
            .repo_root
            .join(".ultron/worktrees")
            .join(&target.id)
            .exists();
        let (branch, wt_path) = if mode == ExecutionMode::Worktree {
            let mut mgr = WorktreeManager::new(self.repo_root.clone());
            let wt = mgr.spawn_step_worktree(&target.id)?;
            (Some(wt.branch), Some(wt.path.to_string_lossy().to_string()))
        } else {
            (None, None)
        };

        let started = match self.store.start_step(
            &self.repo_id,
            &target.id,
            mode,
            branch.as_deref(),
            wt_path.as_deref(),
            None,
        ) {
            Ok(s) => s,
            Err(err) => {
                if mode == ExecutionMode::Worktree && !wt_existed_before {
                    let _ =
                        WorktreeManager::new(self.repo_root.clone()).remove_worktree(&target.id);
                }
                return Err(err.into());
            }
        };

        Ok(ClaimOutcome {
            active_step: Some(started),
            claimed: true,
        })
    }

    /// Resolve effective strict heuristic enforcement combining explicit override, config, and cockpit settings.
    pub fn effective_strict_heuristics(&self, strict_override: Option<bool>) -> bool {
        if let Some(val) = strict_override {
            return val;
        }
        let cfg_strict = HarnessConfig::load(&self.repo_root).is_ok_and(|c| c.strict_heuristics);
        let cockpit_strict = self
            .store
            .get_cockpit_settings(&self.repo_id)
            .is_ok_and(|s| s.strict_gate);
        cfg_strict || cockpit_strict
    }

    /// Collect pinned focus files (read-only) and query-matched `.ultron/docs` slices for `step`.
    pub fn compile_focus_and_doc_context(&self, step: &PlanStep) -> (Vec<String>, Vec<DocSlice>) {
        let pins = self
            .store
            .list_focus_pins(&self.repo_id)
            .unwrap_or_default();
        let mut pinned_files = Vec::new();
        let mut pinned_doc_terms = Vec::new();
        for pin in pins {
            if pin.kind == "doc" {
                pinned_doc_terms.push(pin.path);
            } else {
                pinned_files.push(pin.path);
            }
        }
        let query = format!(
            "{} {} {}",
            step.title,
            step.intent,
            pinned_doc_terms.join(" ")
        );
        let doc_slices = slice_docs_for_query(&self.repo_root, &query, 1200)
            .map(|r| r.slices)
            .unwrap_or_default();
        (pinned_files, doc_slices)
    }

    /// Capture live diff for an active (`Running`/`Gated`) step, run the full guardrail gate,
    /// persist `Gated` status + optional `agent_summary`, and record telemetry.
    #[allow(clippy::too_many_arguments)]
    pub fn gate_step(
        &self,
        graph: &SystemGraph,
        step_id: &str,
        actor: &str,
        strict_override: Option<bool>,
        run_verify_cmd: bool,
        agent_summary: Option<&str>,
    ) -> Result<GateStepOutcome> {
        let step = self.get_step(step_id)?;
        if !matches!(step.status, StepStatus::Running | StepStatus::Gated) {
            return Err(HarnessError::RunnerFailed(format!(
                "Step '{}' has status '{}' and cannot be gated (expected 'running' or 'gated')",
                step.id,
                step.status.as_str()
            )));
        }

        let vision = self.require_vision()?;
        let cfg = HarnessConfig::load(&self.repo_root)?;
        let diff_root = step_diff_root(&self.repo_root, &step);
        let diff_text = WorktreeManager::capture_worktree_diff(&diff_root)?;

        let verdict = evaluate_diff_gate(
            &diff_root,
            graph,
            &vision,
            &step,
            &diff_text,
            &GateOptions {
                strict_heuristics: self.effective_strict_heuristics(strict_override),
                run_verify_cmd,
                verify_timeout_secs: cfg.timeout_secs,
                diff_already_applied: true,
            },
        )?;

        let updated = self
            .store
            .mark_step_gated_with_summary(&step.id, &verdict, agent_summary)?;
        self.store.record_telemetry(
            &self.repo_id,
            &TelemetryEvent {
                step_id: Some(step.id.clone()),
                actor: actor.to_string(),
                packet_tokens: 0,
                neighborhood_baseline_tokens: 0,
                gate_passed: verdict.passed,
                blocked_count: verdict.blocking_reasons.len(),
                created_at: chrono::Utc::now().to_rfc3339(),
            },
        )?;

        Ok(GateStepOutcome {
            step: updated,
            verdict,
            diff_text,
            diff_root,
        })
    }

    /// Compile a `SurgicalPacket` for `step` enriched with Focus pins + `.ultron/docs` slices
    /// and record compression telemetry when it is a real step.
    pub fn compile_context_and_record(
        &self,
        graph: &SystemGraph,
        vision: &VisionDoc,
        step: &PlanStep,
        actor: &str,
        record_telemetry: bool,
    ) -> Result<SurgicalPacket> {
        let diff_root = step_diff_root(&self.repo_root, step);
        let context_root = if diff_root.exists() {
            diff_root.as_path()
        } else {
            self.repo_root.as_path()
        };
        let (pinned_files, doc_slices) = self.compile_focus_and_doc_context(step);
        let packet = compile_surgical_context_with_focus(
            context_root,
            graph,
            vision,
            step,
            &pinned_files,
            &doc_slices,
        )?;

        if record_telemetry {
            self.store.record_telemetry(
                &self.repo_id,
                &TelemetryEvent {
                    step_id: (step.id != "ad-hoc").then(|| step.id.clone()),
                    actor: actor.to_string(),
                    packet_tokens: packet.packet_tokens,
                    neighborhood_baseline_tokens: packet.neighborhood_baseline_tokens,
                    gate_passed: step.last_gate.as_ref().is_none_or(|g| g.passed),
                    blocked_count: 0,
                    created_at: chrono::Utc::now().to_rfc3339(),
                },
            )?;
        }

        Ok(packet)
    }

    /// Merge/accept a `Gated` step:
    /// - `Worktree` mode: atomic squash-merge + worktree removal.
    /// - `Direct` mode: commits ONLY the step's touched files when inside a Git repo with changes,
    ///   so the next step starts cleanly from `HEAD`.
    pub fn merge_step(&self, step_id: &str, force: bool) -> Result<PlanStep> {
        let vision = self.require_vision()?;
        if (!vision.locked || vision.dirty) && !force {
            return Err(HarnessError::RunnerFailed(
                "Cannot merge step while vision is unlocked or dirty.".to_string(),
            ));
        }

        let step = self.get_step(step_id)?;
        if step.status != StepStatus::Gated {
            return Err(HarnessError::RunnerFailed(format!(
                "Step '{}' has status '{}' (must be 'gated' before merging).",
                step.id,
                step.status.as_str()
            )));
        }

        let gate_passed = step.last_gate.as_ref().is_some_and(|g| g.passed);
        if !gate_passed && !force {
            return Err(HarnessError::RunnerFailed(format!(
                "Step '{}' has not passed its guardrail gate.",
                step.id
            )));
        }

        let msg = format!("ultron({}): {}", step.id, step.title);
        let mut wt_mgr = WorktreeManager::new(self.repo_root.clone());
        match step.execution_mode {
            ExecutionMode::Worktree => {
                wt_mgr.atomic_squash_merge(&step.id, &msg)?;
            }
            ExecutionMode::Direct => {
                let allowed_set = crate::context::compile_glob_set(&step.allowed_files)?;
                let touched: Vec<_> = step
                    .last_gate
                    .as_ref()
                    .map(|g| g.touched_files.clone())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|p| step.allowed_files.is_empty() || allowed_set.is_match(p.as_str()))
                    .collect();
                let _ = wt_mgr.commit_direct_step_files(&touched, &msg, force)?;
            }
        }

        Ok(self.store.mark_step_merged(&step.id)?)
    }

    /// Roll back / discard an active (`Running`/`Gated`) step:
    /// - `Worktree` mode: removes the step worktree & branch.
    /// - `Direct` mode: safely reverts ONLY the step's allowed touched files without touching
    ///   unrelated user edits or untracked files.
    pub fn rollback_step(&self, step_id: Option<&str>) -> Result<PlanStep> {
        let step = match step_id {
            Some(id) => self.get_step(id)?,
            None => self
                .store
                .get_active_step(&self.repo_id)?
                .ok_or_else(|| HarnessError::RunnerFailed("No active step to roll back".into()))?,
        };

        if !matches!(step.status, StepStatus::Running | StepStatus::Gated) {
            return Err(HarnessError::RunnerFailed(format!(
                "Step '{}' has status '{}' and cannot be rolled back.",
                step.id,
                step.status.as_str()
            )));
        }

        let mut wt_mgr = WorktreeManager::new(self.repo_root.clone());
        match step.execution_mode {
            ExecutionMode::Worktree => {
                wt_mgr.remove_worktree(&step.id)?;
            }
            ExecutionMode::Direct => {
                let allowed_set = crate::context::compile_glob_set(&step.allowed_files)?;
                let raw_touched = if let Some(ref gate) = step.last_gate {
                    gate.touched_files.clone()
                } else if let Ok(diff) = WorktreeManager::capture_worktree_diff(&self.repo_root) {
                    parse_unified_diff(&diff).touched_files
                } else {
                    Vec::new()
                };
                // Never delete or revert files outside this step's allowed_files scope.
                let touched: Vec<_> = raw_touched
                    .into_iter()
                    .filter(|p| allowed_set.is_match(p.as_str()))
                    .collect();
                let _ = wt_mgr.revert_direct_step_files(&touched)?;
            }
        }

        Ok(self.store.mark_step_rolled_back(&step.id)?)
    }

    /// Abort a stuck `Running` step back to `Approved`, cleaning up any worktree.
    pub fn abort_step(&self, step_id: Option<&str>) -> Result<PlanStep> {
        let step = match step_id {
            Some(id) => self.get_step(id)?,
            None => self
                .store
                .get_active_step(&self.repo_id)?
                .ok_or_else(|| HarnessError::RunnerFailed("No active step to abort".into()))?,
        };

        if step.status != StepStatus::Running {
            return Err(HarnessError::RunnerFailed(format!(
                "Step '{}' has status '{}' (only 'running' steps can be aborted).",
                step.id,
                step.status.as_str()
            )));
        }

        if let Some(pid) = step.runner_pid {
            #[cfg(windows)]
            {
                let _ = std::process::Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &pid.to_string()])
                    .output();
            }
            #[cfg(unix)]
            {
                let _ = std::process::Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .output();
            }
        }

        if step.execution_mode == ExecutionMode::Worktree
            || self
                .repo_root
                .join(".ultron/worktrees")
                .join(&step.id)
                .exists()
        {
            let _ = WorktreeManager::new(self.repo_root.clone()).remove_worktree(&step.id);
        }

        Ok(self
            .store
            .abort_active_step(&self.repo_id, Some(&step.id))?)
    }
}
