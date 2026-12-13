mod markdown;

use self::markdown::Kind;
use super::{truncate, wrap};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::Line,
    widgets::Paragraph,
    Frame,
};
use std::{
    collections::BTreeMap,
    path::Path,
    process::{Command, Stdio},
};
use unicode_width::UnicodeWidthStr;

const REF: &str = "refs/heads/psv/integration";
const REPORT: &str = "research/survey.md";
const MISSING: &str = "未提供";
const TABS: [&str; 5] = [
    "0 全文",
    "1 Evidence",
    "2 Verification",
    "3 Comparison",
    "4 計畫引用",
];
const SECTIONS: [&str; 3] = ["Evidence", "Verification", "Comparison"];

#[derive(Debug)]
enum Version {
    Missing,
    Error(String),
    Merged(String, String),
}

fn git(repo: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_NAMESPACE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .args(["--no-replace-objects", "-C"])
        .arg(repo)
        .args(args)
        .output()
}

fn load(repo: &Path) -> Version {
    let read = || -> Result<Option<(String, String)>, String> {
        let run = |args: &[&str]| git(repo, args).map_err(|err| err.to_string());
        let checked = |out: std::process::Output| {
            if out.status.success() {
                Ok(out.stdout)
            } else {
                Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
            }
        };
        let prefix = checked(run(&["rev-parse", "--show-prefix"])?)?;
        // Git searches parent directories by default. A plan in a subdirectory may belong to a different run.
        if !String::from_utf8_lossy(&prefix)
            .trim_end_matches(['\r', '\n'])
            .is_empty()
        {
            return Err("plan.md 所在目錄須是該次執行的 Git checkout 根目錄".into());
        }
        let exists = run(&["show-ref", "--verify", "--quiet", REF])?;
        if exists.status.code() == Some(1) {
            return Ok(None);
        }
        checked(exists)?;
        let commit = String::from_utf8(checked(run(&[
            "rev-parse",
            "--verify",
            &format!("{REF}^{{commit}}"),
        ])?)?)
        .map_err(|err| err.to_string())?;
        let commit = commit.trim();
        let entry = checked(run(&["ls-tree", "-z", commit, "--", REPORT])?)?;
        if entry.is_empty() {
            return Ok(None);
        }
        if !entry.starts_with(b"100644 blob ") && !entry.starts_with(b"100755 blob ") {
            return Err("整合版本的 survey.md 須是一般檔案".into());
        }
        let bytes = checked(run(&["cat-file", "blob", &format!("{commit}:{REPORT}")])?)?;
        let text = String::from_utf8(bytes).map_err(|err| err.to_string())?;
        Ok(Some((commit.to_owned(), safe(&text))))
    };
    match read() {
        Ok(Some((commit, text))) => Version::Merged(commit, text),
        Ok(None) => Version::Missing,
        Err(error) => Version::Error(safe(&error)),
    }
}

// Make controls visible in the raw view too, including escape, C1 controls and bidi overrides.
fn safe(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .map(|ch| match ch {
            '\n' => "\n".into(),
            '\t' => "    ".into(),
            ch if ch.is_control()
                || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') =>
            {
                format!("\\u{{{:04x}}}", ch as u32)
            }
            ch => ch.to_string(),
        })
        .collect()
}

fn id_token(token: &str) -> bool {
    token.len() <= 40
        && token.starts_with(|ch: char| ch.is_ascii_uppercase())
        && token
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && token.bytes().any(|b| b.is_ascii_digit())
}

fn ids(text: &str) -> impl Iterator<Item = &str> {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'))
        .filter(|token| id_token(token))
}

fn finding_title(text: &str) -> Option<(&str, &str)> {
    let text = text.trim().trim_start_matches(['[', '`', '*']);
    let text = text
        .strip_prefix("Finding ID ")
        .or_else(|| text.strip_prefix("Finding "))
        .unwrap_or(text);
    let end = text
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'))
        .unwrap_or(text.len());
    let (id, title) = text.split_at(end);
    id_token(id).then_some((
        id,
        title.trim_start_matches(|ch: char| ch.is_whitespace() || "]`*.:：—–".contains(ch)),
    ))
}

#[derive(Default, Debug)]
struct Finding {
    title: String,
    lines: Vec<String>,
}

#[derive(Default)]
struct Report {
    raw: String,
    sections: [Vec<String>; 3],
    findings: BTreeMap<String, Finding>,
    grades: BTreeMap<String, String>,
}

fn cells(line: &str) -> Vec<&str> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .collect()
}

