//! plan-view: a live view of a pi-supervisor plan.md.
//!
//! A vertical tree: an execution overview (plan status, tasks, worker budget, score, state counts), one section per
//! stage with its own progress, one row per task, and the selected or running task expanded into its current execution,
//! attempt timeline, dependencies, acceptance command and objective. Both plan.md and .pi-supervisor/state.json are read
//! again every two seconds, so the view follows a live run.
//!
//! Selection (keyboard) and execution (runtime state) are drawn separately: selection is a full-width background, running
//! is an amber icon, label and left rail, and both can be true at once.
//!
//! e opens plan.md in $VISUAL/$EDITOR at the selected task. The saved edit is merged with whatever the Supervisor wrote
//! meanwhile, checked with `pi-supervisor plan-check`, written to plan.md, and the Supervisor (the hc terminal named by
//! --supervisor) is told to take it in with plan_read. b asks a side question (`pi-supervisor btw`): a copy of the
//! Supervisor's conversation answers it without interrupting the run.
//!
//! usage: plan-view <plan.md> [--supervisor <hc terminal>]

mod clipboard;
mod survey;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton,
    MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Terminal;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Default, Clone)]
struct Task {
    id: String,
    kind: String,
    result: String,
    merged: String,
    title: String,
    status: String,
    tier: String,
    depends: String,
    needs: String,
    agent: String,
    verify: String,
    note: String,
    description: String,
}

#[derive(Default, Clone)]
struct Attempt {
    number: u64,
    machine: String,
    agent: String,
    model: String,
    effort: String,
    limit: f64,
    started: u64,
    ended: Option<u64>,
    // Time the worker's machine was out of reach: it does not count against the attempt, as in the engine.
    offline_ms: u64,
    offline_since: Option<u64>,
    outcome: Option<String>,
    reason: String,
}

#[derive(Default, Clone)]
struct Plan {
    // "> ..." lines: where the project stands (baseline, scores, budgets), written by the engine.
    overview: Vec<String>,
    spec: String,
    tasks: Vec<Task>,
}

// A measured experiment as the engine registered it (state.json "candidates"): its result stands whether or not it was
// promoted to the integration branch.
#[derive(Default, Clone)]
struct Candidate {
    id: String,
    parent: String,
    score: Option<f64>,
    base_score: Option<f64>,
    gain: Option<f64>,
    evaluation: String,
    promotion: String,
    reason: String,
    machine: String,
    agent: String,
    model: String,
    replaced_by: String,
}

// What the engine's state.json says about the run, beyond the task list plan.md carries.
#[derive(Default, Clone)]
struct Runtime {
    candidates: Vec<Candidate>,
    // The task whose result the integration branch holds, and its score.
    incumbent: Option<String>,
    head: Option<f64>,
    head_changes: HashMap<String, (Option<f64>, f64)>,
    attempts: Vec<(String, Attempt)>,
    task_attempts: HashMap<String, u64>,
    dispatches: Option<u64>,
    budget_total: Option<f64>,
    baseline: Option<f64>,
    best: Option<f64>,
    metric: Option<String>,
    direction: Option<String>,
    stopped: Option<String>,
}

// Field names as the engine writes them in Chinese, and as older plan.md files wrote them in English.
fn field_key(name: &str) -> Option<&'static str> {
    Some(match name {
        "狀態" | "status" => "status",
        "難度" | "tier" => "tier",
        "類型" | "kind" => "kind",
        "結果" | "result" => "result",
        "基於" | "from" => "from",
        "需合併" | "dependsMerged" => "merged",
        "依賴" | "depends" => "depends",
        "需要" | "needs" => "needs",
        "agent" => "agent",
        "驗收" | "verify" => "verify",
        "備註" | "note" => "note",
        _ => return None,
    })
}

fn status_key(value: &str) -> &'static str {
    match value {
        "完成" | "done" => "done",
        "執行中" | "running" => "running",
        "失敗" | "failed" => "failed",
        _ => "pending",
    }
}

fn parse_plan(text: &str) -> Plan {
    let mut overview = Vec::new();
    let mut spec = String::new();
    let mut in_spec = false;
    let mut tasks: Vec<Task> = Vec::new();
    let mut in_tasks = false;
    let mut in_fields = false;
    let mut current: Option<Task> = None;
    for line in text.lines() {
        // The engine's "[x] stage-N: ..." checklist is skipped: stages are derived from dependencies instead, so their
        // counts always agree with the task rows (the checklist counts only completed tasks of the last write).
        if !in_tasks && !in_spec && line.starts_with("> ") {
            overview.push(line.trim_start_matches("> ").trim().to_string());
            continue;
        }
        if line.starts_with("[x] stage") || line.starts_with("[ ] stage") {
            continue;
        }
        if let Some(heading) = line.strip_prefix("## ") {
            if let Some(task) = current.take() {
                tasks.push(task);
            }
            in_tasks = matches!(heading.trim(), "任務" | "Tasks");
            in_spec = matches!(heading.trim(), "規格" | "Spec");
            continue;
        }
        if in_spec {
            spec.push_str(line);
            spec.push('\n');
        }
        if !in_tasks {
            continue;
        }
        if let Some(heading) = line.strip_prefix("### ") {
            if let Some(task) = current.take() {
                tasks.push(task);
            }
            let heading = heading.trim();
            let (id, rest) = heading.split_once(char::is_whitespace).unwrap_or((heading, ""));
            let title = rest.trim_start().trim_start_matches(['—', '–', '-', ':']).trim();
            current = Some(Task { id: id.to_string(), title: title.to_string(), status: "pending".into(), ..Default::default() });
            in_fields = true;
            continue;
        }
        let Some(task) = current.as_mut() else { continue };
        if in_fields {
            if line.trim().is_empty() && task.status == "pending" && task.tier.is_empty() && task.verify.is_empty() {
                continue;
            }
            if let Some(body) = line.strip_prefix("- ") {
                if let Some((name, value)) = body.split_once([':', '：']) {
                    if let Some(key) = field_key(name.trim()) {
                        let value = value.trim().to_string();
                        match key {
                            "status" => task.status = status_key(&value).to_string(),
                            "tier" => task.tier = value,
                            "kind" => task.kind = value,
                            "result" => task.result = value,
                            "from" => {} // Candidate lineage; stage edges come from the dependency fields.
                            "merged" => task.merged = value,
                            "depends" => task.depends = value,
                            "needs" => task.needs = value,
                            "agent" => task.agent = value,
                            "verify" => task.verify = value.trim_matches('`').to_string(),
                            _ => task.note = value,
                        }
                        continue;
                    }
                }
            }
            in_fields = false;
        }
        if !task.description.is_empty() || !line.trim().is_empty() {
            task.description.push_str(line);
            task.description.push('\n');
        }
    }
    if let Some(task) = current.take() {
        tasks.push(task);
    }
    for task in &mut tasks {
        task.description = task.description.trim().to_string();
        if task.tier.is_empty() {
            task.tier = "medium".into();
        }
    }
    Plan { overview, spec, tasks }
}

// One task's dependencies, as written: "T1, T2" or "T1、T2".
fn deps_of(task: &Task) -> Vec<&str> {
    task.depends
        .split(['、', ',', ' ', '，'])
        .chain(task.merged.split(['、', ',', ' ', '，']))
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .collect()
}

// Groups tasks into stages by dependency depth, the way the engine does (goal-driven-agent/src/plan.mjs, stagesOf):
// stage 1 needs nothing, stage N waits only for earlier stages. The engine's own checklist lines are not trusted, so a
// stage's progress always matches the task rows below it.
fn stages_of(tasks: &[Task]) -> Vec<Vec<usize>> {
    fn depth_of(tasks: &[Task], index: usize, memo: &mut HashMap<usize, usize>, seen: &mut Vec<usize>) -> usize {
        if let Some(depth) = memo.get(&index) {
            return *depth;
        }
        // A dependency cycle must not hang the view; the depth taken so far stands.
        if seen.contains(&index) {
            return 0;
        }
        seen.push(index);
        let below = deps_of(&tasks[index])
            .into_iter()
            .filter_map(|id| tasks.iter().position(|task| task.id == id))
            .map(|dep| depth_of(tasks, dep, memo, seen))
            .max()
            .map_or(0, |depth| depth + 1);
        seen.pop();
        memo.insert(index, below);
        below
    }
    let mut memo = HashMap::new();
    let mut stages: Vec<Vec<usize>> = Vec::new();
    for index in 0..tasks.len() {
        let depth = depth_of(tasks, index, &mut memo, &mut Vec::new());
        if stages.len() <= depth {
            stages.resize(depth + 1, Vec::new());
        }
        stages[depth].push(index);
    }
    stages
}

// The first two numbers of a text, e.g. "76/480" -> (76, 480).
fn numbers_in(text: &str) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    let mut token = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() || (ch == '.' && !token.is_empty() && !token.contains('.')) {
            token.push(ch);
        } else if !token.is_empty() {
            if let Ok(value) = token.parse::<f64>() {
                out.push(value);
            }
            token.clear();
        }
    }
    if !token.is_empty() {
        if let Ok(value) = token.parse::<f64>() {
            out.push(value);
        }
    }
    out
}

// Only the numbers written like a score (with a decimal point), so a task ID is never read as one.
fn scores_in(text: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let mut token = String::new();
    for ch in text.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() || (ch == '.' && !token.is_empty() && !token.contains('.')) {
            token.push(ch);
        } else if !token.is_empty() {
            if token.contains('.') {
                if let Ok(value) = token.parse::<f64>() {
                    out.push(value);
                }
            }
            token.clear();
        }
    }
    out
}

fn ratio_after(text: &str, marker: &str) -> Option<(f64, f64)> {
    let rest = &text[text.find(marker)? + marker.len()..];
    let numbers = numbers_in(rest);
    match numbers.len() {
        0 | 1 => None,
        _ => Some((numbers[0], numbers[1])),
    }
}

fn parse_state(text: &str, overview: &[String]) -> Runtime {
    let mut runtime = Runtime::default();
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(text) {
        let text_of = |value: &serde_json::Value, key: &str| value.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let score_of = |key: &str| {
            json.get(key)
                .and_then(|entry| entry.get("score"))
                .and_then(|score| score.as_f64().or_else(|| score.as_str().and_then(|s| s.parse().ok())))
        };
        runtime.head = score_of("head");
        runtime.incumbent = json.get("head").map(|head| text_of(head, "taskId")).filter(|id| !id.is_empty());
        for candidate in json.get("candidates").and_then(|c| c.as_array()).into_iter().flatten() {
            let number = |key: &str| candidate.get(key).and_then(|v| v.as_f64());
            runtime.candidates.push(Candidate {
                id: text_of(candidate, "id"),
                parent: text_of(candidate, "parent"),
                score: number("score"),
                base_score: number("baseScore"),
                gain: number("gain"),
                evaluation: text_of(candidate, "evaluation"),
                promotion: text_of(candidate, "promotion"),
                reason: text_of(candidate, "promotionReason"),
                machine: text_of(candidate, "machine"),
                agent: text_of(candidate, "agent"),
                model: text_of(candidate, "model"),
                replaced_by: text_of(candidate, "replacedBy"),
            });
        }
        if runtime.candidates.is_empty() {
            // Older engines stored integrated scores in the order they were applied.
            let scores = json["scores"].as_array().into_iter().flatten();
            runtime.head_changes = score_changes(scores.filter(|entry| entry["integrated"].as_bool() == Some(true)));
        }
        runtime.dispatches = json.get("counters").and_then(|c| c.get("dispatches")).and_then(|v| v.as_u64());
        runtime.baseline = score_of("baseline");
        // The best verified score wins; a run with only an integration head reports that.
        runtime.best = score_of("best").or_else(|| score_of("head"));
        if let Some(objective) = json.get("objective") {
            let metric = text_of(objective, "metric");
            runtime.metric = (!metric.is_empty()).then_some(metric);
            let direction = text_of(objective, "direction");
            runtime.direction = (!direction.is_empty()).then_some(direction);
        }
        if let Some(stopped) = json.get("stopped") {
            let reason = text_of(stopped, "reason");
            runtime.stopped = (!reason.is_empty()).then_some(reason);
        }
        for task in json.get("tasks").and_then(|t| t.as_array()).into_iter().flatten() {
            if let (id, Some(used)) = (text_of(task, "id"), task.get("attemptsUsed").and_then(|v| v.as_u64())) {
                runtime.task_attempts.insert(id, used);
            }
        }
        for attempt in json.get("attempts").and_then(|a| a.as_array()).into_iter().flatten() {
            let number = |key: &str| attempt.get(key).and_then(|v| v.as_u64());
            runtime.attempts.push((text_of(attempt, "taskId"), Attempt {
                number: number("number").unwrap_or(0),
                machine: text_of(attempt, "machine"),
                agent: text_of(attempt, "agent"),
                model: text_of(attempt, "model"),
                effort: text_of(attempt, "effort"),
                limit: number("limitMinutes").map(|m| m as f64).unwrap_or(0.0),
                started: number("startedAt").unwrap_or(0),
                ended: number("endedAt"),
                offline_ms: number("offlineMs").unwrap_or(0),
                offline_since: number("offlineSince"),
                outcome: attempt.get("outcome").and_then(|v| v.as_str()).map(str::to_string),
                reason: text_of(attempt, "reason"),
            }));
        }
    }
    // plan.md's "> " lines carry what the engine writes for people: the budget and, in some plans, the scores.
    for line in overview {
        if runtime.budget_total.is_none() {
            if let Some((_, total)) = ratio_after(line, "Worker 時間").or_else(|| ratio_after(line, "worker minutes")) {
                runtime.budget_total = Some(total);
            }
        }
        let lower = line.to_lowercase();
        if runtime.baseline.is_none() && lower.contains("baseline") {
            runtime.baseline = scores_in(line).first().copied();
        }
        if runtime.best.is_none() {
            if let Some(at) = line.find("最佳").or_else(|| line.find("best")) {
                runtime.best = scores_in(&line[at..]).first().copied();
            }
        }
    }
    runtime
}

