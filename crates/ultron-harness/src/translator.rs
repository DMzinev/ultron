//! Bidirectional slang <-> engineering translator and clarity gate helpers.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ultron_core::{GateVerdict, PlanStep, PosixPath, StructuralRule, SystemGraph, VisionDoc};

use crate::abstraction::{AbstractionLevel, DiffAbstractionReport};
use crate::api_runner::{request_challenge_critique, ApiRunnerConfig};
use crate::config::HarnessConfig;
use crate::context::{
    compile_glob_set, extract_positive_keywords, token_matches_keyword, tokenize_identifier,
};
use crate::grounding::GoalGroundingReport;
use crate::human::{FileChangeSummary, PlainCheck};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentClarity {
    Ready,
    NeedsClarification,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslatedIntent {
    pub raw_prompt: String,
    pub plain_understanding: String,
    pub technical_spec: String,
    pub domain_tags: Vec<String>,
    pub mapped_terms: Vec<(String, String)>,
    pub target_files: Vec<String>,
    pub clarifying_questions: Vec<String>,
    pub clarity: IntentClarity,
    pub used_api: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HumanResultSummary {
    pub headline: String,
    pub what_changed: Vec<String>,
    pub plain_issues: Vec<String>,
    pub next_action: String,
}

struct SlangEntry {
    triggers: &'static [&'static str],
    domain: &'static str,
    label: &'static str,
    keywords: &'static [&'static str],
}

const SLANG_DICTIONARY: &[SlangEntry] = &[
    SlangEntry {
        triggers: &[
            "ugly",
            "button",
            "sidebar",
            "layout",
            "theme",
            "dark mode",
            "screen",
            "css",
            "ui",
            "cockpit",
            "бутон",
            "дизайн",
            "екран",
            "изглед",
            "интерфейс",
            "кабина",
        ],
        domain: "frontend-ui",
        label: "UI layout & interaction",
        keywords: &["frontend", "style", "index", "app", "ui"],
    },
    SlangEntry {
        triggers: &[
            "laggy",
            "slow",
            "hang",
            "freeze",
            "sluggish",
            "бави",
            "забива",
            "бавно",
        ],
        domain: "performance",
        label: "latency & polling efficiency",
        keywords: &["poll", "cache", "refresh", "runner", "perf"],
    },
    SlangEntry {
        triggers: &[
            "login",
            "kicking me out",
            "sign in",
            "auth",
            "session",
            "logout",
            "логин",
            "влизане",
            "сесия",
        ],
        domain: "auth-session",
        label: "authentication & session handling",
        keywords: &["auth", "session", "token", "login"],
    },
    SlangEntry {
        triggers: &[
            "save",
            "db",
            "database",
            "sql",
            "sqlite",
            "persist",
            "база",
            "запис",
            "пази",
        ],
        domain: "storage",
        label: "SQLite persistence & state store",
        keywords: &["store", "sqlite", "db", "migrations", "cockpit"],
    },
    SlangEntry {
        triggers: &[
            "upload",
            "attach",
            "pdf",
            "csv",
            "doc",
            "файл",
            "документ",
            "качване",
        ],
        domain: "docs-pipeline",
        label: "document ingestion & markdown conversion",
        keywords: &["docs", "upload", "inbox", "cockpit_io"],
    },
    SlangEntry {
        triggers: &[
            "endpoint",
            "route",
            "api",
            "server",
            "offline",
            "сървър",
            "връзка",
        ],
        domain: "api-routes",
        label: "HTTP API routes & handlers",
        keywords: &["routes", "cockpit", "steps", "web"],
    },
    SlangEntry {
        triggers: &[
            "crash",
            "broken",
            "bug",
            "error",
            "fail",
            "грешка",
            "чупи",
            "бъг",
        ],
        domain: "error-handling",
        label: "error handling & edge-case safety",
        keywords: &["error", "gate", "human", "validation"],
    },
    SlangEntry {
        triggers: &["test", "check", "verify", "lint", "тест", "проверка"],
        domain: "verification",
        label: "automated tests & verification gate",
        keywords: &["test", "gate", "verify", "human"],
    },
];