impl Report {
    fn parse(raw: String) -> Self {
        let mut report = Self::default();
        let mut section = None;
        let mut heading_id: Option<String> = None;
        let mut table_header = Vec::new();
        let mut fenced = None;
        for line in raw.lines() {
            let trimmed = line.trim_start();
            let fence = ["```", "~~~"]
                .into_iter()
                .find(|mark| trimmed.starts_with(mark));
            let heading = (fenced.is_none() && fence.is_none())
                .then(|| trimmed.split_once(' '))
                .flatten()
                .filter(|(hashes, _)| !hashes.is_empty() && hashes.bytes().all(|b| b == b'#'));
            if let Some(("##", title)) = heading {
                let title = title.trim();
                let name = if title.ends_with([')', '）']) {
                    title
                        .split_once(['(', '（'])
                        .map_or(title, |(name, _)| name.trim_end())
                } else {
                    title
                };
                section = SECTIONS
                    .iter()
                    .position(|section| name.eq_ignore_ascii_case(section));
            }
            if let Some(idx) = section {
                report.sections[idx].push(line.to_owned());
            }
            if let Some((_, title)) = heading {
                heading_id = finding_title(title).map(|(id, title)| {
                    let finding = report.findings.entry(id.into()).or_default();
                    if finding.title.is_empty() {
                        finding.title = title.into();
                    }
                    id.to_owned()
                });
            }
            if fenced.is_none() {
                if let Some((grade, meaning)) = trimmed
                    .strip_prefix("- **")
                    .and_then(|line| line.split_once("**"))
                {
                    let meaning = meaning.trim_start();
                    if grade.len() == 1 && grade.bytes().all(|c| c.is_ascii_uppercase()) {
                        if let Some(meaning) = meaning.strip_prefix([':', '：']) {
                            report.grades.insert(grade.into(), meaning.trim().into());
                        }
                    }
                }
            }
            if let Some(id) = &heading_id {
                report.findings.get_mut(id).unwrap().lines.push(line.into());
            }
            if let Some(mark) = fence {
                if fenced == Some(mark) {
                    fenced = None;
                } else if fenced.is_none() {
                    fenced = Some(mark);
                }
            }
            if fenced.is_some() || !trimmed.starts_with('|') {
                table_header.clear();
                continue;
            }
            let values = cells(line);
            let Some(first) = values.first() else {
                continue;
            };
            if let Some((id, title)) = finding_title(first) {
                let finding = report.findings.entry(id.into()).or_default();
                if finding.title.is_empty() {
                    finding.title = title.into();
                }
                if heading_id.as_deref() != Some(id) {
                    // Keep the report's column labels alongside references even when the table wraps.
                    for (key, value) in table_header.iter().zip(&values).skip(1) {
                        finding.lines.push(format!("{key}：{value}"));
                    }
                    if table_header.is_empty() {
                        finding.lines.push(line.into());
                    }
                }
            } else if !first.trim_matches(['-', ':']).is_empty() {
                table_header = values;
            }
        }
        report.raw = raw;
        report
    }

    fn references(&self, text: &str) -> Vec<String> {
        let mut found = Vec::new();
        for id in ids(text) {
            if self.findings.contains_key(id) && !found.iter().any(|other| other == id) {
                found.push(id.into());
            }
        }
        found
    }
}

fn field(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line
        .trim()
        .trim_start_matches(['-', '*', ' '])
        .split_once([':', '：'])?;
    Some((
        key.trim().trim_matches('*').trim(),
        value.trim().trim_matches('*').trim(),
    ))
}

fn urls(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    for line in text.lines() {
        collect_urls(line, &mut result);
    }
    result
}

fn collect_urls(line: &str, result: &mut Vec<String>) {
    let source_value = field(line).and_then(|(key, value)| {
        let is_source = FIELDS[0]
            .1
            .iter()
            .any(|alias| key.eq_ignore_ascii_case(alias))
            || ["URL", "DOI", "URL/DOI"]
                .iter()
                .any(|alias| key.eq_ignore_ascii_case(alias));
        is_source.then_some(value)
    });
    let mut words = source_value
        .unwrap_or(line)
        .split(|c: char| c.is_whitespace() || "<>\"'`[]|，。；、（）「」".contains(c))
        .filter(|word| !word.is_empty())
        .peekable();
    while let Some(word) = words.next() {
        let joined;
        let word = if matches!(word.to_ascii_lowercase().as_str(), "doi:" | "arxiv:")
            && words.peek().is_some()
        {
            joined = format!("{word}{}", words.next().unwrap());
            &joined
        } else {
            word
        };
        let url = if let Some(i) = word.find("https://").or_else(|| word.find("http://")) {
            let before = &word[..i];
            if !before.chars().all(|c| "(*".contains(c)) {
                continue;
            }
            let mut url = word[i..].trim_end_matches(['.', ',', ';', '*']);
            while url.ends_with(')') && url.matches(')').count() > url.matches('(').count() {
                url = url.trim_end_matches(')');
            }
            let authority = url
                .split_once("://")
                .unwrap()
                .1
                .split(['/', '?', '#'])
                .next()
                .unwrap_or_default();
            if authority.is_empty()
                || authority.contains(['@', '\\'])
                || url.contains(['\\', '\u{1b}'])
            {
                continue;
            }
            url.to_owned()
        } else if let Some(doi) = word
            .trim_start_matches(['(', '*'])
            .strip_prefix("doi:")
            .or_else(|| word.strip_prefix("DOI:"))
            .or_else(|| {
                source_value
                    .is_some()
                    .then(|| word.trim_start_matches(['(', '*']))
            })
            .filter(|word| word.starts_with("10."))
        {
            let doi = doi.trim_end_matches([')', '.', ',', ';', '*']);
            let Some((prefix, suffix)) = doi[3..].split_once('/') else {
                continue;
            };
            if !prefix
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                || suffix.is_empty()
                || !suffix.bytes().all(|b| b.is_ascii_graphic())
                || doi.contains(['\\', '?', '#'])
            {
                continue;
            }
            format!("https://doi.org/{doi}")
        } else if let Some(id) = word
            .trim_start_matches(['(', '*'])
            .strip_prefix("arXiv:")
            .or_else(|| word.strip_prefix("arxiv:"))
        {
            let id = id.trim_end_matches([')', '.', ',', ';', '*']);
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-/".contains(&b))
                || !id.bytes().any(|b| b.is_ascii_digit())
            {
                continue;
            }
            format!("https://arxiv.org/abs/{id}")
        } else {
            continue;
        };
        if !result.contains(&url) {
            result.push(url);
        }
    }
}