fn score_changes<'a>(entries: impl Iterator<Item = &'a serde_json::Value>) -> HashMap<String, (Option<f64>, f64)> {
    let mut previous = None;
    let mut changes = HashMap::new();
    for entry in entries {
        let protocol = entry["protocol"].as_str();
        if let (Some(task), Some(score)) = (entry["taskId"].as_str(), entry["score"].as_f64()) {
            let from = previous.filter(|(old, _)| protocol.is_some() && *old == protocol).map(|(_, score)| score);
            changes.insert(task.to_owned(), (from, score));
            previous = Some((protocol, score));
        } else {
            previous = None;
        }
    }
    changes
}

fn read_journal(path: &Path, runtime: &mut Runtime) -> Option<String> {
    // shortcut: read the journal on refresh, cache the parsed history if journals grow large.
    let text = std::fs::read_to_string(path).ok()?;
    let entries = text.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok());
    let mut heads = Vec::new();
    let mut latest = None;
    for entry in entries {
        // Promotion can happen after scoring and out of evaluation order.
        if entry["type"] == "head" {
            heads.push(entry.clone());
        }
        latest = Some(entry);
    }
    runtime.head_changes.extend(score_changes(heads.iter()));
    latest.as_ref().map(event_summary)
}

fn event_summary(entry: &serde_json::Value) -> String {
    let text_of = |key: &str| entry.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let number = entry.get("number").and_then(|v| v.as_u64()).unwrap_or(0);
    let task = text_of("taskId");
    let machine = text_of("machine");
    let first_line = |text: String| truncate(text.lines().next().unwrap_or("").trim(), 90);
    let at = || if task.is_empty() { String::new() } else { format!("{task} ") };
    let number_at = || if number == 0 { at() } else { format!("{}attempt {number} ", at()) };
    match text_of("type").as_str() {
        "dispatched" => format!("{}dispatched to {machine}", number_at()),
        "settled" => {
            let outcome = text_of("outcome");
            let location = if machine.is_empty() { String::new() } else { format!(" on {machine}") };
            let reason = first_line(text_of("reason"));
            let detail = if reason.is_empty() { String::new() } else { format!(": {reason}") };
            format!("{}{outcome}{location}{detail}", number_at())
        },
        "scored" => match entry.get("score").and_then(|v| v.as_f64()) {
            Some(score) => format!("{}scored {score}", at()),
            None => format!("{}scored", at()),
        },
        "plan_written" => "plan written by the Supervisor".into(),
        "plan_adopted" => format!("plan adopted: {} tasks", entry.get("tasks").and_then(|v| v.as_u64()).unwrap_or(0)),
        "decision_needed" => format!("{}needs a decision", at()),
        "decided" => format!("{}decision given", at()),
        "machine_offline" => format!("{machine} went offline{}", if task.is_empty() { String::new() } else { format!(" during {task}") }),
        "machine_back" => format!("{machine} is back"),
        "machine_low_disk" => format!("{machine} is low on disk"),
        "regression" => format!("regression: {} tests passing", entry.get("passing").and_then(|v| v.as_u64()).unwrap_or(0)),
        "reminded" => format!("{}reminded to carry on", number_at()),
        "verify_passes_already" => format!("{}acceptance already passes", at()),
        "orphan_stopped" => format!("{machine} stopped a worker that was left behind"),
        "resumed" => "run resumed".into(),
        "alert" => first_line(text_of("message")),
        other => format!("{}{other}", at()),
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// Splits text into pieces of at most `width` columns, counting wide (CJK) characters as two.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        let mut used = 0;
        for ch in paragraph.chars() {
            let w = ch.width().unwrap_or(0);
            if used + w > width {
                out.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(ch);
            used += w;
        }
        out.push(line);
    }
    out
}

fn truncate(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

fn pad(text: &str, width: usize) -> String {
    let used = text.width();
    if used >= width {
        truncate(text, width)
    } else {
        format!("{text}{}", " ".repeat(width - used))
    }
}

fn bar(fraction: f64, cells: usize) -> String {
    let cells = cells.max(1);
    let filled = ((fraction.clamp(0.0, 1.0)) * cells as f64).round() as usize;
    let filled = filled.min(cells);
    format!("{}{}", "█".repeat(filled), "░".repeat(cells - filled))
}

// Minutes a worker has spent on an attempt, computed as the engine does: offline time does not count. None when the
// timestamps cannot be trusted (missing, in the future, or ended before they started). Never clamped: a real overrun is
// reported as one.
// "claude claude-opus-5-5" says the same thing twice: the agent is dropped when the model already names it.
fn model_label(agent: &str, model: &str) -> String {
    let model = model.rsplit('/').next().unwrap_or(model);
    if agent.is_empty() || model.to_lowercase().starts_with(&agent.to_lowercase()) {
        model.to_string()
    } else if model.is_empty() {
        agent.to_string()
    } else {
        format!("{agent} {model}")
    }
}

fn elapsed_minutes(attempt: &Attempt, now: u64) -> Option<f64> {
    let ended = attempt.ended.unwrap_or(now);
    if attempt.started == 0 || attempt.started > now || ended < attempt.started {
        return None;
    }
    let offline = attempt.offline_ms + attempt.offline_since.map_or(0, |since| now.saturating_sub(since));
    let used = ended.saturating_sub(attempt.started).saturating_sub(offline);
    Some(used as f64 / 60_000.0)
}

// "23/120m", with the overrun kept rather than clamped.
fn time_text(attempt: &Attempt, now: u64) -> (String, bool) {
    match (elapsed_minutes(attempt, now), attempt.limit) {
        (Some(minutes), limit) if limit > 0.0 => (format!("{minutes:.0}/{limit:.0}m"), minutes > limit),
        (Some(minutes), _) => (format!("{minutes:.0}m"), false),
        (None, limit) if limit > 0.0 => ("--".to_string(), false),
        (None, _) => ("--".to_string(), false),
    }
}

// What a task shows: its runtime state as far as the engine has recorded it. "Retrying" is a pending task whose last
// attempt failed, "Ready" waits only for nothing, "Blocked" waits for a dependency.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Done,
    Running,
    Failed,
    Retrying,
    Ready,
    Blocked,
}

impl Phase {
    fn symbol(self) -> char {
        match self {
            Phase::Done => '✓',
            Phase::Running => '▶',
            Phase::Failed => '✕',
            Phase::Retrying => '↻',
            Phase::Ready => '○',
            Phase::Blocked => '⊘',
        }
    }

    fn label(self) -> &'static str {
        match self {
            Phase::Done => "DONE",
            Phase::Running => "RUNNING",
            Phase::Failed => "FAILED",
            Phase::Retrying => "RETRYING",
            Phase::Ready => "READY",
            Phase::Blocked => "BLOCKED",
        }
    }
}

// Semantic colours, one meaning each. Without true colour the same meanings map to the nearest basic colour, and every
// state keeps its own symbol and label, so the view stays readable without colour at all.
#[derive(Clone, Copy)]
struct Theme {
    fg: Color,
    muted: Color,
    dim: Color,
    running: Color,
    completed: Color,
    failed: Color,
    retrying: Color,
    verifying: Color,
    ready: Color,
    blocked: Color,
    active_bg: Color,
    focus_bg: Color,
    focus_accent: Color,
    separator: Color,
}

fn truecolor() -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    let colorterm = std::env::var("COLORTERM").unwrap_or_default().to_lowercase();
    if colorterm.contains("truecolor") || colorterm.contains("24bit") {
        return true;
    }
    let term = std::env::var("TERM").unwrap_or_default().to_lowercase();
    term.contains("truecolor") || term.contains("24bit") || term.contains("direct")
}

impl Theme {
    fn detect() -> Self {
        Self::with_rgb(truecolor())
    }

    fn with_rgb(rgb: bool) -> Self {
        let pick = |value: (u8, u8, u8), basic: Color| {
            if rgb { Color::Rgb(value.0, value.1, value.2) } else { basic }
        };
        Theme {
            fg: pick((0xE2, 0xE8, 0xF0), Color::Reset),
            muted: pick((0x94, 0xA3, 0xB8), Color::Gray),
            dim: pick((0x64, 0x74, 0x8B), Color::DarkGray),
            running: pick((0xFB, 0xBF, 0x24), Color::Yellow),
            completed: pick((0x4A, 0xDE, 0x80), Color::Green),
            failed: pick((0xF8, 0x71, 0x71), Color::Red),
            retrying: pick((0xFB, 0x92, 0x3C), Color::Yellow),
            verifying: pick((0x60, 0xA5, 0xFA), Color::Cyan),
            ready: pick((0xE2, 0xE8, 0xF0), Color::Reset),
            blocked: pick((0x64, 0x74, 0x8B), Color::DarkGray),
            active_bg: pick((0x33, 0x2B, 0x1B), Color::Black),
            focus_bg: pick((0x26, 0x36, 0x4C), Color::DarkGray),
            focus_accent: pick((0x60, 0xA5, 0xFA), Color::Cyan),
            separator: pick((0x30, 0x37, 0x41), Color::DarkGray),
        }
    }

    fn phase(&self, phase: Phase) -> Color {
        match phase {
            Phase::Done => self.completed,
            Phase::Running => self.running,
            Phase::Failed => self.failed,
            Phase::Retrying => self.retrying,
            Phase::Ready => self.ready,
            Phase::Blocked => self.blocked,
        }
    }
}

// Cuts a line to `width` display columns, ending it with an ellipsis.
fn clip(line: Line<'static>, width: usize) -> Line<'static> {
    if line.width() <= width {
        return line;
    }
    if width == 0 {
        return Line::raw("");
    }
    let mut spans = Vec::new();
    let mut used = 0;
    let room = width.saturating_sub(1);
    for span in line.spans {
        let mut text = String::new();
        for ch in span.content.chars() {
            let w = ch.width().unwrap_or(0);
            if used + w > room {
                break;
            }
            text.push(ch);
            used += w;
        }
        if !text.is_empty() {
            spans.push(Span::styled(text, span.style));
        }
        if used >= room {
            break;
        }
    }
    spans.push(Span::raw("…"));
    Line::from(spans)
}

// A line filled to the full terminal width, so a background covers the whole row.
fn row(spans: Vec<Span<'static>>, width: usize, bg: Option<Color>) -> Line<'static> {
    let mut line = clip(Line::from(spans), width);
    let used = line.width();
    if used < width {
        line.spans.push(Span::raw(" ".repeat(width - used)));
    }
    if let Some(bg) = bg {
        line = line.patch_style(Style::default().bg(bg));
    }
    line
}

fn right_aligned(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize, bg: Option<Color>) -> Line<'static> {
    let used: usize = left.iter().map(|s| s.content.width()).sum::<usize>()
        + right.iter().map(|s| s.content.width()).sum::<usize>();
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(width.saturating_sub(used))));
    spans.extend(right);
    row(spans, width, bg)
}

