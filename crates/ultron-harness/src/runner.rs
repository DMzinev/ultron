//! Offline packet renderer runner and opt-in external CLI agent adapters.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::config::HarnessConfig;
use crate::context::SurgicalPacket;
use crate::error::{HarnessError, Result};
use crate::renderers::{render_packet, PacketFormat};

pub const BUILTIN_CLI_RUNNERS: &[&str] = &["claude", "codex", "aider", "gemini"];

/// Request to execute a harness step via packet rendering or an external CLI runner.
#[derive(Debug, Clone)]
pub struct RunnerRequest {
    pub runner: String,
    pub allow_auto_edit_flag: bool,
    pub packet: SurgicalPacket,
    pub worktree_path: PathBuf,
    pub timeout_secs: u64,
}

/// Execution result returned by `execute_runner`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerOutcome {
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub exit_code: Option<i32>,
    pub packet_only_output: Option<String>,
    pub pid: Option<u32>,
}

/// Result of running a subprocess with concurrent stdout/stderr draining and timeout enforcement.
pub(crate) struct ProcessOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub pid: u32,
}

pub(crate) fn tail_output(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let tail_start = lines.len().saturating_sub(40);
    let mut tail = lines[tail_start..].join("\n");
    if tail.len() > 4000 {
        let slice_from = tail.len() - 4000;
        let boundary = tail
            .char_indices()
            .map(|(i, _)| i)
            .find(|&i| i >= slice_from)
            .unwrap_or(tail.len());
        tail = tail[boundary..].to_string();
    }
    tail
}

/// Spawn `command` while concurrently draining stdout/stderr on background threads so large output
/// (>64KB) never deadlocks the OS pipe buffer before `try_wait()` completes.
pub(crate) fn run_process_with_timeout<F>(
    mut command: Command,
    stdin_payload: Option<&[u8]>,
    timeout_secs: u64,
    on_spawn: F,
) -> std::io::Result<ProcessOutput>
where
    F: FnOnce(u32),
{
    let mut child = command
        .stdin(if stdin_payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let pid = child.id();
    on_spawn(pid);

    let stdout_handle = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = out.read_to_string(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err.read_to_string(&mut buf);
            buf
        })
    });

    if let Some(mut stdin) = child.stdin.take() {
        if let Some(bytes) = stdin_payload {
            let _ = stdin.write_all(bytes);
        }
        drop(stdin);
    }

    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    let mut timed_out = false;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break Some(st);
        }
        if Instant::now() >= deadline {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    Ok(ProcessOutput {
        stdout,
        stderr,
        exit_code: status.and_then(|s| s.code()),
        timed_out,
        pid,
    })
}

fn resolve_command(
    runner: &str,
    cfg: &HarnessConfig,
    packet_file: &Path,
    worktree_path: &Path,
) -> Result<(String, Vec<String>, bool)> {
    let packet_str = packet_file.to_string_lossy().to_string();
    let worktree_str = worktree_path.to_string_lossy().to_string();

    if let Some(profile) = cfg.runners.get(runner) {
        let mut used_packet_file = false;
        let args = profile
            .args
            .iter()
            .map(|arg| {
                if arg.contains("{packet_file}") {
                    used_packet_file = true;
                }
                arg.replace("{packet_file}", &packet_str)
                    .replace("{worktree}", &worktree_str)
            })
            .collect();
        return Ok((profile.command.clone(), args, !used_packet_file));
    }

    match runner {
        "claude" => Ok((
            "claude".to_string(),
            vec![
                "-p".to_string(),
                "--dangerously-skip-permissions".to_string(),
            ],
            true,
        )),
        "codex" => Ok((
            "codex".to_string(),
            vec![
                "exec".to_string(),
                "--full-auto".to_string(),
                "-".to_string(),
            ],
            true,
        )),
        "aider" => Ok((
            "aider".to_string(),
            vec![
                "--yes-always".to_string(),
                "--no-git".to_string(),
                "--message-file".to_string(),
                packet_str,
            ],
            false,
        )),
        // Pipe the packet via stdin rather than `-p <rendered>` to avoid OS ARG_MAX limits.
        "gemini" => Ok(("gemini".to_string(), vec!["--yolo".to_string()], true)),
        other => Err(HarnessError::RunnerFailed(format!(
            "Unknown runner '{other}'"
        ))),
    }
}