const FIELDS: [(&str, &[&str]); 4] = [
    (
        "來源／索引／刊物",
        &[
            "source",
            "sources",
            "index",
            "venue",
            "來源",
            "來源索引",
            "刊物",
            "識別與版本",
        ],
    ),
    (
        "查閱日期",
        &[
            "accessed",
            "access date",
            "date accessed",
            "查閱日期",
            "查閱時間",
            "存取日期",
        ],
    ),
    (
        "章節／頁／表／行",
        &[
            "location", "locator", "section", "page", "lines", "位置", "章節", "頁碼", "行號",
        ],
    ),
    (
        "證據類型（報告自述）",
        &[
            "evidence type",
            "checked via",
            "verification method",
            "證據類型",
            "查證方式",
            "查核方式",
        ],
    ),
];

impl Finding {
    fn metadata(&self, grades: &BTreeMap<String, String>) -> Vec<String> {
        let mut output = Vec::new();
        for (label, aliases) in FIELDS {
            let mut values: Vec<_> = self
                .lines
                .iter()
                .filter_map(|line| {
                    let (key, value) = field(line)?;
                    (!value.is_empty()
                        && aliases.iter().any(|alias| key.eq_ignore_ascii_case(alias)))
                    .then_some(value)
                })
                .collect();
            if values.is_empty() && label == "章節／頁／表／行" {
                values.extend(
                    self.lines
                        .iter()
                        .filter(|line| {
                            ["§", "Table ", "#L", "頁碼", "行號"]
                                .iter()
                                .any(|mark| line.contains(mark))
                        })
                        .map(String::as_str)
                        .take(1),
                );
            }
            if values.is_empty() && label.starts_with("證據類型") {
                if let Some(grade) = self
                    .title
                    .split_once("等級 ")
                    .and_then(|(_, rest)| rest.get(..1))
                {
                    values.push(
                        grades
                            .get(grade)
                            .map_or(self.title.as_str(), String::as_str),
                    );
                }
            }
            output.push(format!(
                "{label}　{}",
                if values.is_empty() {
                    MISSING.into()
                } else {
                    values.join(" · ")
                }
            ));
        }
        output
    }
}

#[derive(Clone)]
enum View {
    Tab(usize),
    Raw,
    Finding(String),
    Choices(Vec<Row>),
}

#[derive(Clone)]
enum Action {
    Finding(String),
    References(Vec<String>),
    Link(String),
}

#[derive(Clone)]
struct Row {
    text: String,
    source: Option<String>,
    kind: Kind,
    action: Option<Action>,
}

struct VisualLine {
    item: usize,
    text: String,
    first: bool,
    spacer: bool,
}

impl Row {
    fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            source: None,
            kind: Kind::Text,
            action: None,
        }
    }

    fn heading(text: impl Into<String>) -> Self {
        Self {
            kind: Kind::Heading,
            ..Self::text(text)
        }
    }

    fn source(&self) -> &str {
        self.source.as_deref().unwrap_or(&self.text)
    }
}

pub(super) struct Review {
    repo: std::path::PathBuf,
    version: Version,
    report: Report,
    context: Vec<String>,
    view: View,
    history: Vec<(View, usize, usize)>,
    items: Vec<Row>,
    cursor: usize,
    scroll: usize,
    height: usize,
    body: Rect,
    find: Option<String>,
    message: String,
}

impl Review {
    pub(super) fn open(repo: &Path, context: Vec<String>, from_task: bool) -> Self {
        let version = load(repo);
        let report = match &version {
            Version::Merged(_, text) => Report::parse(text.clone()),
            _ => Report::default(),
        };
        let tab = if from_task {
            4
        } else if report.sections[0].is_empty() {
            0
        } else {
            1
        };
        let mut review = Self {
            repo: repo.to_path_buf(),
            version,
            report,
            context: context.into_iter().map(|text| safe(&text)).collect(),
            view: View::Tab(tab),
            history: Vec::new(),
            items: Vec::new(),
            cursor: 0,
            scroll: 0,
            height: 1,
            body: Rect::default(),
            find: None,
            message: String::new(),
        };
        review.items = review.rows();
        review
    }