struct App {
    plan_path: PathBuf,
    state_path: PathBuf,
    journal_path: PathBuf,
    plan: Plan,
    runtime: Runtime,
    theme: Theme,
    // Expansion the user set by hand, by task ID: everything else follows the task's state (running is open).
    open: HashMap<String, bool>,
    // Selection by task ID, so a refresh that reorders or adds tasks keeps the same task selected.
    selected_id: Option<String>,
    scroll: usize,
    // Set when the selection moved by keyboard: the next draw scrolls it into view.
    follow: bool,
    // For each drawn line of the task list, the task it belongs to.
    owners: Vec<Option<usize>>,
    list_area: Rect,
    survey: Option<survey::Review>,
    loaded: Instant,
    missing: bool,
    last_event: Option<String>,
    // The Supervisor's hc terminal, told about a hand edit of plan.md.
    supervisor: Option<String>,
    // A side question being typed, when Some.
    asking: Option<String>,
    // Side questions and their answers (None while waiting), the panel's visibility and its scroll from the bottom.
    btw: Vec<(String, Option<String>)>,
    btw_open: bool,
    btw_scroll: usize,
    answers: (mpsc::Sender<(usize, String)>, mpsc::Receiver<(usize, String)>),
    // A line shown in place of the key help for a while: the outcome of an edit.
    message: Option<(String, Color, Instant)>,
    help: bool,
}

const NUDGE: &str = "I edited plan.md by hand. Call plan_read to take in the new plan, then carry on from it: dispatch ready tasks and collect running workers.";

const KEYS: &str = "s 調研／來源 · 拖曳放開複製 · ↑↓/jk 選擇 · Enter 展開 · g 執行中的任務 · a/c 全展開/收合 · e 編輯 plan.md · b 問 Supervisor · ? 說明 · q 離開";

const HELP: &[&str] = &[
    "任務",
    "  ↑ ↓ / k j     選擇        Enter/空白    展開或收合        g   跳到執行中的任務",
    "  a / c         全部展開 / 全部收合",
    "其他",
    "  s  調研／來源               survey 任務按 Enter 開啟報告",
    "  滑鼠拖曳放開即可複製       Esc 清除選取反白",
    "  e  編輯 plan.md              b  問 Supervisor 一個問題（不中斷執行）",
    "  PgUp/PgDn 捲動問答   x 清除問答   Esc 收起問答   q 離開",
    "符號：✓ 完成  ▶ 執行中  ↻ 重試  ✕ 失敗  ○ 待辦  ⊘ 等依賴",
];

fn run_text(command: &mut Command) -> Result<String, String> {
    match command.output() {
        Ok(out) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if err.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { err })
        }
        Err(error) => Err(error.to_string()),
    }
}

// Opens a file in the user's editor, at a line when the editor is one known to take +N.
fn open_editor(path: &Path, line: Option<usize>) -> io::Result<()> {
    let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "vi".into());
    let program = editor.split_whitespace().next().unwrap_or("vi");
    let name = program.rsplit('/').next().unwrap_or(program);
    let mut args = Vec::new();
    if let Some(line) = line {
        if ["vi", "vim", "nvim", "nano", "hx", "emacs", "micro", "kak"].contains(&name) {
            args.push(format!("+{line}"));
        }
    }
    args.push(path.display().to_string());
    Command::new("sh").arg("-c").arg(format!("{editor} \"$@\"")).arg("sh").args(args).status()?;
    Ok(())
}

// The parts of a task the engine takes from a hand edit.
fn editable(task: &Task) -> (&str, &str, &str, &str, &str, &str, &str) {
    (&task.title, &task.depends, &task.needs, &task.agent, &task.tier, &task.verify, &task.description)
}

impl App {
    fn new(plan_path: PathBuf, supervisor: Option<String>) -> Self {
        let dir = plan_path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        let state_path = dir.join(".pi-supervisor").join("state.json");
        let journal_path = dir.join(".pi-supervisor").join("journal.jsonl");
        App {
            plan_path,
            state_path,
            journal_path,
            plan: Plan::default(),
            runtime: Runtime::default(),
            theme: Theme::detect(),
            open: HashMap::new(),
            selected_id: None,
            scroll: 0,
            follow: false,
            owners: Vec::new(),
            list_area: Rect::default(),
            survey: None,
            loaded: Instant::now(),
            missing: true,
            last_event: None,
            supervisor,
            asking: None,
            btw: Vec::new(),
            btw_open: false,
            btw_scroll: 0,
            answers: mpsc::channel(),
            message: None,
            help: false,
        }
    }

    fn reload(&mut self) {
        match std::fs::read_to_string(&self.plan_path) {
            Ok(text) => {
                self.plan = parse_plan(&text);
                self.missing = false;
            }
            Err(_) => self.missing = true,
        }
        let state = std::fs::read_to_string(&self.state_path).unwrap_or_default();
        self.runtime = parse_state(&state, &self.plan.overview);
        self.last_event = read_journal(&self.journal_path, &mut self.runtime);
        // Keep the selection on the same task, by ID.
        if let Some(id) = &self.selected_id {
            if !self.plan.tasks.iter().any(|task| &task.id == id) {
                self.selected_id = self.plan.tasks.first().map(|task| task.id.clone());
            }
        } else {
            self.selected_id = self.plan.tasks.first().map(|task| task.id.clone());
        }
        self.loaded = Instant::now();
    }

    fn repo(&self) -> PathBuf {
        self.plan_path.parent().filter(|path| !path.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
    }

    fn review_survey(&mut self, from_task: bool) {
        let mut context = Vec::new();
        if let Some(task) = self.selected().map(|index| &self.plan.tasks[index]) {
            context.push(format!("任務 {} · {}\n{}\n{}", task.id, task.title, task.description, task.note));
        }
        let spec = self.plan.spec.trim();
        context.push(format!("計畫規格與採納\n{}", if spec.is_empty() { "未提供" } else { spec }));
        self.survey = Some(survey::Review::open(&self.repo(), context, from_task));
    }

    fn plan_name(&self) -> String {
        self.repo().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "plan".into())
    }

    fn say(&mut self, text: impl Into<String>, color: Color) {
        self.message = Some((text.into(), color, Instant::now()));
    }

    fn selected(&self) -> Option<usize> {
        if self.plan.tasks.is_empty() {
            return None;
        }
        let index = self
            .selected_id
            .as_ref()
            .and_then(|id| self.plan.tasks.iter().position(|task| &task.id == id))
            .unwrap_or(0);
        Some(index.min(self.plan.tasks.len() - 1))
    }

    fn select(&mut self, index: usize) {
        self.selected_id = self.plan.tasks.get(index).map(|task| task.id.clone());
    }

    fn attempts_of(&self, id: &str) -> Vec<&Attempt> {
        let mut attempts: Vec<&Attempt> = self.runtime.attempts.iter().filter(|(task, _)| task == id).map(|(_, a)| a).collect();
        attempts.sort_by_key(|a| a.number);
        attempts
    }

    fn unmet_deps(&self, index: usize) -> Vec<String> {
        deps_of(&self.plan.tasks[index])
            .into_iter()
            .filter(|id| self.plan.tasks.iter().find(|task| task.id == *id).is_some_and(|task| task.status != "done"))
            .map(str::to_string)
            .collect()
    }

    fn phase(&self, index: usize) -> Phase {
        let task = &self.plan.tasks[index];
        match task.status.as_str() {
            "done" => Phase::Done,
            "running" => Phase::Running,
            "failed" => Phase::Failed,
            _ => {
                if !self.unmet_deps(index).is_empty() {
                    Phase::Blocked
                } else if self.attempts_of(&task.id).iter().any(|a| a.ended.is_some() && a.outcome.as_deref() != Some("done")) {
                    Phase::Retrying
                } else {
                    Phase::Ready
                }
            }
        }
    }

    fn expanded(&self, index: usize) -> bool {
        let task = &self.plan.tasks[index];
        self.open.get(&task.id).copied().unwrap_or(self.phase(index) == Phase::Running)
    }

    fn toggle(&mut self, index: usize) {
        let expanded = !self.expanded(index);
        if let Some(task) = self.plan.tasks.get(index) {
            self.open.insert(task.id.clone(), expanded);
            self.selected_id = Some(task.id.clone());
        }
    }

    fn worker_minutes(&self, now: u64) -> f64 {
        self.runtime.attempts.iter().filter_map(|(_, attempt)| elapsed_minutes(attempt, now)).sum()
    }

    fn done_count(&self, ids: impl Iterator<Item = usize>) -> usize {
        ids.filter(|index| self.plan.tasks[*index].status == "done").count()
    }

    // The compact execution overview: plan status, tasks, worker budget, score, and how many tasks are in each state.
    fn header_lines(&self, width: usize, now: u64) -> Vec<Line<'static>> {
        let t = self.theme;
        let tasks = self.plan.tasks.len();
        let done = self.done_count(0..tasks);
        let minutes = self.worker_minutes(now);
        let (status, status_color) = if self.missing {
            ("WAITING", t.blocked)
        } else if self.runtime.stopped.is_some() {
            ("STOPPED", t.failed)
        } else if tasks > 0 && done == tasks {
            ("COMPLETE", t.completed)
        } else if (0..tasks).any(|index| self.plan.tasks[index].status == "running") {
            ("RUNNING", t.running)
        } else {
            ("IDLE", t.muted)
        };
        let score = match (self.runtime.baseline, self.runtime.best) {
            (Some(baseline), Some(best)) => {
                let change = if self.runtime.direction.as_deref() == Some("minimize") { baseline - best } else { best - baseline };
                let percent = if baseline != 0.0 { change / baseline.abs() * 100.0 } else { 0.0 };
                Some(format!("{baseline} → {best}  ({}{percent:.2}%)", if percent >= 0.0 { "+" } else { "" }))
            }
            (None, Some(best)) | (Some(best), None) => Some(format!("{best}")),
            _ => None,
        };
        let budget = self.runtime.budget_total.map(|total| (minutes, total));

        if width < 70 {
            let mut lines = vec![right_aligned(
                vec![
                    Span::styled(" SUPERVISOR", Style::default().fg(t.muted)),
                    Span::styled(format!("  {}", truncate(&self.plan_name(), width.saturating_sub(24))), Style::default().fg(t.fg).add_modifier(Modifier::BOLD)),
                ],
                vec![
                    Span::styled(format!("● {status} "), Style::default().fg(status_color).add_modifier(Modifier::BOLD)),
                ],
                width,
                None,
            )];
            let mut summary = format!(" {done}/{tasks} done");
            match budget {
                Some((used, total)) if total > 0.0 && used > total => summary.push_str(&format!(" · {used:.0}/{total:.0}m ! OVER BUDGET")),
                Some((used, total)) => summary.push_str(&format!(" · {used:.0}/{total:.0}m")),
                None => summary.push_str(&format!(" · {minutes:.0}m")),
            }
            if let Some(dispatches) = self.runtime.dispatches {
                summary.push_str(&format!(" · {dispatches} 派工"));
            }
            lines.push(row(vec![Span::styled(truncate(&summary, width), Style::default().fg(t.muted))], width, None));
            if let Some(score) = score {
                lines.push(row(vec![
                    Span::styled(" Score   ", Style::default().fg(t.muted)),
                    Span::styled(truncate(&score, width.saturating_sub(9)), Style::default().fg(t.fg)),
                ], width, None));
            }
            return lines;
        }

