//! plan-view: a live view of a pi-supervisor plan.md.
//!
//! One line per task. Click a task (or select it and press Enter) to open a tree of its details: dependencies, needs,
//! every attempt from the engine's .pi-supervisor/state.json (machine, agent, model, thinking level, time used, why it
//! failed), the acceptance command, the note and the description. Both files are read again every two seconds; nothing
//! is ever written.
//!
//! usage: plan-view <plan.md>

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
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
use ratatui::widgets::Paragraph;
use ratatui::Terminal;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Default, Clone)]
struct Task {
    id: String,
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
            let title = truncate(&format!("{} — {}", task.id, task.title), width.saturating_sub(22));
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
            if !task.depends.is_empty() {
                branches.push(("依賴".into(), task.depends.clone(), Style::default()));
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
                Style::default().fg(if done { Color::Green } else { Color::Reset }),
            ));
        }
        frame.render_widget(Paragraph::new(header), top);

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

        frame.render_widget(
            Paragraph::new(Line::styled(
                "點任務展開/收合 · ↑↓ 選擇 · Enter 切換 · a 全展開 · c 全收合 · 滾輪捲動 · q 離開",
                Style::default().fg(Color::DarkGray),
            )),
            help,
        );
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
    let Some(plan_path) = std::env::args().nth(1).map(PathBuf::from) else {
        eprintln!("usage: plan-view <plan.md>");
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
                Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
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
        if app.loaded.elapsed() >= Duration::from_secs(2) {
            app.reload();
        }
    }
}