fn has_cyrillic(text: &str) -> bool {
    text.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

fn contains_trigger(text_lower: &str, trigger: &str) -> bool {
    if trigger.contains(' ') {
        return text_lower.contains(trigger);
    }
    let short_ascii = trigger.is_ascii() && trigger.len() <= 3;
    let mut start = 0usize;
    while let Some(offset) = text_lower[start..].find(trigger) {
        let abs = start + offset;
        let before_ok = text_lower[..abs]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after = abs + trigger.len();
        let after_ok = !short_ascii
            || text_lower[after..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = abs + trigger.chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn extract_matched_slang(goal_lower: &str) -> (Vec<String>, Vec<(String, String)>, Vec<String>) {
    let mut domains = Vec::new();
    let mut mapped_terms = Vec::new();
    let mut keywords = BTreeSet::new();

    for entry in SLANG_DICTIONARY {
        if let Some(hit) = entry
            .triggers
            .iter()
            .find(|t| contains_trigger(goal_lower, t))
        {
            domains.push(entry.domain.to_string());
            mapped_terms.push(((*hit).to_string(), entry.label.to_string()));
            for kw in entry.keywords {
                keywords.insert((*kw).to_string());
            }
        }
    }
    (domains, mapped_terms, keywords.into_iter().collect())
}

fn score_target_file(
    graph: &SystemGraph,
    path: &str,
    goal_lower: &str,
    keywords: &[String],
    expanded_keywords: &[String],
    pin_set: &BTreeSet<String>,
    suggested_set: &BTreeSet<String>,
) -> usize {
    let path_lower = path.to_ascii_lowercase();
    let path_tokens = tokenize_identifier(path);
    let sym_tokens: Vec<String> = graph
        .symbols
        .get(&PosixPath::new(path))
        .map(|list| {
            list.iter()
                .flat_map(|s| tokenize_identifier(s.qualified_name.as_deref().unwrap_or(&s.name)))
                .collect()
        })
        .unwrap_or_default();

    let mut score = 0usize;
    if goal_lower.contains(&path_lower) {
        score += 50;
    } else if let Some(fname) = Path::new(path).file_name().and_then(|n| n.to_str()) {
        if fname.len() >= 4 && goal_lower.contains(&fname.to_ascii_lowercase()) {
            score += 25;
        }
    }
    if pin_set.contains(path) {
        score += 15;
    }
    if suggested_set.contains(path) {
        score += 8;
    }
    for kw in keywords {
        if token_matches_keyword(&path_tokens, kw) {
            score += 3;
        }
        if token_matches_keyword(&sym_tokens, kw) {
            score += 2;
        }
    }
    for kw in expanded_keywords {
        if token_matches_keyword(&path_tokens, kw) {
            score += 2;
        }
        if token_matches_keyword(&sym_tokens, kw) {
            score += 1;
        }
    }
    score
}

fn resolve_target_files(
    graph: &SystemGraph,
    vision: &VisionDoc,
    goal: &str,
    goal_lower: &str,
    pinned_files: &[String],
    grounding: &GoalGroundingReport,
    expanded_keywords: &[String],
) -> Vec<String> {
    let protected_patterns: Vec<String> = vision
        .rules
        .iter()
        .filter_map(|r| match r {
            StructuralRule::ProtectedPath(g) => Some(g.clone()),
            _ => None,
        })
        .collect();
    let protected_set =
        compile_glob_set(&protected_patterns).unwrap_or_else(|_| globset::GlobSet::empty());

    let pin_set: BTreeSet<String> = pinned_files
        .iter()
        .map(|p| PosixPath::new(p.trim()).as_str().to_string())
        .filter(|p| !p.is_empty() && !protected_set.is_match(p))
        .collect();
    let suggested_set: BTreeSet<String> = grounding
        .suggested_files
        .iter()
        .map(|p| PosixPath::new(p.trim()).as_str().to_string())
        .filter(|p| !p.is_empty() && !protected_set.is_match(p))
        .collect();
    let goal_keywords = extract_positive_keywords(goal);

    let mut scored: Vec<(usize, String)> = graph
        .files
        .keys()
        .map(|p| p.as_str().to_string())
        .filter(|p| !protected_set.is_match(p))
        .filter_map(|path| {
            let s = score_target_file(
                graph,
                &path,
                goal_lower,
                &goal_keywords,
                expanded_keywords,
                &pin_set,
                &suggested_set,
            );
            (s > 0).then_some((s, path))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut targets: Vec<String> = scored.into_iter().take(4).map(|(_, p)| p).collect();
    if targets.is_empty() {
        targets.extend(pin_set.into_iter().take(4));
    }
    targets
}

fn build_clarifying_questions(
    bg: bool,
    domain_tags: &[String],
    mapped_terms: &[(String, String)],
    suggested_files: &[String],
) -> Vec<String> {
    let area_hint = mapped_terms
        .first()
        .map(|(_, label)| label.as_str())
        .or_else(|| domain_tags.first().map(String::as_str));

    let q1 = if bg {
        match area_hint {
            Some(area) => format!(
                "Разбрах, че става дума за „{area}“, но не виждам конкретен файл — кой файл да пипне Ultron (или го отбележи с `@`)?"
            ),
            None => "Кой конкретен файл или функция искаш да променим (можеш да го посочиш с `@файл`)?".to_string(),
        }
    } else {
        match area_hint {
            Some(area) => format!(
                "I mapped this to {area}, but could not match a file in this repo — which file should we scope (or pin with `@`)?"
            ),
            None => "Which specific file or behavior should we target before creating a task (pin one with `@` or name the symptom)?".to_string(),
        }
    };

    let mut out = vec![q1];
    if !suggested_files.is_empty() {
        let joined = suggested_files.join(", ");
        out.push(if bg {
            format!("Вероятни файлове: {joined} — някой от тях ли е правилният?")
        } else {
            format!("Possible starting files: {joined} — should I scope one of these?")
        });
    }
    out
}

fn build_understanding_and_spec(
    bg: bool,
    raw_goal: &str,
    mapped_terms: &[(String, String)],
    domain_tags: &[String],
    target_files: &[String],
) -> (String, String) {
    let focus_labels: Vec<&str> = mapped_terms.iter().map(|(_, l)| l.as_str()).collect();
    let files_str = target_files.join(", ");

    let plain = if target_files.is_empty() {
        if bg {
            "Заявката е твърде обща — преди да пипаме код, нека уточним точния файл или проблем."
                .to_string()
        } else {
            "This request is too broad to safely edit files yet — let's nail down the exact target first.".to_string()
        }
    } else if focus_labels.is_empty() {
        if bg {
            format!("Целта е фокусирана върху: {files_str}.")
        } else {
            format!("Focused on {files_str} for: {raw_goal}.")
        }
    } else if bg {
        format!(
            "Преведено към {} — ще работим в: {}.",
            focus_labels.join(" и "),
            files_str
        )
    } else {
        format!(
            "Mapped to {} in: {}.",
            focus_labels.join(" and "),
            files_str
        )
    };

    let domain_part = if domain_tags.is_empty() {
        "general".to_string()
    } else {
        domain_tags.join(", ")
    };
    let scope_part = if target_files.is_empty() {
        "unscoped — awaiting user file confirmation".to_string()
    } else {
        files_str
    };
    let technical_spec =
        format!("Domain: [{domain_part}]. Target scope: [{scope_part}]. Objective: {raw_goal}");
    (plain, technical_spec)
}

/// Deterministically translate casual slang / plain language into scoped engineering specs and target files.
pub fn translate_user_intent(
    graph: &SystemGraph,
    vision: &VisionDoc,
    goal: &str,
    pinned_files: &[String],
    grounding: &GoalGroundingReport,
) -> TranslatedIntent {
    let trimmed = goal.trim();
    let goal_lower = trimmed.to_lowercase().replace('\\', "/");
    let bg = has_cyrillic(trimmed);

    let (domain_tags, mapped_terms, expanded_keywords) = extract_matched_slang(&goal_lower);
    let target_files = resolve_target_files(
        graph,
        vision,
        trimmed,
        &goal_lower,
        pinned_files,
        grounding,
        &expanded_keywords,
    );

    let clarity = if target_files.is_empty() && pinned_files.is_empty() {
        IntentClarity::NeedsClarification
    } else {
        IntentClarity::Ready
    };

    let (plain_understanding, technical_spec) =
        build_understanding_and_spec(bg, trimmed, &mapped_terms, &domain_tags, &target_files);

    let clarifying_questions = if clarity == IntentClarity::NeedsClarification {
        build_clarifying_questions(bg, &domain_tags, &mapped_terms, &grounding.suggested_files)
    } else {
        Vec::new()
    };

    TranslatedIntent {
        raw_prompt: trimmed.to_string(),
        plain_understanding,
        technical_spec,
        domain_tags,
        mapped_terms,
        target_files,
        clarifying_questions,
        clarity,
        used_api: false,
    }
}

fn strip_json_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(after) = trimmed.strip_prefix("```json") {
        return after.trim_end_matches("```").trim();
    }
    if let Some(after) = trimmed.strip_prefix("```") {
        return after.trim_end_matches("```").trim();
    }
    trimmed
}

/// Optionally refine a deterministic translation via the configured OpenAI-compatible API runner.
pub async fn refine_intent_with_api(
    cfg: &HarnessConfig,
    mut base: TranslatedIntent,
    repo_files: &[String],
) -> TranslatedIntent {
    if ApiRunnerConfig::from_env_and_config(cfg).is_err() {
        return base;
    }

    let sample_files: Vec<&str> = repo_files.iter().take(40).map(String::as_str).collect();
    let sys = "Translate casual developer slang into crisp JSON with keys: \"plain_understanding\" (1 plain-language sentence confirming intent in the user's language), \"technical_spec\" (concise engineering spec), and \"clarifying_questions\" (array of 0-2 short questions if file scope is empty/ambiguous). Return ONLY raw JSON.";
    let usr = format!(
        "User prompt: {}\nDeterministic guess: {}\nCandidate files: {:?}\nRepo sample: {:?}",
        base.raw_prompt, base.technical_spec, base.target_files, sample_files
    );

    let Ok(raw) = request_challenge_critique(cfg, sys, &usr).await else {
        return base;
    };
    let Ok(val) = serde_json::from_str::<Value>(strip_json_fence(&raw)) else {
        return base;
    };

    if let Some(plain) = val.get("plain_understanding").and_then(Value::as_str) {
        let t = plain.trim();
        if !t.is_empty() {
            base.plain_understanding = t.to_string();
        }
    }
    if let Some(spec) = val.get("technical_spec").and_then(Value::as_str) {
        let t = spec.trim();
        if !t.is_empty() {
            base.technical_spec = t.to_string();
        }
    }
    if let Some(qs) = val.get("clarifying_questions").and_then(Value::as_array) {
        let parsed: Vec<String> = qs
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(2)
            .map(String::from)
            .collect();
        if !parsed.is_empty() && base.clarity == IntentClarity::NeedsClarification {
            base.clarifying_questions = parsed;
        }
    }
    base.used_api = true;
    base
}

fn humanize_blocking_reason(reason: &str) -> String {
    let low = reason.to_ascii_lowercase();
    if low.contains("outside step allowed_files") || low.contains("outside allowed_files") {
        return format!(
            "An edit touched a file outside the approved list — trim that edit or widen the task scope ({reason})."
        );
    }
    if low.contains("protected")
        || low.contains("vision lock")
        || low.contains("vision is unlocked")
    {
        return format!("A protected file or rule lock stopped this change ({reason}).");
    }
    if low.contains("circular") || low.contains("cycle") {
        return format!(
            "Two files now import each other in a loop — break the cycle before keeping ({reason})."
        );
    }
    if low.contains("verification command") || low.contains("verify_cmd") {
        return format!(
            "The test check failed — read the failure below and fix before keeping ({reason})."
        );
    }
    reason.to_string()
}

/// Translate gate verdicts, AST checks, and file diffs into plain human-readable next steps.
pub fn translate_technical_result(
    step: &PlanStep,
    verdict: Option<&GateVerdict>,
    checks: &[PlainCheck],
    change_summary: &[FileChangeSummary],
    abstraction: Option<&DiffAbstractionReport>,
) -> HumanResultSummary {
    let what_changed: Vec<String> = change_summary
        .iter()
        .take(5)
        .map(|f| format!("{}: {}", f.path, f.headline))
        .collect();

    let mut plain_issues: Vec<String> = checks
        .iter()
        .filter(|c| c.status == "fail")
        .map(|c| humanize_blocking_reason(&c.detail))
        .collect();

    if let Some(v) = verdict {
        for r in &v.blocking_reasons {
            let msg = humanize_blocking_reason(r);
            if !plain_issues.contains(&msg) {
                plain_issues.push(msg);
            }
        }
    }
    if let Some(abs) = abstraction {
        if abs.level == AbstractionLevel::OverAbstracted {
            plain_issues.push(format!(
                "Code adds extra wrapper layers instead of keeping it simple: {}",
                abs.summary
            ));
        }
    }

    let not_run = checks.iter().any(|c| c.status == "not_run");
    let (headline, next_action) = match verdict {
        None => (
            format!("'{}' hasn't been checked yet", step.title),
            "Click Check once edits are ready so Ultron verifies scope and runs tests.".to_string(),
        ),
        Some(v) if !v.passed => (
            "Blocked — fix issues before keeping".to_string(),
            "Fix the problem(s) above (or undo extra file edits), then click Re-check.".to_string(),
        ),
        Some(v) if v.verify_exit_code == Some(0) && !not_run => {
            if abstraction.is_some_and(|a| a.level == AbstractionLevel::OverAbstracted) {
                (
                    "Tests passed, but changes look over-complicated".to_string(),
                    "Click Simplify changes if you want cleaner code, or click Keep to accept."
                        .to_string(),
                )
            } else {
                (
                    "All checks passed".to_string(),
                    "Looks good — click Keep to save these changes.".to_string(),
                )
            }
        }
        Some(_) => (
            "Files look clean, but tests haven't run yet".to_string(),
            "Click Re-check so Ultron runs your test command before keeping.".to_string(),
        ),
    };

    HumanResultSummary {
        headline,
        what_changed,
        plain_issues,
        next_action,
    }
}