        let cells = if width < 100 { 8 } else { 10 };
        let mut lines = vec![right_aligned(
            vec![
                Span::styled(" SUPERVISOR ", Style::default().fg(t.dim)),
                Span::styled("/ ", Style::default().fg(t.dim)),
                Span::styled(truncate(&self.plan_name(), width.saturating_sub(30)), Style::default().fg(t.fg).add_modifier(Modifier::BOLD)),
            ],
            vec![
                Span::styled(format!("● {status} "), Style::default().fg(status_color).add_modifier(Modifier::BOLD)),
            ],
            width,
            None,
        )];
        lines.push(row(vec![Span::styled("─".repeat(width), Style::default().fg(t.separator))], width, None));
        let percent = if tasks > 0 { done as f64 / tasks as f64 * 100.0 } else { 0.0 };
        // Values are padded to one width so the bars do not jump as the numbers grow.
        let metric = |label: &str, value: String, fraction: Option<f64>, suffix: String, warn: bool| -> Line<'static> {
            let mut spans = vec![
                Span::styled(format!(" {}", pad(label, 8)), Style::default().fg(t.muted)),
                Span::styled(format!("{:>8}", value), Style::default().fg(t.fg).add_modifier(Modifier::BOLD)),
            ];
            if let Some(fraction) = fraction {
                spans.push(Span::styled(format!("  [{}]", bar(fraction, cells)), Style::default().fg(if warn { t.failed } else { t.muted })));
            }
            if !suffix.is_empty() {
                spans.push(Span::styled(format!(" {suffix}"), Style::default().fg(if warn { t.failed } else { t.muted })));
            }
            row(spans, width, None)
        };
        lines.push(metric("Tasks", format!("{done}/{tasks}"), Some(if tasks > 0 { done as f64 / tasks as f64 } else { 0.0 }), format!("{percent:.0}%"), false));
        let over = budget.is_some_and(|(used, total)| total > 0.0 && used > total);
        match budget {
            Some((used, total)) => lines.push(metric(
                "Budget",
                format!("{used:.0}/{total:.0}m"),
                Some(if total > 0.0 { used / total } else { 0.0 }),
                if over { "! OVER BUDGET".to_string() } else { format!("{:.0}%", if total > 0.0 { used / total * 100.0 } else { 0.0 }) },
                over,
            )),
            None => lines.push(metric("Budget", format!("{minutes:.0}m"), None, String::new(), false)),
        }
        if let Some(score) = score {
            let label = self.runtime.metric.clone().unwrap_or_else(|| "Score".into());
            let label_width = width.saturating_sub(score.width() + 2).min(label.width().max(7));
            lines.push(row(vec![
                Span::styled(format!(" {}", pad(&label, label_width)), Style::default().fg(t.muted)),
                Span::styled(format!(" {score}"), Style::default().fg(t.fg).add_modifier(Modifier::BOLD)),
            ], width, None));
        }
        lines.push(self.counts_line(width));
        // Anything else the engine wrote about where the project stands (regression, unmerged experiments).
        for line in self.plan.overview.iter().filter(|line| {
            let lower = line.to_lowercase();
            !(lower.contains("worker 時間") || lower.contains("worker minutes") || lower.contains("baseline")
                || line.contains("最佳") || lower.contains("best"))
        }).take(2) {
            lines.push(row(vec![Span::styled(truncate(line, width), Style::default().fg(t.dim))], width, None));
        }
        lines
    }

    fn counts_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        let tasks = self.plan.tasks.len();
        let mut counts: Vec<(Phase, usize)> = Vec::new();
        for phase in [Phase::Done, Phase::Running, Phase::Retrying, Phase::Failed, Phase::Ready, Phase::Blocked] {
            let count = (0..tasks).filter(|index| self.phase(*index) == phase).count();
            if count > 0 {
                counts.push((phase, count));
            }
        }
        let mut spans = vec![Span::raw(" ")];
        for (phase, count) in counts {
            let word = match phase {
                Phase::Done => "done",
                Phase::Running => "running",
                Phase::Retrying => "retrying",
                Phase::Failed => "failed",
                Phase::Ready => "ready",
                Phase::Blocked => "blocked",
            };
            spans.push(Span::styled(format!("{} {count} {word}", phase.symbol()), Style::default().fg(t.phase(phase))));
            spans.push(Span::raw("   "));
        }
        row(spans, width, None)
    }

    fn stage_row(&self, number: usize, stage: &[usize], width: usize) -> Line<'static> {
        let t = self.theme;
        let done = self.done_count(stage.iter().copied());
        let running = stage.iter().any(|index| self.plan.tasks[*index].status == "running");
        let complete = done == stage.len();
        let (symbol, style) = if running {
            ('▶', Style::default().fg(t.focus_accent).add_modifier(Modifier::BOLD))
        } else if complete {
            ('✓', Style::default().fg(t.dim))
        } else {
            ('○', Style::default().fg(t.muted))
        };
        let left = format!(" STAGE {number:02} ");
        let right = format!(" {symbol} {done}/{} ", stage.len());
        let fill = width.saturating_sub(left.width() + right.width()).max(1);
        row(vec![
            Span::styled(left, style),
            Span::styled("─".repeat(fill), Style::default().fg(t.separator)),
            Span::styled(right, style),
        ], width, None)
    }

    fn id_width(&self) -> usize {
        self.plan.tasks.iter().map(|task| task.id.width()).max().unwrap_or(2).min(12) + 2
    }

    fn task_row(&self, index: usize, width: usize) -> Line<'static> {
        let t = self.theme;
        let task = &self.plan.tasks[index];
        let phase = self.phase(index);
        let running = phase == Phase::Running;
        let selected = self.selected() == Some(index);
        let rail_style = if running { Style::default().fg(t.running) } else { Style::default().fg(t.dim) };
        let id_w = self.id_width();
        let status = phase.label();
        let avail = width.saturating_sub(2 + 2 + id_w + status.width() + 1).max(4);
        let kind = match task.kind.as_str() {
            "baseline" => " [baseline]",
            "experiment" => " [實驗]",
            "refactor" => " [重構]",
            _ => "",
        };
        let title = truncate(&format!("{}{kind}", task.title), avail);
        let title_style = Style::default()
            .fg(if selected { t.fg } else if phase == Phase::Done { t.muted } else { t.fg })
            .add_modifier(if running || selected { Modifier::BOLD } else { Modifier::empty() });
        let spans = vec![
            Span::styled(if running { "▌ " } else { "  " }, rail_style),
            Span::styled(format!("{} ", phase.symbol()), Style::default().fg(t.phase(phase)).add_modifier(Modifier::BOLD)),
            Span::styled(pad(&task.id, id_w), Style::default().fg(if selected { t.fg } else { t.muted })),
            Span::styled(title, title_style),
        ];
        let bg = if selected { Some(t.focus_bg) } else if running { Some(t.active_bg) } else { None };
        right_aligned(spans, vec![
            Span::styled(status.to_string(), Style::default().fg(t.phase(phase)).add_modifier(Modifier::BOLD)),
            Span::raw(" "),
        ], width, bg)
    }

    // One indented detail line of a task: the running task's rail stays amber all the way down.
    fn detail(&self, running: bool, spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
        let t = self.theme;
        let mut all = vec![
            Span::styled(if running { "▌ " } else { "  " }, if running { Style::default().fg(t.running) } else { Style::default().fg(t.dim) }),
            Span::raw("  "),
        ];
        all.extend(spans);
        row(all, width, None)
    }

    fn section(&self, running: bool, name: &str, width: usize) -> Line<'static> {
        let t = self.theme;
        self.detail(running, vec![Span::styled(name.to_string(), Style::default().fg(t.dim).add_modifier(Modifier::BOLD))], width)
    }

    fn field_line(&self, running: bool, label: &str, value: Vec<Span<'static>>, width: usize) -> Line<'static> {
        let t = self.theme;
        let mut spans = vec![Span::styled(format!("{} ", pad(label, 10)), Style::default().fg(t.dim))];
        spans.extend(value);
        self.detail(running, spans, width)
    }

    fn attempt_rows(&self, running: bool, task: &Task, width: usize, now: u64) -> Vec<Line<'static>> {
        let t = self.theme;
        let attempts = self.attempts_of(&task.id);
        if attempts.is_empty() {
            return Vec::new();
        }
        let mut lines = vec![self.section(running, "ATTEMPTS", width)];
        // Long histories are cut at the top; the newest attempts explain the current state.
        let hidden = attempts.len().saturating_sub(4);
        if hidden > 0 {
            lines.push(self.detail(running, vec![Span::styled(format!("… {hidden} earlier attempt(s)"), Style::default().fg(t.dim))], width));
        }
        let shown = &attempts[hidden..];
        for (k, attempt) in shown.iter().enumerate() {
            let last = k + 1 == shown.len();
            let branch = if last { "└─ " } else { "├─ " };
            let cont = if last { "   " } else { "│  " };
            let live = attempt.ended.is_none();
            let (symbol, label, color) = match attempt.outcome.as_deref() {
                Some("done") => ('✓', "DONE", t.completed),
                Some(_) => ('✕', "FAILED", t.failed),
                None => ('▶', "RUNNING", t.running),
            };
            let emphasis = if live { Modifier::BOLD } else { Modifier::empty() };
            let name_style = Style::default().fg(if live { t.fg } else { t.muted }).add_modifier(emphasis);
            let (time, over) = time_text(attempt, now);
            let mut meta = vec![Span::styled(format!("A{}  {}", attempt.number, attempt.machine), name_style)];
            let mut model = model_label(&attempt.agent, &attempt.model);
            if !attempt.effort.is_empty() {
                model.push_str(&format!(" / {}", attempt.effort));
            }
            if !model.is_empty() {
                model.insert_str(0, " · ");
                model.push_str(" · ");
            }
            model.push_str(&time);
            meta.push(Span::styled(model, Style::default().fg(if live { t.muted } else { t.dim })));
            if over {
                meta.push(Span::styled("  ! OVER BUDGET", Style::default().fg(t.failed).add_modifier(Modifier::BOLD)));
            }
            let mut spans = vec![
                Span::styled(branch, Style::default().fg(t.dim)),
                Span::styled(format!("{symbol} "), Style::default().fg(color).add_modifier(Modifier::BOLD)),
            ];
            spans.extend(meta);
            let outcome = vec![Span::styled(format!("{label} "), Style::default().fg(color).add_modifier(emphasis))];
            lines.push(self.detail(running, {
                let used: usize = spans.iter().map(|s| s.content.width()).sum::<usize>()
                    + outcome.iter().map(|s| s.content.width()).sum::<usize>()
                    + 4;
                let gap = width.saturating_sub(used);
                let mut all = spans;
                all.push(Span::raw(" ".repeat(gap)));
                all.extend(outcome);
                all
            }, width));
            if !attempt.reason.is_empty() && attempt.outcome.is_some() {
                for piece in wrap(&attempt.reason, width.saturating_sub(9)) {
                    lines.push(self.detail(running, vec![
                        Span::styled(cont, Style::default().fg(t.dim)),
                        Span::styled(piece, Style::default().fg(if live { t.muted } else { t.dim })),
                    ], width));
                }
            }
            if !last {
                lines.push(self.detail(running, vec![Span::styled(cont, Style::default().fg(t.dim))], width));
            }
        }
        lines
    }

    fn detail_rows(&self, index: usize, width: usize, now: u64) -> Vec<Line<'static>> {
        let t = self.theme;
        let task = &self.plan.tasks[index];
        let running = self.phase(index) == Phase::Running;
        let mut lines = Vec::new();
        let attempts = self.attempts_of(&task.id);
        let live = attempts.iter().find(|attempt| attempt.ended.is_none()).copied();

        if let Some(attempt) = live {
            let (time, over) = time_text(attempt, now);
            let mut worker = attempt.machine.clone();
            let mut model = model_label(&attempt.agent, &attempt.model);
            if !attempt.effort.is_empty() {
                model.push_str(&format!(" / {}", attempt.effort));
            }
            if !model.is_empty() {
                worker.push_str(&format!(" · {model}"));
            }
            worker.push_str(&format!(" · Attempt {}", attempt.number));
            lines.push(self.detail(running, vec![Span::styled(truncate(&worker, width.saturating_sub(4)), Style::default().fg(t.muted))], width));
            let mut time_spans = vec![
                Span::styled("Time      ", Style::default().fg(t.dim)),
                Span::styled(time, Style::default().fg(if over { t.failed } else { t.fg }).add_modifier(Modifier::BOLD)),
            ];
            if over {
                time_spans.push(Span::styled("  ! OVER BUDGET", Style::default().fg(t.failed).add_modifier(Modifier::BOLD)));
            }
            lines.push(self.detail(running, time_spans, width));
        }
        if task.status == "done" {
            if let Some(score) = self.task_score(&task.id) {
                lines.push(self.detail(running, vec![Span::styled(score, Style::default().fg(t.fg))], width));
            }
            if !task.result.is_empty() {
                lines.push(self.field_line(running, "Result", vec![Span::styled(task.result.clone(), Style::default().fg(t.completed))], width));
            }
        }
        if let Some(candidate) = self.candidate_of(&task.id) {
            lines.extend(self.candidate_rows(running, candidate, width));
        }
        if !attempts.is_empty() {
            lines.extend(self.attempt_rows(running, task, width, now));
        }
        let deps = deps_of(task);
        if !deps.is_empty() {
            lines.push(self.section(running, "DEPENDENCIES", width));
            for id in deps {
                let (symbol, color) = match self.plan.tasks.iter().find(|other| other.id == id) {
                    Some(other) if other.status == "done" => ('✓', t.completed),
                    Some(other) if other.status == "running" => ('▶', t.running),
                    Some(other) if other.status == "failed" => ('✕', t.failed),
                    Some(_) => ('○', t.muted),
                    None => ('?', t.blocked),
                };
                lines.push(self.detail(running, vec![
                    Span::styled(format!("{symbol} "), Style::default().fg(color)),
                    Span::styled(id.to_string(), Style::default().fg(t.fg)),
                ], width));
            }
        }
        if !task.verify.is_empty() {
            lines.push(self.section(running, "VERIFY", width));
            for piece in wrap(&task.verify, width.saturating_sub(6)) {
                lines.push(self.detail(running, vec![Span::styled(piece, Style::default().fg(t.fg))], width));
            }
        }
        for (label, value) in [("NEEDS", &task.needs), ("AGENT", &task.agent)] {
            if !value.is_empty() {
                lines.push(self.field_line(running, label, vec![Span::styled(value.clone(), Style::default().fg(t.muted))], width));
            }
        }
        if !task.description.is_empty() {
            lines.push(self.section(running, "OBJECTIVE", width));
            for piece in wrap(&task.description, width.saturating_sub(6)) {
                lines.push(self.detail(running, vec![Span::styled(piece, Style::default().fg(t.muted))], width));
            }
        }
        if !task.note.is_empty() {
            lines.push(self.section(running, "NOTE", width));
            for piece in wrap(&task.note, width.saturating_sub(6)) {
                lines.push(self.detail(running, vec![Span::styled(piece, Style::default().fg(t.dim))], width));
            }
        }
        lines
    }

    fn candidate_of(&self, id: &str) -> Option<&Candidate> {
        self.runtime.candidates.iter().find(|candidate| candidate.id == id)
    }

    fn task_score(&self, id: &str) -> Option<String> {
        if let Some(&(from, to)) = self.runtime.head_changes.get(id) {
            return Some(match from {
                Some(from) => format!("Integration {from} → {to}"),
                None => format!("Integration {to}"),
            });
        }
        let candidate = self.candidate_of(id)?;
        let score = candidate.score?;
        Some(match candidate.base_score {
            Some(base) => format!("Base {base} → {score}"),
            None => format!("Score {score}"),
        })
    }

    // How a candidate stands: the incumbent, replaced, a valid result that was not selected, kept after a conflict, or
    // waiting to be compared. None of these is a failure; failed attempts show in the attempt timeline instead.
    fn promotion_label(&self, candidate: &Candidate) -> (String, Color) {
        let t = self.theme;
        let incumbent = self.runtime.incumbent.as_deref() == Some(candidate.id.as_str());
        match candidate.promotion.as_str() {
            "promoted" if incumbent => ("★ Incumbent".into(), t.completed),
            "promoted" if !candidate.replaced_by.is_empty() => (format!("Promoted, replaced by {}", candidate.replaced_by), t.muted),
            "promoted" => ("Promoted".into(), t.completed),
            "not-selected" => ("Valid · not selected".into(), t.muted),
            "conflict" => ("Kept · promotion conflict".into(), t.retrying),
            "pending" => ("Valid · awaiting comparison".into(), t.running),
            other => (other.to_string(), t.muted),
        }
    }

    // The candidate section of an expanded experiment: promotion, score against its base and the incumbent, lineage and
    // the worker that produced it.
    fn candidate_rows(&self, running: bool, candidate: &Candidate, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let mut lines = vec![self.section(running, "CANDIDATE", width)];
        let (label, color) = self.promotion_label(candidate);
        let mut status = vec![Span::styled(label, Style::default().fg(color).add_modifier(Modifier::BOLD))];
        if !candidate.evaluation.is_empty() && candidate.evaluation != "valid" {
            status.push(Span::styled(format!("  evaluation {}", candidate.evaluation), Style::default().fg(t.failed)));
        }
        lines.push(self.detail(running, status, width));
        if let Some(score) = candidate.score {
            // Gains are signed so that positive is better, whichever way the metric goes.
            let signed = |gain: f64| format!("{}{:.4}", if gain >= 0.0 { "+" } else { "−" }, gain.abs());
            let shade = |gain: f64| if gain > 0.0 { t.completed } else if gain < 0.0 { t.failed } else { t.muted };
            let mut spans = vec![Span::styled(format!("Score     {score}"), Style::default().fg(t.fg).add_modifier(Modifier::BOLD))];
            if let Some(gain) = candidate.gain {
                spans.push(Span::styled(format!("  {} vs base", signed(gain)), Style::default().fg(shade(gain))));
            }
            if let (Some(head), false) = (self.runtime.head, self.runtime.incumbent.as_deref() == Some(candidate.id.as_str())) {
                let gain = if self.runtime.direction.as_deref() == Some("minimize") { head - score } else { score - head };
                spans.push(Span::styled(format!("  {} vs incumbent", signed(gain)), Style::default().fg(shade(gain))));
            }
            lines.push(self.detail(running, spans, width));
        }
        let from = if candidate.parent.is_empty() { "integration branch".to_string() } else { candidate.parent.clone() };
        let model = model_label(&candidate.agent, &candidate.model);
        let worker = if model.is_empty() { candidate.machine.clone() } else { format!("{} · {model}", candidate.machine) };
        lines.push(self.detail(running, vec![Span::styled(truncate(&format!("From {from} · {worker}"), width.saturating_sub(6)), Style::default().fg(t.muted))], width));
        for piece in wrap(&candidate.reason, width.saturating_sub(6)).into_iter().filter(|piece| !piece.is_empty()) {
            lines.push(self.detail(running, vec![Span::styled(piece, Style::default().fg(t.dim))], width));
        }
        lines
    }

    // What a collapsed task still has to say: a result, why it waits, or how the last attempt ended.
    fn compact_lines(&self, index: usize, width: usize, now: u64) -> Vec<Line<'static>> {
        let t = self.theme;
        let task = &self.plan.tasks[index];
        let running = self.phase(index) == Phase::Running;
        let attempts = self.attempts_of(&task.id);
        let last = attempts.last().copied();
        let mut text = String::new();
        match self.phase(index) {
            Phase::Done => {
                let mut parts = Vec::new();
                let score = self.task_score(&task.id);
                let has_score = score.is_some();
                parts.extend(score);
                if let Some(candidate) = self.candidate_of(&task.id) {
                    let (label, _) = self.promotion_label(candidate);
                    if !label.is_empty() {
                        parts.push(label);
                    }
                } else if !has_score && !task.result.is_empty() {
                    parts.push(format!("Result {}", task.result));
                }
                if let Some(attempt) = last {
                    parts.push(attempt.machine.clone());
                    if let Some(minutes) = elapsed_minutes(attempt, now) {
                        parts.push(format!("{minutes:.0}m"));
                    }
                }
                text = parts.join(" · ");
            }
            Phase::Blocked => {
                text = format!("Waiting for {}", self.unmet_deps(index).join(", "));
            }
            Phase::Running => {
                if let Some(attempt) = last {
                    let (time, _) = time_text(attempt, now);
                    text = format!("{} · Attempt {} · {time}", attempt.machine, attempt.number);
                }
            }
            Phase::Failed | Phase::Retrying => {
                if let Some(attempt) = last.filter(|attempt| !attempt.reason.is_empty()) {
                    text = truncate(attempt.reason.lines().next().unwrap_or(""), width.saturating_sub(8));
                }
            }
            Phase::Ready => {}
        }
        if text.is_empty() {
            return Vec::new();
        }
        let color = match self.phase(index) {
            Phase::Done => t.dim,
            Phase::Failed => t.failed,
            Phase::Retrying => t.retrying,
            Phase::Blocked => t.blocked,
            _ => t.muted,
        };
        vec![self.detail(running, vec![Span::styled("└─ ", Style::default().fg(t.dim)), Span::styled(text, Style::default().fg(color))], width)]
    }

    // The task list as lines, each tagged with the task it belongs to.
    fn task_lines(&self, width: usize, now: u64) -> Vec<(Option<usize>, Line<'static>)> {
        let mut lines = Vec::new();
        if self.plan.tasks.is_empty() {
            let text = if self.missing {
                format!("等待 {} …", self.plan_path.display())
            } else {
                "plan.md 還沒有任務".to_string()
            };
            lines.push((None, row(vec![Span::styled(format!(" {text}"), Style::default().fg(self.theme.dim))], width, None)));
            return lines;
        }
        for (number, stage) in stages_of(&self.plan.tasks).into_iter().enumerate() {
            if number > 0 {
                lines.push((None, Line::raw("")));
            }
            lines.push((None, self.stage_row(number + 1, &stage, width)));
            for index in stage {
                lines.push((Some(index), self.task_row(index, width)));
                if self.expanded(index) {
                    for line in self.detail_rows(index, width, now) {
                        lines.push((Some(index), line));
                    }
                } else {
                    for line in self.compact_lines(index, width, now) {
                        lines.push((Some(index), line));
                    }
                }
            }
        }
        lines
    }

    fn footer(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        if let Some(input) = &self.asking {
            return vec![row(vec![
                Span::styled(" btw> ", Style::default().fg(t.verifying)),
                Span::styled(truncate(input, width.saturating_sub(24)), Style::default().fg(t.fg)),
                Span::styled("▏ Enter 送出 · Esc 取消", Style::default().fg(t.dim)),
            ], width, None)];
        }
        if self.help {
            return HELP.iter().map(|line| row(vec![Span::styled(format!(" {line}"), Style::default().fg(t.muted))], width, None)).collect();
        }
        let event = match &self.last_event {
            Some(event) => vec![
                Span::styled(" Last event  ", Style::default().fg(t.dim)),
                Span::styled(truncate(event, width.saturating_sub(13)), Style::default().fg(t.muted)),
            ],
            None => vec![Span::styled("", Style::default())],
        };
        let keys = match self.message.as_ref().filter(|(_, _, at)| at.elapsed() < Duration::from_secs(12)) {
            Some((text, color, _)) => vec![Span::styled(format!(" {}", truncate(text, width.saturating_sub(1))), Style::default().fg(*color))],
            None => vec![Span::styled(format!(" {}", truncate(KEYS, width.saturating_sub(1))), Style::default().fg(t.dim))],
        };
        vec![row(event, width, None), row(keys, width, None)]
    }

    fn btw_lines(&self, width: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for (question, answer) in &self.btw {
            for (k, piece) in wrap(question, width.saturating_sub(2)).into_iter().enumerate() {
                let mark = if k == 0 { "❯ " } else { "  " };
                lines.push(Line::styled(format!("{mark}{piece}"), Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)));
            }
            match answer {
                None => lines.push(Line::styled("  思考中…", Style::default().fg(Color::DarkGray))),
                Some(text) => {
                    for piece in wrap(text, width.saturating_sub(2)) {
                        lines.push(Line::raw(format!("  {piece}")));
                    }
                }
            }
            lines.push(Line::raw(""));
        }
        lines
    }

    fn copy_selection(&mut self, selection: &clipboard::Selection) {
        let message = clipboard::copy_message(selection.text().as_deref());
        if let Some(review) = &mut self.survey {
            review.say(message);
        } else {
            self.say(message, self.theme.focus_accent);
        }
    }

    fn draw(&mut self, frame: &mut ratatui::Frame) {
        if let Some(review) = &mut self.survey {
            review.draw(frame, self.theme.focus_accent);
        } else {
            self.draw_at(frame, now_ms());
        }
    }

    fn draw_at(&mut self, frame: &mut ratatui::Frame, now: u64) {
        let area = frame.area();
        let width = area.width as usize;
        let header = self.header_lines(width, now);
        let footer = self.footer(width);
        let [top, middle, bottom] = Layout::vertical([
            Constraint::Length(header.len() as u16),
            Constraint::Min(1),
            Constraint::Length(footer.len() as u16),
        ])
        .areas(area);
        frame.render_widget(Paragraph::new(header), top);

        let list = if self.btw_open && !self.btw.is_empty() {
            let [list, panel] = Layout::vertical([Constraint::Min(3), Constraint::Percentage(45)]).areas(middle);
            let block = Block::default()
                .borders(Borders::TOP)
                .title(" btw · b 再問 · PgUp/PgDn 捲動 · x 清除 · Esc 收起 ")
                .border_style(Style::default().fg(self.theme.dim));
            let inner = block.inner(panel);
            let lines = self.btw_lines(inner.width as usize);
            let height = inner.height as usize;
            self.btw_scroll = self.btw_scroll.min(lines.len().saturating_sub(height));
            let end = lines.len() - self.btw_scroll;
            let shown: Vec<Line> = lines[end.saturating_sub(height)..end].to_vec();
            frame.render_widget(Paragraph::new(shown).block(block), panel);
            list
        } else {
            middle
        };

        let tagged = self.task_lines(list.width as usize, now);
        // Bring the selected task's header line on screen after a keyboard move; the mouse wheel scrolls freely.
        if std::mem::take(&mut self.follow) {
            if let Some(at) = self.selected().and_then(|index| tagged.iter().position(|(owner, _)| *owner == Some(index))) {
                let height = list.height as usize;
                if at < self.scroll {
                    self.scroll = at;
                } else if height > 0 && at >= self.scroll + height {
                    self.scroll = at + 1 - height;
                }
            }
        }
        self.scroll = self.scroll.min(tagged.len().saturating_sub(1));
        self.owners = tagged.iter().skip(self.scroll).map(|(owner, _)| *owner).collect();
        self.list_area = list;
        let lines: Vec<Line> = tagged.into_iter().skip(self.scroll).map(|(_, line)| line).collect();
        frame.render_widget(Paragraph::new(lines), list);
        frame.render_widget(Paragraph::new(footer), bottom);
    }

    // Edits plan.md through a draft kept in .pi-supervisor/, so an edit that cannot be applied yet is not lost.
    fn edit_plan(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> io::Result<()> {
        let dir = self.repo().join(".pi-supervisor");
        std::fs::create_dir_all(&dir)?;
        let draft = dir.join("plan.draft.md");
        let base_path = dir.join("plan.draft.base.md");
        if !draft.exists() || !base_path.exists() {
            let current = std::fs::read_to_string(&self.plan_path).unwrap_or_default();
            std::fs::write(&base_path, &current)?;
            std::fs::write(&draft, &current)?;
        }
        let line = self.selected().and_then(|index| self.plan.tasks.get(index)).and_then(|task| {
            let heading = format!("### {} ", task.id);
            std::fs::read_to_string(&draft).ok()?.lines().position(|l| l.starts_with(&heading)).map(|n| n + 1)
        });

        disable_raw_mode()?;
        execute!(terminal.backend_mut(), DisableMouseCapture, LeaveAlternateScreen)?;
        terminal.show_cursor()?;
        let opened = open_editor(&draft, line);
        enable_raw_mode()?;
        execute!(terminal.backend_mut(), EnterAlternateScreen, EnableMouseCapture)?;
        terminal.clear()?;
        if let Err(error) = opened {
            self.say(format!("無法開啟編輯器：{error}"), Color::Red);
            return Ok(());
        }

        let base = std::fs::read_to_string(&base_path)?;
        let edited = std::fs::read_to_string(&draft)?;
        if edited == base {
            let _ = std::fs::remove_file(&draft);
            let _ = std::fs::remove_file(&base_path);
            self.say("沒有變更", Color::DarkGray);
            return Ok(());
        }
        // The Supervisor keeps writing plan.md (statuses, notes); merge its changes since the draft was made.
        let current = std::fs::read_to_string(&self.plan_path).unwrap_or_default();
        let merged = if current == base {
            edited
        } else {
            let out = Command::new("git")
                .args(["merge-file", "-p", "-L", "你的修改", "-L", "編輯前", "-L", "Supervisor 的更新"])
                .arg(&draft).arg(&base_path).arg(&self.plan_path)
                .output()?;
            let merged = String::from_utf8_lossy(&out.stdout).to_string();
            std::fs::write(&draft, &merged)?;
            std::fs::write(&base_path, &current)?;
            match out.status.code() {
                Some(0) => merged,
                Some(n) if (1..=127).contains(&n) => {
                    self.say(format!("你編輯時 Supervisor 也改了 plan.md，有 {n} 處衝突；按 e 解決後存檔"), Color::Red);
                    return Ok(());
                }
                _ => {
                    self.say(format!("合併失敗：{}；按 e 再試", String::from_utf8_lossy(&out.stderr).trim()), Color::Red);
                    return Ok(());
                }
            }
        };
        if let Err(error) = run_text(Command::new("pi-supervisor").arg("plan-check").arg(&draft)) {
            self.say(format!("plan.md 讀不懂，未套用：{} · 按 e 修正", error.trim_start_matches("pi-supervisor: ")), Color::Red);
            return Ok(());
        }
        // Finished and running tasks stay as they are, whatever the edit says.
        let before = parse_plan(&current);
        let after = parse_plan(&merged);
        let frozen: Vec<String> = before.tasks.iter()
            .filter(|old| matches!(old.status.as_str(), "done" | "running"))
            .filter(|old| after.tasks.iter().find(|new| new.id == old.id).map_or(true, |new| editable(new) != editable(old)))
            .map(|old| old.id.clone())
            .collect();
        if std::fs::read_to_string(&self.plan_path).unwrap_or_default() != current {
            self.say("plan.md 剛被 Supervisor 更新；按 e 後直接存檔再套用一次", Color::Yellow);
            return Ok(());
        }
        let staged = self.plan_path.with_extension("md.plan-view");
        std::fs::write(&staged, &merged)?;
        std::fs::rename(&staged, &self.plan_path)?;
        let _ = std::fs::remove_file(&draft);
        let _ = std::fs::remove_file(&base_path);
        self.reload();

        let mut text = match &self.supervisor {
            Some(name) => match run_text(Command::new("hc").arg("send").arg(name).arg(NUDGE)) {
                Ok(_) => "已套用 plan.md，並請 Supervisor 以 plan_read 接手".to_string(),
                Err(error) => format!("已套用 plan.md，但通知 Supervisor 失敗：{error}"),
            },
            None => "已套用 plan.md；Supervisor 下次呼叫工具時會讀到".to_string(),
        };
        let mut color = Color::Green;
        if !frozen.is_empty() {
            text.push_str(&format!(" · {} 已完成或執行中，對它們的修改不會生效", frozen.join("、")));
            color = Color::Yellow;
        }
        self.say(text, color);
        Ok(())
    }

    fn ask(&mut self, question: String) {
        let index = self.btw.len();
        self.btw.push((question.clone(), None));
        self.btw_open = true;
        self.btw_scroll = 0;
        let sender = self.answers.0.clone();
        let repo = self.repo();
        std::thread::spawn(move || {
            let answer = match run_text(Command::new("pi-supervisor").arg("btw").arg(&question).current_dir(repo)) {
                Ok(text) if text.is_empty() => "（沒有回答）".to_string(),
                Ok(text) => text,
                Err(error) => format!("（失敗）{error}"),
            };
            let _ = sender.send((index, answer));
        });
    }

    // The next running task after the selected one, wrapping around: a deterministic jump between concurrent workers.
    fn jump_to_active(&mut self) {
        let running: Vec<usize> = (0..self.plan.tasks.len()).filter(|index| self.plan.tasks[*index].status == "running").collect();
        let candidates = if running.is_empty() {
            (0..self.plan.tasks.len()).filter(|index| self.phase(*index) == Phase::Retrying).collect::<Vec<_>>()
        } else {
            running
        };
        let Some(first) = candidates.first().copied() else {
            self.say("現在沒有執行中的任務", Color::DarkGray);
            return;
        };
        let selected = self.selected();
        let next = candidates.iter().copied().find(|index| Some(*index) > selected).unwrap_or(first);
        self.select(next);
        self.follow = true;
    }
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let mut plan_path = None;
    let mut supervisor = None;
    while let Some(arg) = args.next() {
        if arg == "--supervisor" {
            supervisor = args.next();
        } else {
            plan_path = Some(PathBuf::from(arg));
        }
    }
    let Some(plan_path) = plan_path else {
        eprintln!("usage: plan-view <plan.md> [--supervisor <hc terminal>]");
        std::process::exit(2);
    };
    let mut app = App::new(plan_path, supervisor);
    app.reload();

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;
    let result = run(&mut terminal, &mut app);
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), DisableMouseCapture, LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    result
}