    fn reference_action(&self, text: &str) -> Option<Action> {
        let refs = self.report.references(text);
        match refs.as_slice() {
            [] => None,
            [id] => Some(Action::Finding(id.clone())),
            _ => Some(Action::References(refs)),
        }
    }

    fn markdown_rows(&self, text: &str) -> Vec<Row> {
        markdown::blocks(text)
            .into_iter()
            .map(|block| {
                let text = safe(&block.text);
                let action = (block.kind != Kind::Code)
                    .then(|| self.reference_action(&text))
                    .flatten();
                Row {
                    text,
                    source: Some(block.source.to_owned()),
                    kind: block.kind,
                    action,
                }
            })
            .collect()
    }

    fn rows(&self) -> Vec<Row> {
        match &self.view {
            View::Tab(0) => self.markdown_rows(&self.report.raw),
            View::Raw => self
                .report
                .raw
                .split_inclusive("\n\n")
                .map(|text| Row::text(text.strip_suffix('\n').unwrap_or(text)))
                .collect(),
            View::Tab(tab @ 1..=3) => {
                let section = &self.report.sections[tab - 1];
                if section.is_empty() {
                    return vec![Row::text("此段落未提供 · 0 閱讀全文 · r 閱讀原文")];
                }
                self.markdown_rows(&section.join("\n"))
            }
            View::Tab(4) => self
                .context
                .iter()
                .flat_map(|block| {
                    let refs = self.report.references(block);
                    let mut rows = vec![Row::text(if refs.is_empty() {
                        "可連結的 finding 引用　未提供（請核對下方原文）".into()
                    } else {
                        format!("可連結的 finding 引用　{}", refs.join("、"))
                    })];
                    rows.extend(refs.iter().map(|id| self.finding_link(id)));
                    rows.extend(self.markdown_rows(block));
                    rows.push(Row::text(""));
                    rows
                })
                .collect(),
            View::Finding(id) => {
                let finding = &self.report.findings[id];
                let mut rows = vec![Row::heading(format!(
                    "{id}  {}",
                    if finding.title.is_empty() {
                        MISSING
                    } else {
                        &finding.title
                    }
                ))];
                rows.extend(
                    finding
                        .metadata(&self.report.grades)
                        .into_iter()
                        .map(Row::text),
                );
                let links = urls(&finding.lines.join("\n"));
                if links.is_empty() {
                    rows.push(Row::text("來源連結／識別碼　未提供"));
                }
                rows.extend(links.into_iter().map(|link| Row {
                    action: Some(Action::Link(link.clone())),
                    ..Row::text(format!("來源　{link}"))
                }));
                let mut content = self.markdown_rows(&finding.lines.join("\n"));
                if content.first().is_some_and(|row| row.kind == Kind::Heading) {
                    content.remove(0);
                }
                rows.extend(content);
                rows
            }
            View::Choices(rows) => rows.clone(),
            _ => Vec::new(),
        }
    }

    fn finding_link(&self, id: &str) -> Row {
        Row {
            action: Some(Action::Finding(id.to_owned())),
            ..Row::text(format!("↳ {id}  {}", self.report.findings[id].title))
        }
    }

    fn wrapped(&self, width: usize) -> Vec<VisualLine> {
        let mut lines = Vec::new();
        for (item, row) in self.items.iter().enumerate() {
            if item > 0 && matches!(row.kind, Kind::Heading | Kind::Table) {
                lines.push(VisualLine {
                    item,
                    text: String::new(),
                    first: false,
                    spacer: true,
                });
            }
            for (index, text) in wrap(&row.text, width.saturating_sub(2))
                .into_iter()
                .enumerate()
            {
                lines.push(VisualLine {
                    item,
                    text,
                    first: index == 0,
                    spacer: false,
                });
            }
        }
        lines
    }

    fn select_item(&mut self, target: usize, width: usize) {
        self.cursor = target.min(self.items.len().saturating_sub(1));
        if let Some(top) = self
            .wrapped(width)
            .iter()
            .position(|line| line.item == self.cursor && line.first)
        {
            if top < self.scroll || top >= self.scroll + self.height {
                self.scroll = top;
            }
        }
    }

    fn page(&mut self, offset: isize, width: usize) {
        let lines = self.wrapped(width);
        self.scroll = self
            .scroll
            .saturating_add_signed(offset)
            .min(lines.len().saturating_sub(self.height));
        if let Some(line) = lines.get(self.scroll) {
            self.cursor = line.item;
        }
    }

