//! plan-view: a live view of a pi-supervisor plan.md.
//!
//! One line per task. Click a task (or select it and press Enter) to open a tree of its details: dependencies, needs,
//! every attempt from the engine's .pi-supervisor/state.json (machine, agent, model, thinking level, time used, why it
//! failed), the acceptance command, the note and the description. Both files are read again every two seconds.
//!
//! e opens plan.md in $VISUAL/$EDITOR at the selected task. The saved edit is merged with whatever the Supervisor wrote
//! meanwhile, checked with `pi-supervisor plan-check`, written to plan.md, and the Supervisor (the hc terminal named by
//! --supervisor) is told to take it in with plan_read. b asks a side question (`pi-supervisor btw`): a copy of the
//! Supervisor's conversation answers it without interrupting the run.
//!
//! usage: plan-view <plan.md> [--supervisor <hc terminal>]

use std::collections::HashSet;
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

struct Attempt {
    number: u64,
    machine: String,
    agent: String,
    tier: String,
    model: String,
    effort: String,
    limit: f64,
    started: u64,
    ended: Option<u64>,
    outcome: Option<String>,
    reason: String,
}

struct Plan {
    stages: Vec<String>,
    tasks: Vec<Task>,
}

// Field names as the engine writes them in Chinese, and as older plan.md files wrote them in English.
fn field_key(name: &str) -> Option<&'static str> {
    Some(match name {
        "狀態" | "status" => "status",
        "難度" | "tier" => "tier",
        "類型" | "kind" => "kind",
        "結果" | "result" => "result",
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
    let mut stages = Vec::new();
    let mut tasks: Vec<Task> = Vec::new();
    let mut in_tasks = false;
    let mut in_fields = false;
    let mut current: Option<Task> = None;
    for line in text.lines() {
        // Lines about where the project stands (baseline, scores, budgets), shown under the stages.
        if !in_tasks && line.starts_with("> ") {
            stages.push(line.to_string());
            continue;
        }
        if line.starts_with("[x] stage") || line.starts_with("[ ] stage") {
            stages.push(line.to_string());
            continue;
        }
        if let Some(heading) = line.strip_prefix("## ") {
            if let Some(task) = current.take() {
                tasks.push(task);
            }
            in_tasks = matches!(heading.trim(), "任務" | "Tasks");
            continue;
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
    Plan { stages, tasks }
}

fn read_attempts(state: &Path) -> Vec<(String, Attempt)> {
    let Ok(text) = std::fs::read_to_string(state) else { return Vec::new() };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else { return Vec::new() };
    let text_of = |value: &serde_json::Value, key: &str| value.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    json.get("attempts")
        .and_then(|a| a.as_array())
        .map(|list| {
            list.iter()
                .map(|a| {
                    (text_of(a, "taskId"), Attempt {
                        number: a.get("number").and_then(|v| v.as_u64()).unwrap_or(0),
                        machine: text_of(a, "machine"),
                        agent: text_of(a, "agent"),
                        tier: text_of(a, "tier"),
                        model: text_of(a, "model"),
                        effort: text_of(a, "effort"),
                        limit: a.get("limitMinutes").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        started: a.get("startedAt").and_then(|v| v.as_u64()).unwrap_or(0),
                        ended: a.get("endedAt").and_then(|v| v.as_u64()),
                        outcome: a.get("outcome").and_then(|v| v.as_str()).map(str::to_string),
                        reason: text_of(a, "reason"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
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

fn status_style(status: &str) -> (char, &'static str, Color) {
    match status {
        "done" => ('✓', "完成  ", Color::Green),
        "running" => ('▶', "執行中", Color::Yellow),
        "failed" => ('✗', "失敗  ", Color::Red),
        _ => ('·', "待辦  ", Color::DarkGray),
    }
}

fn tier_color(tier: &str) -> Color {
    match tier {
        "lightest" | "light" => Color::Cyan,
        "tough" => Color::Magenta,
        _ => Color::Blue,
    }
}

struct App {
    plan_path: PathBuf,
    state_path: PathBuf,
    plan: Plan,
    attempts: Vec<(String, Attempt)>,
    open: HashSet<String>,
    selected: usize,
    scroll: usize,
    // Set when the selection moved by keyboard: the next draw scrolls it into view.
    follow: bool,
    // For each drawn line of the task list, the task it belongs to.
    owners: Vec<Option<usize>>,
    list_area: Rect,
    loaded: Instant,
    missing: bool,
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
}

const NUDGE: &str = "I edited plan.md by hand. Call plan_read to take in the new plan, then carry on from it: dispatch ready tasks and collect running workers.";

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
    fn reload(&mut self) {
        match std::fs::read_to_string(&self.plan_path) {
            Ok(text) => {
                self.plan = parse_plan(&text);
                self.missing = false;
            }
            Err(_) => self.missing = true,
        }
        self.attempts = read_attempts(&self.state_path);
        self.selected = self.selected.min(self.plan.tasks.len().saturating_sub(1));
        self.loaded = Instant::now();
    }

    fn repo(&self) -> PathBuf {
        self.plan_path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
    }

    fn say(&mut self, text: impl Into<String>, color: Color) {
        self.message = Some((text.into(), color, Instant::now()));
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
        let line = self.plan.tasks.get(self.selected).and_then(|task| {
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

    fn toggle(&mut self, index: usize) {
        if let Some(task) = self.plan.tasks.get(index) {
            if !self.open.remove(&task.id) {
                self.open.insert(task.id.clone());
            }
            self.selected = index;
        }
    }

    // The task list as lines, each tagged with the task it belongs to.
    fn task_lines(&self, width: usize) -> Vec<(Option<usize>, Line<'static>)> {
        let mut lines = Vec::new();
        let dim = Style::default().fg(Color::DarkGray);
        for (index, task) in self.plan.tasks.iter().enumerate() {
            let (mark, name, color) = status_style(&task.status);
            let open = self.open.contains(&task.id);
            let mut header = Style::default();
            if index == self.selected {
                header = header.add_modifier(Modifier::REVERSED);
            }
            let mark_kind = match task.kind.as_str() {
                "baseline" => " [baseline]",
                "experiment" => " [實驗]",
                _ => "",
            };
            let title = truncate(&format!("{}{} — {}", task.id, mark_kind, task.title), width.saturating_sub(22));
            lines.push((Some(index), Line::from(vec![
                Span::styled(if open { "▾ " } else { "▸ " }, dim),
                Span::styled(format!("{mark} "), Style::default().fg(color)),
                Span::styled(format!("{:<8} ", task.tier), Style::default().fg(tier_color(&task.tier))),
                Span::styled(format!("{name}  "), Style::default().fg(color)),
                Span::styled(title, header.add_modifier(Modifier::BOLD)),
            ])));
            if !open {
                continue;
            }

            // The branches of the tree: (label, text, colour of the text).
            let mut branches: Vec<(String, String, Style)> = Vec::new();
            if !task.result.is_empty() {
                branches.push(("結果".into(), task.result.clone(), Style::default().fg(Color::Cyan)));
            }
            if !task.depends.is_empty() {
                branches.push(("依賴".into(), task.depends.clone(), Style::default()));
            }
            if !task.merged.is_empty() {
                branches.push(("需合併".into(), task.merged.clone(), Style::default()));
            }
            if !task.needs.is_empty() {
                branches.push(("需要".into(), task.needs.clone(), Style::default()));
            }
            if !task.agent.is_empty() {
                branches.push(("agent".into(), task.agent.clone(), Style::default()));
            }
            for (_, a) in self.attempts.iter().filter(|(id, _)| id == &task.id) {
                let minutes = (a.ended.unwrap_or_else(now_ms).saturating_sub(a.started)) as f64 / 60_000.0;
                let (mark, color) = match a.outcome.as_deref() {
                    Some("done") => ("✓", Color::Green),
                    Some(_) => ("✗", Color::Red),
                    None => ("▶", Color::Yellow),
                };
                let model = a.model.rsplit('/').next().unwrap_or("");
                let mut text = format!("{mark} {} · {} {}", a.machine, a.agent, model);
                if !a.effort.is_empty() {
                    text.push_str(&format!(" {}", a.effort));
                }
                text.push_str(&format!(" · {} · {:.0}/{:.0} 分", a.tier, minutes, a.limit));
                if !a.reason.is_empty() {
                    text.push_str(&format!("\n{}", a.reason.lines().next().unwrap_or("")));
                }
                branches.push((format!("嘗試 a{}", a.number), text, Style::default().fg(color)));
            }
            branches.push(("驗收".into(), task.verify.clone(), dim));
            if !task.note.is_empty() {
                branches.push(("備註".into(), task.note.clone(), Style::default().fg(Color::Red)));
            }
            if !task.description.is_empty() {
                branches.push(("描述".into(), task.description.clone(), Style::default()));
            }

            let count = branches.len();
            for (n, (label, text, style)) in branches.into_iter().enumerate() {
                let last = n + 1 == count;
                let (branch, rest) = if last { ("  └─ ", "     ") } else { ("  ├─ ", "  │  ") };
                let label_width = label.width() + 2;
                let body_width = width.saturating_sub(5 + label_width);
                let pieces = wrap(&text, body_width);
                for (k, piece) in pieces.into_iter().enumerate() {
                    let prefix = if k == 0 {
                        vec![Span::styled(branch.to_string(), dim), Span::styled(format!("{label}: "), dim)]
                    } else {
                        vec![Span::styled(rest.to_string(), dim), Span::raw(" ".repeat(label_width))]
                    };
                    let mut spans = prefix;
                    spans.push(Span::styled(piece, style));
                    lines.push((Some(index), Line::from(spans)));
                }
            }
        }
        lines
    }

    fn draw(&mut self, frame: &mut ratatui::Frame) {
        let area = frame.area();
        let stage_rows = self.plan.stages.len() as u16;
        let [top, list, help] = Layout::vertical([
            Constraint::Length(1 + stage_rows + 1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(area);

        let clock = chrono_like_now();
        let mut header = vec![Line::from(vec![
            Span::styled(clock, Style::default().fg(Color::DarkGray)),
            Span::raw("  "),
            Span::styled(
                if self.missing { format!("等待 {} …", self.plan_path.display()) } else { self.plan_path.display().to_string() },
                Style::default().fg(Color::DarkGray),
            ),
        ])];
        for stage in &self.plan.stages {
            let done = stage.starts_with("[x]");
            header.push(Line::styled(
                truncate(stage, area.width as usize),
                Style::default().fg(if done { Color::Green } else if stage.starts_with("> ") { Color::Cyan } else { Color::Reset }),
            ));
        }
        frame.render_widget(Paragraph::new(header), top);

        let list = if self.btw_open && !self.btw.is_empty() {
            let [list, panel] = Layout::vertical([Constraint::Min(3), Constraint::Percentage(45)]).areas(list);
            let block = Block::default()
                .borders(Borders::TOP)
                .title(" btw · b 再問 · PgUp/PgDn 捲動 · x 清除 · Esc 收起 ")
                .border_style(Style::default().fg(Color::DarkGray));
            let inner = block.inner(panel);
            let lines = self.btw_lines(inner.width as usize);
            let height = inner.height as usize;
            self.btw_scroll = self.btw_scroll.min(lines.len().saturating_sub(height));
            let end = lines.len() - self.btw_scroll;
            let shown: Vec<Line> = lines[end.saturating_sub(height)..end].to_vec();
            frame.render_widget(Paragraph::new(shown).block(block), panel);
            list
        } else {
            list
        };
        let tagged = self.task_lines(list.width as usize);
        // Bring the selected task's header line on screen after a keyboard move; the mouse wheel scrolls freely.
        if !std::mem::take(&mut self.follow) {
        } else if let Some(at) = tagged.iter().position(|(owner, _)| *owner == Some(self.selected)) {
            let height = list.height as usize;
            if at < self.scroll {
                self.scroll = at;
            } else if height > 0 && at >= self.scroll + height {
                self.scroll = at + 1 - height;
            }
        }
        self.scroll = self.scroll.min(tagged.len().saturating_sub(1));
        self.owners = tagged.iter().skip(self.scroll).map(|(owner, _)| *owner).collect();
        self.list_area = list;
        let lines: Vec<Line> = tagged.into_iter().skip(self.scroll).map(|(_, line)| line).collect();
        frame.render_widget(Paragraph::new(lines), list);

        let bottom = if let Some(input) = &self.asking {
            Line::from(vec![
                Span::styled("btw> ", Style::default().fg(Color::Cyan)),
                Span::raw(format!("{input}█")),
                Span::styled("  Enter 送出 · Esc 取消", Style::default().fg(Color::DarkGray)),
            ])
        } else if let Some((text, color, _)) = self.message.as_ref().filter(|(_, _, at)| at.elapsed() < Duration::from_secs(12)) {
            Line::styled(truncate(text, help.width as usize), Style::default().fg(*color))
        } else {
            Line::styled(
                "點任務展開/收合 · ↑↓ 選擇 · Enter 切換 · a/c 全展開/收合 · e 編輯 plan.md · b 問 Supervisor · q 離開",
                Style::default().fg(Color::DarkGray),
            )
        };
        frame.render_widget(Paragraph::new(bottom), help);
    }
}

// Local time as HH:MM:SS, without a date crate: the C library knows the time zone.
fn chrono_like_now() -> String {
    std::process::Command::new("date")
        .arg("+%H:%M:%S")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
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
    let state_path = plan_path.parent().unwrap_or(Path::new(".")).join(".pi-supervisor").join("state.json");
    let mut app = App {
        plan_path,
        state_path,
        plan: Plan { stages: Vec::new(), tasks: Vec::new() },
        attempts: Vec::new(),
        open: HashSet::new(),
        selected: 0,
        scroll: 0,
        follow: false,
        owners: Vec::new(),
        list_area: Rect::default(),
        loaded: Instant::now(),
        missing: true,
        supervisor,
        asking: None,
        btw: Vec::new(),
        btw_open: false,
        btw_scroll: 0,
        answers: mpsc::channel(),
        message: None,
    };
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
    loop {
        terminal.draw(|frame| app.draw(frame))?;
        if event::poll(Duration::from_millis(250))? {
            match event::read()? {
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
                    KeyCode::Esc if app.btw_open => app.btw_open = false,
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
                        app.selected = app.selected.saturating_sub(1);
                        app.follow = true;
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        app.selected = (app.selected + 1).min(app.plan.tasks.len().saturating_sub(1));
                        app.follow = true;
                    }
                    KeyCode::Enter | KeyCode::Char(' ') => app.toggle(app.selected),
                    KeyCode::Char('a') => app.open = app.plan.tasks.iter().map(|t| t.id.clone()).collect(),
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