fn run(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, app: &mut App) -> io::Result<()> {
    let mut selection = clipboard::Selection::default();
    loop {
        terminal.draw(|frame| {
            app.draw(frame);
            selection.draw(frame);
        })?;
        if event::poll(Duration::from_millis(250))? {
            let input = match event::read()? {
                Event::Mouse(mouse) => match selection.mouse(mouse) {
                    clipboard::MouseAction::Forward(mouse) => Event::Mouse(mouse),
                    clipboard::MouseAction::Pending => continue,
                    clipboard::MouseAction::CopySelection => {
                        app.copy_selection(&selection);
                        continue;
                    }
                },
                Event::Key(key) if selection.active() && key.kind == KeyEventKind::Press => {
                    selection.clear();
                    if key.code == KeyCode::Esc { continue; }
                    Event::Key(key)
                }
                input => input,
            };
            if let Some(review) = &mut app.survey {
                if matches!(&input, Event::Key(key) if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)) {
                    return Ok(());
                }
                if !review.handle(input, terminal.size()?.width as usize) {
                    app.survey = None;
                }
                continue;
            }
            match input {
                // Typing a side question: every key goes to it.
                Event::Key(key) if key.kind == KeyEventKind::Press && app.asking.is_some() => match key.code {
                    KeyCode::Esc => app.asking = None,
                    KeyCode::Enter => {
                        let question = app.asking.take().unwrap_or_default().trim().to_string();
                        if !question.is_empty() {
                            app.ask(question);
                        }
                    }
                    KeyCode::Backspace => {
                        app.asking.as_mut().map(String::pop);
                    }
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => app.asking = None,
                    KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        app.asking.as_mut().map(|input| input.push(ch));
                    }
                    _ => {}
                },
                Event::Paste(text) if app.asking.is_some() => {
                    app.asking.as_mut().map(|input| input.push_str(&text.replace(['\n', '\r'], " ")));
                }
                Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                    KeyCode::Char('?') => app.help = !app.help,
                    KeyCode::Esc if app.btw_open => app.btw_open = false,
                    KeyCode::Esc if app.help => app.help = false,
                    KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
                    KeyCode::Char('e') => app.edit_plan(terminal)?,
                    KeyCode::Char('b') => app.asking = Some(String::new()),
                    // Answers find their question by position, so nothing is cleared while one is still awaited.
                    KeyCode::Char('x') if app.btw_open => {
                        if app.btw.iter().all(|(_, answer)| answer.is_some()) {
                            app.btw.clear();
                            app.btw_open = false;
                        } else {
                            app.say("還有問題在等回答，稍後再清除", Color::Yellow);
                        }
                    }
                    KeyCode::PageUp => app.btw_scroll += 5,
                    KeyCode::PageDown => app.btw_scroll = app.btw_scroll.saturating_sub(5),
                    KeyCode::Up | KeyCode::Char('k') => {
                        if let Some(index) = app.selected() {
                            app.select(index.saturating_sub(1));
                            app.follow = true;
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if let Some(index) = app.selected() {
                            app.select((index + 1).min(app.plan.tasks.len().saturating_sub(1)));
                            app.follow = true;
                        }
                    }
                    KeyCode::Char('s') => app.review_survey(true),
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        if let Some(index) = app.selected() {
                            if key.code == KeyCode::Enter && app.plan.tasks[index].id == "survey" {
                                app.review_survey(false);
                            } else {
                                app.toggle(index);
                            }
                        }
                    }
                    KeyCode::Char('g') => app.jump_to_active(),
                    KeyCode::Char('a') => {
                        for task in &app.plan.tasks {
                            app.open.insert(task.id.clone(), true);
                        }
                    }
                    KeyCode::Char('c') => app.open.clear(),
                    _ => {}
                },
                Event::Mouse(mouse) => match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        let area = app.list_area;
                        if mouse.row >= area.y && mouse.row < area.y + area.height {
                            let line = (mouse.row - area.y) as usize;
                            if let Some(Some(index)) = app.owners.get(line).copied() {
                                app.toggle(index);
                            }
                        }
                    }
                    MouseEventKind::ScrollDown => app.scroll += 3,
                    MouseEventKind::ScrollUp => app.scroll = app.scroll.saturating_sub(3),
                    _ => {}
                },
                _ => {}
            }
        }
        while let Ok((index, answer)) = app.answers.1.try_recv() {
            if let Some(entry) = app.btw.get_mut(index) {
                entry.1 = Some(answer);
            }
            app.btw_open = true;
            app.btw_scroll = 0;
        }
        if app.loaded.elapsed() >= Duration::from_secs(2) {
            app.reload();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    // The same shape as a real run: one baseline task done (stage 1), an experiment running with one failed attempt
    // behind it (stage 2), and a documentation task behind the same dependency.
    const PLAN: &str = "\
# 計畫

[x] stage-1: T1 建立專案骨架
[ ] stage-2: T2、T3、T4（1/3 完成）

> baseline 0.812 · 最佳 0.834
> 預算：派工 3/40 · Worker 時間 84/480 分

## 目標

把推薦模型換成梯度提升。

## 任務

### T1 — 建立專案骨架

- 狀態：完成
- 難度：medium
- 類型：baseline
- 驗收：`npm test`
- 結果：0.812

初始化 repo、加上 lint 和 test 腳本。

### T2 — 換成梯度提升模型

- 狀態：執行中
- 難度：tough
- 類型：experiment
- 依賴：T1
- 驗收：`npm test`

把現有的線性模型換成 LightGBM，特徵工程沿用舊的管線，跑三次取平均。

### T3 — 補 README

- 狀態：待辦
- 難度：light
- 依賴：T1
- 驗收：`npm run lint:md`

### T4 — 整合測試

- 狀態：待辦
- 難度：medium
- 依賴：T2、T3
- 驗收：`npm run integration`
";

    // Attempt A1 failed 31 minutes into a 60 minute limit; A2 started 23 minutes before `now`.
    const NOW: u64 = 1_800_000_000_000;

    fn state_text() -> String {
        format!(
            r#"{{
  "counters": {{ "dispatches": 3, "replans": 0 }},
  "objective": {{ "metric": "score", "direction": "maximize", "protocol": "v1" }},
  "baseline": {{ "taskId": "T1", "score": 0.812 }},
  "head": {{ "taskId": "T2", "score": 0.834 }},
  "tasks": [
    {{ "id": "T1", "status": "done", "attemptsUsed": 1 }},
    {{ "id": "T2", "status": "running", "attemptsUsed": 2 }},
    {{ "id": "T3", "status": "pending", "attemptsUsed": 0 }},
    {{ "id": "T4", "status": "pending", "attemptsUsed": 0 }}
  ],
  "attempts": [
    {{ "taskId": "T1", "number": 1, "machine": "leon", "agent": "claude", "tier": "medium", "model": "claude-opus-5-5",
       "effort": "medium", "limitMinutes": 30, "startedAt": {}, "endedAt": {}, "outcome": "done" }},
    {{ "taskId": "T2", "number": 1, "machine": "leon", "agent": "claude", "tier": "medium", "model": "claude-opus-5-5",
       "effort": "high", "limitMinutes": 60, "startedAt": {}, "endedAt": {},
       "outcome": "failed", "reason": "verify failed: 2 tests failing" }},
    {{ "taskId": "T2", "number": 2, "machine": "gx10", "agent": "claude", "tier": "tough", "model": "claude-opus-5-5",
       "effort": "max", "limitMinutes": 120, "startedAt": {} }}
  ]
}}"#,
            NOW - 3_600_000,
            NOW - 1_800_000,
            NOW - 6_300_000,
            NOW - 4_440_000,
            NOW - 1_380_000
        )
    }

    fn fixture() -> App {
        let mut app = App::new(PathBuf::from("/tmp/pv-demo/plan.md"), None);
        app.theme = Theme::with_rgb(false);
        app.plan = parse_plan(PLAN);
        app.runtime = parse_state(&state_text(), &app.plan.overview);
        app.missing = false;
        app.last_event = Some("T2 attempt 2 dispatched to gx10".into());
        app.selected_id = app.plan.tasks.first().map(|task| task.id.clone());
        app
    }

    fn render(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw_at(frame, NOW)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol().to_string()).collect::<String>())
            .collect()
    }

    fn rendered(app: &mut App, width: u16, height: u16) -> String {
        render(app, width, height).join("\n")
    }

    #[test]
    fn stages_follow_dependency_depth() {
        let plan = parse_plan(PLAN);
        let stages = stages_of(&plan.tasks);
        assert_eq!(stages.len(), 3);
        assert_eq!(stages[0], vec![0]);
        assert_eq!(stages[1], vec![1, 2]);
        assert_eq!(stages[2], vec![3]);
    }

    #[test]
    fn stages_keep_declared_dependencies_after_bilingual_from_fields() {
        let plan = parse_plan("\
## 任務
### survey — 調研
- 狀態: 完成

### baseline — 建立基線
- 狀態: 完成
- 依賴: survey

### exp-char-word — 字元與詞彙
- 狀態: 完成
- 依賴: baseline

### exp-stack — 比較堆疊
- 狀態: 執行中
- 類型: experiment
- 基於: exp-char-word
- 依賴: exp-char-word
- 難度: medium
- 驗收: `python verify_stack.py`

第一個後續實驗。

### exp-calibrate — 校正
- status: running
- kind: experiment
- from: exp-char-word
- dependsMerged: exp-char-word
- tier: medium
- verify: `python verify_calibrate.py`

### lineage-only — 只標明來源
- from: exp-char-word
- verify: `python verify_lineage.py`
");
        assert_eq!(plan.tasks[3].depends, "exp-char-word");
        assert_eq!(plan.tasks[3].verify, "python verify_stack.py");
        assert_eq!(plan.tasks[3].description, "第一個後續實驗。");
        assert_eq!(plan.tasks[4].merged, "exp-char-word");
        assert_eq!(plan.tasks[4].verify, "python verify_calibrate.py");
        assert_eq!(plan.tasks[5].verify, "python verify_lineage.py");
        assert_eq!(stages_of(&plan.tasks), vec![vec![0, 5], vec![1], vec![2], vec![3, 4]]);
    }

    #[test]
    fn stage_counts_agree_with_task_states() {
        // The engine's own checklist line says "(1/3 完成)" for stage 2; derived counts must match the rows instead.
        let mut app = fixture();
        let stages = stages_of(&app.plan.tasks);
        let stage_row = app.stage_row(2, &stages[1], 80);
        let text: String = stage_row.spans.iter().map(|span| span.content.to_string()).collect();
        assert!(text.contains("0/2"), "{text}");
        assert!(!text.contains("1/2"), "{text}");

        app.plan.tasks[1].status = "done".into();
        let text: String = app.stage_row(2, &stages[1], 80).spans.iter().map(|s| s.content.to_string()).collect();
        assert!(text.contains("1/2"), "{text}");
    }

    #[test]
    fn elapsed_time_is_never_fabricated() {
        let attempt = Attempt { started: NOW + 60_000, ..Default::default() };
        assert_eq!(elapsed_minutes(&attempt, NOW), None, "a start in the future is not a duration");
        let attempt = Attempt { started: 0, ..Default::default() };
        assert_eq!(elapsed_minutes(&attempt, NOW), None, "no start time is no duration");
        let attempt = Attempt { started: NOW, ended: Some(NOW - 1), ..Default::default() };
        assert_eq!(elapsed_minutes(&attempt, NOW), None, "an end before the start is corrupt");
        assert_eq!(time_text(&Attempt { started: NOW, limit: 120.0, ..Default::default() }, NOW).0, "0/120m");
    }

    #[test]
    fn elapsed_time_follows_the_engine_and_keeps_overruns() {
        let running = Attempt { started: NOW - 23 * 60_000, limit: 120.0, ..Default::default() };
        assert_eq!(time_text(&running, NOW), ("23/120m".to_string(), false));
        // Time a machine was out of reach does not count, as in the engine.
        let offline = Attempt { started: NOW - 23 * 60_000, limit: 120.0, offline_ms: 3 * 60_000, ..Default::default() };
        assert_eq!(time_text(&offline, NOW).0, "20/120m");
        // A real overrun is shown, never clamped.
        let over = Attempt { started: NOW - 125 * 60_000, limit: 120.0, ..Default::default() };
        assert_eq!(time_text(&over, NOW), ("125/120m".to_string(), true));
    }

    #[test]
    fn wrapping_and_padding_measure_wide_characters() {
        assert_eq!(truncate("換成梯度提升模型", 8).width(), 7);
        assert!(truncate("換成梯度提升模型", 10).ends_with('…'));
        assert_eq!(pad("T1", 6), "T1    ");
        for piece in wrap("把現有的線性模型換成 LightGBM，特徵工程沿用舊的管線，跑三次取平均。", 20) {
            assert!(piece.width() <= 20, "{piece}");
        }
        assert_eq!(bar(0.33, 10), "███░░░░░░░");
    }

    #[test]
    fn phases_come_from_runtime_state() {
        let app = fixture();
        assert_eq!(app.phase(0), Phase::Done);
        assert_eq!(app.phase(1), Phase::Running);
        assert_eq!(app.phase(2), Phase::Ready, "T3 waits only for a finished dependency");
        assert_eq!(app.phase(3), Phase::Blocked, "T4 waits for T2 and T3");
        // A pending task whose last attempt failed is retrying, not failed: only the task's own state may call it failed.
        let mut retrying = fixture();
        retrying.plan.tasks[2].status = "pending".into();
        retrying.runtime.attempts.push(("T3".into(), Attempt { number: 1, ended: Some(NOW - 60_000), outcome: Some("failed".into()), started: NOW - 120_000, ..Default::default() }));
        assert_eq!(retrying.phase(2), Phase::Retrying);
        // A failed task stays failed even with the same history.
        retrying.plan.tasks[2].status = "failed".into();
        assert_eq!(retrying.phase(2), Phase::Failed);
    }

    #[test]
    fn overview_shows_progress_budget_and_score() {
        let mut app = fixture();
        let text = rendered(&mut app, 100, 46);
        assert!(text.contains("SUPERVISOR"), "{text}");
        assert!(text.contains("● RUNNING"), "{text}");
        assert!(text.contains("Tasks"), "{text}");
        assert!(text.contains("1/4"), "{text}");
        assert!(text.contains("Budget"), "{text}");
        assert!(text.contains("84/480m"), "{text}");
        assert!(text.contains("0.812 → 0.834"), "{text}");
        assert!(text.contains("(+2.71%)"), "{text}");
        assert!(text.contains("STAGE 01"), "{text}");
        assert!(text.contains("STAGE 02"), "{text}");
        assert!(text.contains("RUNNING"), "{text}");
        assert!(text.contains("READY"), "{text}");
        assert!(text.contains("BLOCKED"), "{text}");
        assert!(text.contains("Last event  T2 attempt 2 dispatched to gx10"), "{text}");
    }

    #[test]
    fn running_task_is_expanded_and_completed_is_compact() {
        let mut app = fixture();
        let text = rendered(&mut app, 100, 40);
        assert!(text.contains("ATTEMPTS"), "{text}");
        assert!(text.contains("2 tests failing"), "{text}");
        assert!(text.contains("23/120m"), "{text}");
        // T1 is done and collapsed: one muted summary line, no attempt history.
        let t1 = text.lines().position(|line| line.contains("T1")).expect("T1 row");
        let t1_next = text.lines().nth(t1 + 1).unwrap_or("");
        assert!(t1_next.contains("Result 0.812"), "{t1_next}");
        assert!(!text.contains("A1  leon") || !t1_next.contains("ATTEMPTS"));
    }

    #[test]
    fn no_line_overflows_at_any_width() {
        // Every row the view builds fits its width, so nothing is cut off by the terminal at these sizes.
        for width in [60usize, 80, 100, 120] {
            let app = fixture();
            let mut lines = app.header_lines(width, NOW);
            lines.extend(app.task_lines(width, NOW).into_iter().map(|(_, line)| line));
            lines.extend(app.footer(width));
            for line in lines {
                assert!(line.width() <= width, "{width} columns, line of {}: {line:?}", line.width());
            }
        }
        // And the same on screen: a rendered frame is exactly the terminal width, row by row.
        for width in [60u16, 80, 100, 120] {
            let mut app = fixture();
            for line in render(&mut app, width, 44) {
                assert_eq!(line.chars().count(), width as usize);
            }
        }
    }

    #[test]
    fn narrow_layout_keeps_execution_state() {
        let mut app = fixture();
        let text = rendered(&mut app, 60, 30);
        assert!(text.contains("● RUNNING"), "{text}");
        assert!(text.contains("1/4 done"), "{text}");
        assert!(text.contains("RUNNING"), "{text}");
        assert!(text.contains("T2"), "{text}");
        // Progress bars go first when there is no room; the score stays.
        assert!(!text.contains('░'), "{text}");
        assert!(text.contains("0.812 → 0.834"), "{text}");
    }

    #[test]
    fn selection_spans_the_row_and_keeps_running_state() {
        let mut app = fixture();
        // Select the running task: selection background wins, the amber icon and label stay.
        app.selected_id = Some("T2".into());
        let width = 80u16;
        let mut terminal = Terminal::new(TestBackend::new(width, 30)).unwrap();
        terminal.draw(|frame| app.draw_at(frame, NOW)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let rows: Vec<String> = (0..30)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol().to_string()).collect())
            .collect();
        let at = rows.iter().position(|line| line.contains("▶ T2")).expect("T2 header");
        // The trailing column of a wide glyph is written blank: the glyph itself paints both columns.
        let is_tail = |x: u16| {
            x > 0 && buffer[(x - 1, at as u16)].symbol().chars().next().is_some_and(|ch| ch.width() == Some(2))
        };
        for x in 0..width {
            let cell = &buffer[(x, at as u16)];
            if cell.symbol().is_empty() || is_tail(x) {
                continue;
            }
            assert_eq!(cell.bg, app.theme.focus_bg, "selection background at column {x}");
        }
        // Selection does not hide execution state: the amber icon and label are still on the row.
        let amber = (0..width).any(|x| buffer[(x, at as u16)].fg == app.theme.running);
        assert!(amber, "the RUNNING colour survives selection");
        assert!(rows[at].contains("RUNNING"));
        // An unselected task's row has no background.
        let other = rows.iter().position(|line| line.contains("○ T3")).expect("T3 header");
        assert_ne!(buffer[(1, other as u16)].bg, app.theme.focus_bg);
    }

    #[test]
    fn refresh_keeps_selection_and_expansion() {
        let mut app = fixture();
        // The user collapsed the running task; a refresh must not expand it again.
        app.toggle(1);
        assert!(!app.expanded(1));
        app.selected_id = Some("T3".into());
        app.reload_for_test();
        assert_eq!(app.selected().map(|index| app.plan.tasks[index].id.clone()), Some("T3".into()));
        assert!(!app.expanded(1), "a collapsed section stays collapsed across refreshes");
        assert_eq!(app.compact_lines(1, 80, NOW).len(), 1, "a collapsed running task keeps its worker line");
    }

    #[test]
    fn concurrent_running_tasks_are_shown_and_g_cycles() {
        let mut app = fixture();
        // A second worker on the same stage: T3 also runs, next to T2.
        app.plan.tasks[2].status = "running".into();
        let text = rendered(&mut app, 100, 46);
        let rails = text.lines().filter(|line| line.starts_with('▌')).count();
        assert!(rails >= 4, "both running tasks keep their rail: {text}");
        assert!(text.contains("▶ T2"), "{text}");
        assert!(text.contains("▶ T3"), "{text}");
        assert!(text.contains("2 running"), "{text}");
        // g walks the running tasks in plan order and wraps around.
        app.selected_id = Some("T1".into());
        app.jump_to_active();
        assert_eq!(app.selected_id.as_deref(), Some("T2"));
        app.jump_to_active();
        assert_eq!(app.selected_id.as_deref(), Some("T3"));
        app.jump_to_active();
        assert_eq!(app.selected_id.as_deref(), Some("T2"));
    }

    #[test]
    fn a_worker_time_overrun_is_a_warning_not_a_clamp() {
        let mut app = fixture();
        // 84 worker minutes against a 60 minute budget: the bar is full, the numbers are not clamped.
        app.runtime.budget_total = Some(60.0);
        let text = rendered(&mut app, 100, 46);
        assert!(text.contains("84/60m"), "{text}");
        assert!(text.contains("! OVER BUDGET"), "{text}");
        assert!(!text.contains("84%"), "{text}");
    }

    #[test]
    fn scores_come_from_the_overview_when_state_json_has_none() {
        // The older plan.md shape, with no scores in state.json: a task ID must not be read as a baseline of 1.
        let overview = vec!["> baseline 0.812 · 最佳 0.834".to_string(), "> baseline：T1 已通過驗收（score 0.812）".to_string()];
        let runtime = parse_state(r"{}", &overview);
        assert_eq!(runtime.baseline, Some(0.812));
        assert_eq!(runtime.best, Some(0.834));
        // The current engine shape carries the value next to the task's ID.
        let runtime = parse_state(r"{}", &overview[1..]);
        assert_eq!(runtime.baseline, Some(0.812));
        assert_eq!(runtime.best, None, "no best score is invented");
        // And state.json always wins over the text.
        let runtime = parse_state(r#"{ "baseline": { "score": 0.5 }, "best": { "score": 0.9 } }"#, &overview);
        assert_eq!(runtime.baseline, Some(0.5));
        assert_eq!(runtime.best, Some(0.9));
    }

    #[test]
    fn long_metric_name_stays_legible() {
        let mut app = fixture();
        app.runtime.metric = Some("validation_log_loss".into());
        assert!(rendered(&mut app, 80, 30).contains("validation_log_loss 0.812 → 0.834"));
    }

    #[test]
    fn event_line_comes_from_the_journal() {
        let entry = serde_json::json!({ "type": "settled", "taskId": "T2", "number": 1, "machine": "leon", "outcome": "failed", "reason": "2 tests failing" });
        let dir = std::env::temp_dir().join("plan-view-event-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.jsonl");
        std::fs::write(&path, format!("{}\n{}\n", serde_json::json!({"type": "resumed"}), entry)).unwrap();
        let mut runtime = Runtime::default();
        assert_eq!(read_journal(&path, &mut runtime).unwrap(), "T2 attempt 1 failed on leon: 2 tests failing");
        let mut entry = entry;
        entry.as_object_mut().unwrap().remove("machine");
        std::fs::write(&path, format!("{entry}\n")).unwrap();
        assert_eq!(read_journal(&path, &mut runtime).unwrap(), "T2 attempt 1 failed: 2 tests failing");
        let unknown = dir.join("missing.jsonl");
        assert_eq!(read_journal(&unknown, &mut runtime), None);
    }

    #[test]
    fn journal_scores_follow_promotion_order_and_protocol() {
        let mut app = fixture();
        let dir = std::env::temp_dir().join("plan-view-event-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("scores.jsonl");
        std::fs::write(&path, r#"
{"type":"head","taskId":"baseline","score":0.81,"protocol":"v1"}
{"type":"scored","taskId":"T1","score":0.86,"protocol":"v1","integrated":false}
{"type":"head","taskId":"other","score":0.84,"protocol":"v1"}
{"type":"head","taskId":"T1","score":0.86,"protocol":"v1"}
{"type":"head","taskId":"new-protocol","score":0.72,"protocol":"v2"}
"#).unwrap();
        read_journal(&path, &mut app.runtime);
        assert_eq!(app.task_score("baseline").as_deref(), Some("Integration 0.81"));
        assert_eq!(app.task_score("new-protocol").as_deref(), Some("Integration 0.72"));
        let expected = "Integration 0.84 → 0.86";
        assert!(rendered(&mut app, 60, 40).contains(expected));
        app.toggle(0);
        assert!(rendered(&mut app, 60, 40).contains(expected));
    }

    #[test]
    fn legacy_scores_skip_unmerged_candidates() {
        let runtime = parse_state(r#"{"scores":[
            {"taskId":"baseline","score":0.812,"integrated":true,"protocol":"v1"},
            {"taskId":"candidate","score":0.8,"integrated":false,"protocol":"v1"},
            {"taskId":"T1","score":0.834,"integrated":true,"protocol":"v1"}
        ]}"#, &[]);
        assert_eq!(runtime.head_changes.get("T1"), Some(&(Some(0.812), 0.834)));
        assert!(!runtime.head_changes.contains_key("candidate"));
    }

    impl App {
        // A reload without touching the filesystem: the same files, read again past the fixture paths.
        fn reload_for_test(&mut self) {
            self.plan = parse_plan(PLAN);
            self.runtime = parse_state(&state_text(), &self.plan.overview);
            if let Some(id) = &self.selected_id {
                if !self.plan.tasks.iter().any(|task| &task.id == id) {
                    self.selected_id = self.plan.tasks.first().map(|task| task.id.clone());
                }
            }
        }
    }

    #[test]
    fn candidates_show_promotion_apart_from_failure() {
        let mut app = fixture();
        let state = r#"{"objective": {"metric": "log_loss", "direction": "minimize"}, "head": {"taskId": "T1", "score": 0.2507},
          "candidates": [
            {"id": "T1", "score": 0.2507, "gain": 0.1147, "evaluation": "valid", "promotion": "promoted", "machine": "gx10", "agent": "pi-bolt", "model": "magpie/codex/gpt-6.2-sol"},
            {"id": "T3", "parent": "T1", "score": 0.2948, "baseScore": 0.3654, "gain": 0.0706, "evaluation": "valid", "promotion": "not-selected",
             "promotionReason": "0.2948 does not beat the incumbent 0.2507 (T1)", "machine": "t490-wsl", "agent": "claude"}]}"#;
        app.runtime = parse_state(state, &app.plan.overview);
        for task in app.plan.tasks.iter_mut().filter(|task| task.id == "T3") {
            task.status = "done".into();
        }
        let text = rendered(&mut app, 100, 60);
        let after = |id: &str| {
            let at = text.lines().position(|line| line.contains(&format!(" {id} "))).expect("task row");
            text.lines().nth(at + 1).unwrap_or("").to_string()
        };
        assert!(after("T1").contains("Score 0.2507 · ★ Incumbent"), "{text}");
        assert!(after("T3").contains("Base 0.3654 → 0.2948 · Valid · not selected"), "{text}");
        let index = app.plan.tasks.iter().position(|task| task.id == "T3").unwrap();
        app.toggle(index);
        let text = rendered(&mut app, 100, 60);
        for expected in ["CANDIDATE", "+0.0706 vs base", "−0.0441 vs incumbent", "From T1 · t490-wsl", "does not beat the incumbent"] {
            assert!(text.contains(expected), "{expected} missing:\n{text}");
        }
    }
}