    fn goto(&mut self, view: View) {
        self.history
            .push((self.view.clone(), self.cursor, self.scroll));
        self.view = view;
        self.items = self.rows();
        self.cursor = 0;
        self.scroll = 0;
        self.message.clear();
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, accent: Color) {
        let area = frame.area();
        let width = area.width as usize;
        let [top, body, bottom] = Layout::vertical([
            Constraint::Length(4),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .areas(area);
        let status = match &self.version {
            Version::Missing => "未產出".into(),
            Version::Error(error) => format!("無法讀取 · {error}"),
            Version::Merged(commit, _) => {
                format!("已合併可審查 · {}", &commit[..commit.len().min(12)])
            }
        };
        let tabs = TABS
            .iter()
            .enumerate()
            .map(|(idx, name)| {
                if matches!(self.view, View::Tab(tab) if tab == idx) {
                    format!("[{name}]")
                } else {
                    name.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("  ");
        let heading = [
            format!(" 調研／來源 · {status}"),
            format!(" psv/integration:{REPORT} · {}", self.repo.display()),
            format!(" {tabs}"),
            " 證據類型依報告記載 · 待人工查證".into(),
        ];
        frame.render_widget(
            Paragraph::new(
                heading
                    .into_iter()
                    .enumerate()
                    .map(|(idx, text)| {
                        Line::styled(
                            truncate(&safe(&text), width),
                            if idx == 0 {
                                Style::default().fg(accent).add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                            },
                        )
                    })
                    .collect::<Vec<_>>(),
            ),
            top,
        );
        let resized = body.width != self.body.width || body.height != self.body.height;
        self.body = body;
        self.height = (body.height as usize).max(1);
        if resized {
            self.select_item(self.cursor, width);
        }
        let lines = self.wrapped(width);
        self.scroll = self.scroll.min(lines.len().saturating_sub(self.height));
        frame.render_widget(
            Paragraph::new(
                lines
                    .iter()
                    .enumerate()
                    .skip(self.scroll)
                    .take(self.height)
                    .map(|(idx, line)| {
                        if line.spacer {
                            return Line::raw("");
                        }
                        let item = &self.items[line.item];
                        let selected = line.item == self.cursor;
                        let marker = if selected && (line.first || idx == self.scroll) {
                            "› "
                        } else if selected || item.kind == Kind::Quote {
                            "│ "
                        } else {
                            "  "
                        };
                        let mut style = match item.kind {
                            Kind::Heading => {
                                Style::default().fg(accent).add_modifier(Modifier::BOLD)
                            }
                            Kind::Code => Style::default().fg(Color::Cyan),
                            Kind::Table if line.first => {
                                Style::default().add_modifier(Modifier::BOLD)
                            }
                            _ => Style::default(),
                        };
                        if matches!(item.action, Some(Action::Link(_))) {
                            style = style.fg(accent).add_modifier(Modifier::UNDERLINED);
                        } else if selected && line.first {
                            style = style.fg(accent);
                        }
                        Line::styled(truncate(&format!("{marker}{}", line.text), width), style)
                    })
                    .collect::<Vec<_>>(),
            ),
            body,
        );
        let hint = if let Some(query) = &self.find {
            format!(" Finding ID › {query}")
        } else {
            format!(" {}", self.message)
        };
        let keys = " 拖曳放開複製 · j/k 項目 · PgUp/PgDn 捲動 · Enter 開啟 · l 來源 · f 找 ID · r 原文 · Esc 返回";
        frame.render_widget(
            Paragraph::new(vec![
                Line::raw(truncate(&hint, width)),
                Line::raw(truncate(keys, width)),
            ]),
            bottom,
        );
    }

    pub(super) fn handle(&mut self, event: Event, width: usize) -> bool {
        self.handle_with_opener(event, width, open_source)
    }

    pub(super) fn say(&mut self, message: String) {
        self.message = message;
    }

    fn handle_with_opener(
        &mut self,
        event: Event,
        width: usize,
        open: impl FnOnce(&str) -> std::io::Result<()>,
    ) -> bool {
        let key = match event {
            Event::Mouse(mouse)
                if mouse.kind == MouseEventKind::Down(MouseButton::Left) && self.find.is_none() =>
            {
                let body = self.body;
                if mouse.row < body.y
                    || mouse.row >= body.bottom()
                    || mouse.column < body.x
                    || mouse.column >= body.right()
                {
                    return true;
                }
                let index = self.scroll + (mouse.row - body.y) as usize;
                let lines = self.wrapped(width);
                let Some(line) = lines.get(index) else {
                    return true;
                };
                if line.spacer
                    || !matches!(self.items[line.item].action, Some(Action::Link(_)))
                    || ((mouse.column - body.x) as usize) >= line.text.width() + 2
                {
                    return true;
                }
                self.cursor = line.item;
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            }
            Event::Mouse(mouse) if mouse.kind == MouseEventKind::ScrollUp => {
                self.page(-3, width);
                return true;
            }
            Event::Mouse(mouse) if mouse.kind == MouseEventKind::ScrollDown => {
                self.page(3, width);
                return true;
            }
            Event::Key(key) if key.kind == KeyEventKind::Press => key,
            _ => return true,
        };
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        if let Some(query) = &mut self.find {
            match key.code {
                KeyCode::Esc => self.find = None,
                KeyCode::Enter => {
                    let id = query.trim().to_ascii_uppercase();
                    self.find = None;
                    if self.report.findings.contains_key(&id) {
                        self.goto(View::Finding(id));
                    } else {
                        self.message = format!("找不到 finding {id} · r 閱讀原文");
                    }
                }
                KeyCode::Backspace => {
                    query.pop();
                }
                KeyCode::Char(ch) if ch.is_ascii_alphanumeric() || "-_".contains(ch) => {
                    if query.len() < 40 {
                        query.push(ch);
                    }
                }
                _ => {}
            }
            return true;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                let Some((view, cursor, scroll)) = self.history.pop() else {
                    return false;
                };
                self.view = view;
                self.items = self.rows();
                self.cursor = cursor;
                self.scroll = scroll;
                self.message.clear();
            }
            KeyCode::Char(ch @ '0'..='4') => {
                self.history.clear();
                self.view = View::Tab((ch as u8 - b'0') as usize);
                self.items = self.rows();
                self.cursor = 0;
                self.scroll = 0;
                self.message.clear();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.select_item(self.cursor.saturating_sub(1), width)
            }
            KeyCode::Down | KeyCode::Char('j') => self.select_item(self.cursor + 1, width),
            KeyCode::PageUp => self.page(-(self.height as isize), width),
            KeyCode::PageDown => self.page(self.height as isize, width),
            KeyCode::Home => self.select_item(0, width),
            KeyCode::End => self.select_item(self.items.len().saturating_sub(1), width),
            KeyCode::Char('r') if !matches!(self.view, View::Raw) => self.goto(View::Raw),
            KeyCode::Char('f') => self.find = Some(String::new()),
            KeyCode::Enter | KeyCode::Char('l') => {
                let item = self.items.get(self.cursor);
                match (key.code, item.and_then(|row| row.action.as_ref())) {
                    (KeyCode::Enter, Some(Action::Finding(id))) if !matches!(&self.view, View::Finding(current) if current == id) => {
                        self.goto(View::Finding(id.clone()))
                    }
                    (KeyCode::Enter, Some(Action::References(ids))) => {
                        self.goto(View::Choices(
                            ids.iter().map(|id| self.finding_link(id)).collect(),
                        ));
                    }
                    (KeyCode::Enter, Some(Action::Link(url))) => {
                        self.message = match open(url) {
                            Ok(()) => "已交給瀏覽器開啟來源".into(),
                            Err(err) => format!("無法開啟來源 · {err}"),
                        }
                    }
                    (KeyCode::Char('l'), _) if !matches!(self.view, View::Choices(_)) => {
                        let id = match (&self.view, item.and_then(|row| row.action.as_ref())) {
                            (View::Finding(id), _) | (_, Some(Action::Finding(id))) => Some(id),
                            _ => None,
                        };
                        let links = if let Some(id) = id {
                            urls(&self.report.findings[id].lines.join("\n"))
                        } else {
                            item.map_or_else(Vec::new, |row| urls(row.source()))
                        };
                        let choices = links
                            .into_iter()
                            .map(|url| Row {
                                text: url.clone(),
                                action: Some(Action::Link(url)),
                                ..Row::text("")
                            })
                            .collect::<Vec<_>>();
                        if choices.is_empty() {
                            self.message = "此項目未提供可複製的來源連結".into();
                        } else {
                            self.goto(View::Choices(choices));
                            self.message = "點擊或按 Enter 開啟 · 拖曳放開複製".into();
                        }
                    }
                    (KeyCode::Enter, _) => {
                        self.message = "f 輸入 finding ID · l 查看來源連結".into()
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        true
    }
}

fn open_source(url: &str) -> std::io::Result<()> {
    if urls(url) != [url] {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "來源須為有效的 HTTP(S) 網址",
        ));
    }
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let status = Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("{program} {status}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;
    use ratatui::{backend::TestBackend, Terminal};

    const SWE: &str = include_str!("../tests/fixtures/survey-swe.md");
    const MLE: &str = include_str!("../tests/fixtures/survey-mle.md");

    struct Repo(std::path::PathBuf);
    impl Repo {
        fn new(label: &str) -> Self {
            let repo = Self(
                std::env::temp_dir()
                    .join(format!("plan-view-survey-{}-{label}", std::process::id())),
            );
            std::fs::create_dir_all(&repo.0).unwrap();
            repo.git(&["init", "-q", "-b", "main"]);
            repo.git(&["config", "user.email", "fixture@example.org"]);
            repo.git(&["config", "user.name", "Survey fixture"]);
            repo.git(&["commit", "-qm", "empty", "--allow-empty"]);
            repo
        }

        fn git(&self, args: &[&str]) {
            let output = git(&self.0, args).unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn survey(&self, text: &[u8]) {
            let path = self.0.join(REPORT);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn integrate(&self, text: &[u8]) {
            self.git(&["checkout", "-qb", "psv/integration"]);
            self.survey(text);
            self.git(&["add", REPORT]);
            self.git(&["commit", "-qm", "survey"]);
            self.git(&["checkout", "-q", "main"]);
        }
    }
    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_reads_committed_integration_from_the_plan_checkout() {
        let repo = Repo::new("swe");
        repo.integrate(SWE.as_bytes());
        assert!(!repo.0.join(REPORT).exists());
        repo.survey(b"edited checkout copy");
        assert!(
            matches!(load(&repo.0), Version::Merged(commit, text) if commit.len() >= 40 && text == SWE)
        );
        let nested = repo.0.join("nested");
        std::fs::create_dir(&nested).unwrap();
        assert!(matches!(load(&nested), Version::Error(_)));
    }

    #[test]
    fn missing_and_unreadable_are_distinct() {
        let repo = Repo::new("missing");
        assert!(matches!(load(&repo.0), Version::Missing));
        repo.git(&["branch", "psv/integration"]);
        repo.survey(SWE.as_bytes());
        assert!(matches!(load(&repo.0), Version::Missing));
        let invalid = Repo::new("invalid");
        invalid.integrate(b"\xff");
        assert!(matches!(load(&invalid.0), Version::Error(_)));
    }

    #[test]
    fn reviews_swe_and_mle_sources_without_inventing_missing_fields() {
        let swe = Report::parse(SWE.into());
        assert!(swe.findings["F-01"]
            .metadata(&swe.grades)
            .join("\n")
            .contains("瀏覽操作"));
        let code = &swe.findings["F-02"];
        assert!(code.metadata(&swe.grades).join("\n").contains("L24–L37"));
        assert!(urls(&code.lines.join("\n"))[0].ends_with("#L24-L37"));
        let mle = Report::parse(MLE.into());
        assert!(mle.findings["S01"]
            .metadata(&mle.grades)
            .join("\n")
            .contains("全文"));
        assert_eq!(
            urls(&mle.findings["S01"].lines.join("\n")),
            ["https://doi.org/10.5555/example.42"]
        );
        let abstract_only = mle.findings["S02"].metadata(&mle.grades).join("\n");
        assert!(abstract_only.contains("僅摘要") && abstract_only.contains("查閱日期　未提供"));
        assert_eq!(
            urls(&mle.findings["S02"].lines.join("\n")),
            ["https://arxiv.org/abs/2601.00001"]
        );
        assert!(mle.findings["S03"]
            .metadata(&mle.grades)
            .join("\n")
            .contains("僅書目"));
        let legacy =
            Report::parse("## Evidence\n- **B**：只看索引摘要\n#### S01 測量（等級 B）\n".into());
        assert!(legacy.findings["S01"]
            .metadata(&legacy.grades)
            .join("\n")
            .contains("只看索引摘要"));
        assert_eq!(mle.references("採納 S01 與 S99，另見 XS02"), ["S01"]);
        assert_eq!(
            urls("[command](javascript:alert(1)) file:///tmp/x https://user@example.org"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn bilingual_tabs_and_bare_dois_are_available_in_review() {
        let report = include_str!("../tests/fixtures/survey-bilingual.md");
        let repo = Repo::new("bilingual");
        repo.integrate(report.as_bytes());
        let mut review = Review::open(&repo.0, Vec::new(), false);
        let press = |review: &mut Review, code| {
            assert!(review.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)), 80));
        };
        for (tab, body) in [
            ('1', "兩筆方法文獻"),
            ('2', "僅確認書目"),
            ('3', "留待後續閱讀"),
        ] {
            press(&mut review, KeyCode::Char(tab));
            assert!(
                review.rows().iter().any(|row| row.text.contains(body)),
                "tab {tab}"
            );
        }
        press(&mut review, KeyCode::Char('f'));
        for ch in "F-01".chars() {
            press(&mut review, KeyCode::Char(ch));
        }
        press(&mut review, KeyCode::Enter);
        let rows = review.rows();
        let expected = [
            "https://doi.org/10.1561/9781601981196",
            "https://doi.org/10.1007/978-3-030-53360-1",
        ];
        let links = |rows: Vec<Row>| {
            rows.into_iter()
                .filter_map(|row| match row.action {
                    Some(Action::Link(url)) => Some(url),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(rows.iter().any(|row| row.text == "查閱日期　未提供"));
        assert!(rows
            .iter()
            .any(|row| row.text == "證據類型（報告自述）　僅書目"));
        assert_eq!(links(rows), expected);
        press(&mut review, KeyCode::Char('l'));
        assert_eq!(links(review.rows()), expected);
        assert!(urls("Observation: 10.1561/9781601981196\n- URL/DOI: javascript:alert(1) 10.invalid/path 10.1007/item#x").is_empty());
    }

    #[test]
    fn legacy_raw_is_readable_and_controls_are_printable() {
        let raw = safe(
            "# 舊報告\n這是未結構化的正文。\n```\n### F99 貼上的範例\n```\n\x1b]52;c;payload\x07\n",
        );
        let report = Report::parse(raw.clone());
        assert!(report.findings.is_empty());
        assert_eq!(report.raw, raw);
        assert!(raw.contains("\\u{001b}") && raw.contains("\\u{0007}"));
        assert!(!raw.contains(['\u{1b}', '\u{7}']));
    }

    #[test]
    fn rendered_markdown_moves_focus_by_item_at_narrow_widths() {
        let repo = Repo::new("structured");
        repo.integrate(b"## Evidence\n\n### F-01 First finding\n\nA **long paragraph** with [a named source](https://example.org/paper) and enough words to wrap over several terminal lines.\nThe same paragraph continues here.\n\n- First item\n- Second item\n\n| Finding | Method |\n| --- | --- |\n| F-01 | Compare the baseline |\n| F-02 | Evaluate the results |\n\n### F-02 Next finding\n\n```text\n### literal heading\n```\n");
        let mut review = Review::open(&repo.0, Vec::new(), false);
        let press = |review: &mut Review, code, width| {
            assert!(review.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)), width));
        };
        let mut terminal = Terminal::new(TestBackend::new(30, 12)).unwrap();
        terminal
            .draw(|frame| review.draw(frame, Color::Blue))
            .unwrap();
        assert_eq!(&review.items[0].text, "Evidence");
        press(&mut review, KeyCode::Char('j'), 30);
        assert_eq!(&review.items[review.cursor].text, "F-01 First finding");
        press(&mut review, KeyCode::Down, 30);
        let paragraph = review.cursor;
        let text = &review.items[paragraph].text;
        assert!(
            text.starts_with("A long paragraph with a named source"),
            "{text}"
        );
        assert!(
            text.ends_with("The same paragraph continues here."),
            "{text}"
        );
        assert!(
            review
                .wrapped(30)
                .iter()
                .filter(|line| line.item == paragraph)
                .count()
                > 2
        );
        press(&mut review, KeyCode::Char('j'), 30);
        assert_eq!(&review.items[review.cursor].text, "• First item");
        press(&mut review, KeyCode::Char('k'), 80);
        assert_eq!(review.cursor, paragraph);
        press(&mut review, KeyCode::Char('l'), 30);
        assert!(
            matches!(&review.items[0].action, Some(Action::Link(url)) if url == "https://example.org/paper")
        );
        press(&mut review, KeyCode::Esc, 30);
        assert_eq!(review.cursor, paragraph);
        let table = review
            .items
            .iter()
            .filter(|row| row.kind == Kind::Table)
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            table,
            [
                "F-01\n  Method · Compare the baseline",
                "F-02\n  Method · Evaluate the results"
            ]
        );
        assert!(review
            .items
            .iter()
            .any(|row| row.kind == Kind::Code && row.text == "### literal heading"));
    }

    #[test]
    fn task_citation_keyboard_path_to_finding_and_source() {
        let repo = Repo::new("keyboard");
        repo.integrate(MLE.as_bytes());
        let mut review = Review::open(&repo.0, vec!["任務 model\n採納 S02，另見 S99".into()], true);
        let send = |review: &mut Review, code| {
            review.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)), 80)
        };
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| review.draw(frame, Color::Blue))
            .unwrap();
        assert!(send(&mut review, KeyCode::Down));
        assert!(send(&mut review, KeyCode::Enter));
        assert!(matches!(&review.view, View::Finding(id) if id == "S02"));
        assert!(send(&mut review, KeyCode::Char('l')));
        assert!(
            matches!(&review.items[0].action, Some(Action::Link(url)) if url == "https://arxiv.org/abs/2601.00001")
        );
        terminal
            .draw(|frame| review.draw(frame, Color::Blue))
            .unwrap();
        let expected = "https://arxiv.org/abs/2601.00001";
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let click = Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: review.body.x + 4,
            row: review.body.y,
            modifiers: KeyModifiers::NONE,
        });
        for event in [enter, click] {
            let mut opened = None;
            assert!(review.handle_with_opener(event, 80, |url| {
                opened = Some(url.to_owned());
                Ok(())
            }));
            assert_eq!(opened.as_deref(), Some(expected));
        }
        assert_eq!(
            open_source("javascript:alert(1)").unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert!(send(&mut review, KeyCode::Esc));
        assert!(send(&mut review, KeyCode::Char('3')));
        assert!(review
            .rows()
            .iter()
            .any(|row| row.text.contains("暫列待查")));
        assert!(send(&mut review, KeyCode::Char('f')));
        for ch in "s01".chars() {
            assert!(send(&mut review, KeyCode::Char(ch)));
        }
        assert!(send(&mut review, KeyCode::Enter));
        assert!(matches!(&review.view, View::Finding(id) if id == "S01"));
        assert!(send(&mut review, KeyCode::Char('0')));
        assert!(review.items.iter().any(|row| row.text == "文獻調研"));
        assert!(send(&mut review, KeyCode::Char('r')));
        assert!(review
            .items
            .iter()
            .any(|row| row.text.starts_with("# 文獻調研")));
        assert!(send(&mut review, KeyCode::Esc));
        assert!(!send(&mut review, KeyCode::Esc));
    }
}