/// Execute either the offline `packet` renderer or an opted-in external CLI runner inside `req.worktree_path`.
pub fn execute_runner(req: &RunnerRequest, cfg: &HarnessConfig) -> Result<RunnerOutcome> {
    execute_runner_with_pid_hook(req, cfg, |_| {})
}

/// Same as `execute_runner`, invoking `on_spawn(pid)` immediately after spawning an external CLI child
/// so callers can persist the live PID for crash/dead-PID recovery.
pub fn execute_runner_with_pid_hook<F>(
    req: &RunnerRequest,
    cfg: &HarnessConfig,
    on_spawn: F,
) -> Result<RunnerOutcome>
where
    F: FnOnce(u32),
{
    if req.runner == "packet" {
        let rendered = render_packet(&req.packet, PacketFormat::Markdown);
        return Ok(RunnerOutcome {
            stdout_tail: String::new(),
            stderr_tail: String::new(),
            exit_code: Some(0),
            packet_only_output: Some(rendered),
            pid: None,
        });
    }

    if req.runner == "api" {
        return Err(HarnessError::RunnerFailed(
            "Runner 'api' must be invoked via execute_api_runner (async pre-write diff-gated runner)"
                .to_string(),
        ));
    }

    let profile = cfg.runners.get(&req.runner);
    if profile.is_none() && !BUILTIN_CLI_RUNNERS.contains(&req.runner.as_str()) {
        return Err(HarnessError::RunnerFailed(format!(
            "Unknown runner '{}'",
            req.runner
        )));
    }

    let profile_opt_in = profile.is_some_and(|p| p.allow_auto_edit);
    if !(req.allow_auto_edit_flag || profile_opt_in) {
        return Err(HarnessError::AutoEditOptInRequired(req.runner.clone()));
    }

    let format = if req.runner == "claude" {
        PacketFormat::ClaudeXml
    } else {
        PacketFormat::Markdown
    };
    let rendered = render_packet(&req.packet, format);

    let ultron_dir = req.worktree_path.join(".ultron");
    std::fs::create_dir_all(&ultron_dir)?;
    let packet_file = ultron_dir.join(".active_packet.md");
    std::fs::write(&packet_file, &rendered)?;

    let (program, args, pass_stdin) =
        resolve_command(&req.runner, cfg, &packet_file, &req.worktree_path)?;

    let mut command = Command::new(&program);
    command.current_dir(&req.worktree_path).args(&args);

    let timeout_secs = if req.timeout_secs > 0 {
        req.timeout_secs
    } else {
        cfg.timeout_secs.max(1)
    };

    let proc_out = run_process_with_timeout(
        command,
        pass_stdin.then_some(rendered.as_bytes()),
        timeout_secs,
        on_spawn,
    )
    .map_err(|e| HarnessError::RunnerFailed(format!("Failed to spawn runner '{program}': {e}")))?;

    let stdout_tail = tail_output(&proc_out.stdout);
    let stderr_tail = tail_output(&proc_out.stderr);

    if proc_out.timed_out {
        return Err(HarnessError::Timeout(timeout_secs));
    }

    if proc_out.exit_code != Some(0) {
        return Err(HarnessError::RunnerFailed(format!(
            "Runner '{}' exited with {:?}: {}",
            req.runner, proc_out.exit_code, stderr_tail
        )));
    }

    Ok(RunnerOutcome {
        stdout_tail,
        stderr_tail,
        exit_code: proc_out.exit_code,
        packet_only_output: None,
        pid: Some(proc_out.pid),
    })
}
