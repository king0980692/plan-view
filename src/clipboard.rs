use base64::{engine::general_purpose::STANDARD, Engine};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::{buffer::Buffer, layout::Rect, style::Modifier, Frame};
use std::{
    io::{self, Write},
    ops::Range,
    process::{Command, Stdio},
};
use unicode_width::UnicodeWidthStr;

type Point = (u16, u16); // Row, column. Tuple ordering follows reading order.

pub(super) fn copy(text: &str) -> io::Result<()> {
    let sent = write_clipboard(io::stdout().lock(), text);
    // OSC 52 has no acknowledgement. The locally hosted Herdr pane can also write directly to the macOS pasteboard.
    if local_mac_herdr() && write_pasteboard(text, Command::new("/usr/bin/pbcopy")).is_ok() {
        return Ok(());
    }
    sent
}

fn local_mac_herdr() -> bool {
    cfg!(target_os = "macos")
        && std::env::var("HERDR_ENV").as_deref() == Ok("1")
        && std::env::var_os("SSH_CONNECTION").is_none()
        && std::env::var_os("SSH_TTY").is_none()
}

fn write_pasteboard(text: &str, mut command: Command) -> io::Result<()> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child.stdin.take().unwrap().write_all(text.as_bytes());
    let status = child.wait()?;
    written?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("pbcopy {status}")))
    }
}

pub(super) fn copy_message(text: Option<&str>) -> String {
    match text.filter(|text| !text.trim().is_empty()).map(copy) {
        Some(Ok(())) => "已送出剪貼簿內容".into(),
        Some(Err(error)) => format!("無法送出剪貼簿內容 · {error}"),
        None => "沒有可複製的文字".into(),
    }
}

fn write_clipboard(mut output: impl Write, text: &str) -> io::Result<()> {
    write!(output, "\x1b]52;c;{}\x07", STANDARD.encode(text))?;
    output.flush()
}

pub(super) enum MouseAction {
    Forward(MouseEvent),
    Pending,
    CopySelection,
}

#[derive(Default)]
pub(super) struct Selection {
    screen: Option<Buffer>,
    anchor: Option<Point>,
    end: Option<Point>,
    pressed: bool,
}

impl Selection {
    pub(super) fn active(&self) -> bool {
        self.end.is_some()
    }

    pub(super) fn clear(&mut self) {
        self.anchor = None;
        self.end = None;
        self.pressed = false;
    }

    pub(super) fn mouse(&mut self, mut event: MouseEvent) -> MouseAction {
        let Some(area) = self.screen.as_ref().map(|screen| screen.area) else {
            return MouseAction::Forward(event);
        };
        if area.is_empty() {
            return MouseAction::Forward(event);
        }
        let point = (
            event.row.clamp(area.top(), area.bottom() - 1),
            event.column.clamp(area.left(), area.right() - 1),
        );
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.clear();
                self.anchor = Some(point);
                self.pressed = true;
                MouseAction::Pending
            }
            MouseEventKind::Drag(MouseButton::Left) if self.pressed => {
                self.end = Some(point);
                MouseAction::Pending
            }
            MouseEventKind::Up(MouseButton::Left) if self.pressed => {
                self.pressed = false;
                if self.anchor != Some(point) {
                    self.end = Some(point);
                    MouseAction::CopySelection
                } else if self.active() {
                    self.clear();
                    MouseAction::Pending
                } else {
                    self.clear();
                    event.kind = MouseEventKind::Down(MouseButton::Left);
                    MouseAction::Forward(event)
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.clear();
                MouseAction::Forward(event)
            }
            _ => MouseAction::Forward(event),
        }
    }

    pub(super) fn draw(&mut self, frame: &mut Frame) {
        let visible = frame.buffer_mut();
        if self
            .screen
            .as_ref()
            .is_some_and(|screen| screen.area != visible.area)
        {
            self.clear();
        }
        self.screen = Some(visible.clone());
        let Some((start, end)) = self.bounds() else {
            return;
        };
        let screen = self.screen.as_ref().unwrap();
        for y in start.0..=end.0 {
            let range = columns(screen.area, y, start, end);
            for (span, _) in glyphs(screen, y).filter(|(span, _)| intersects(span, &range)) {
                for x in span {
                    visible[(x, y)].modifier.insert(Modifier::REVERSED);
                }
            }
        }
    }

    pub(super) fn text(&self) -> Option<String> {
        let screen = self.screen.as_ref()?;
        let (start, end) = self.bounds()?;
        let lines = (start.0..=end.0)
            .map(|y| {
                let range = columns(screen.area, y, start, end);
                let text: String = glyphs(screen, y)
                    .filter(|(span, _)| intersects(span, &range))
                    .map(|(_, symbol)| symbol)
                    .collect();
                text.trim_end().to_owned()
            })
            .collect::<Vec<_>>();
        lines
            .iter()
            .any(|line| !line.is_empty())
            .then(|| lines.join("\n"))
    }

    fn bounds(&self) -> Option<(Point, Point)> {
        let (anchor, end) = (self.anchor?, self.end?);
        Some((anchor.min(end), anchor.max(end)))
    }
}

fn columns(area: Rect, y: u16, start: Point, end: Point) -> Range<u16> {
    let first = if y == start.0 { start.1 } else { area.left() };
    let last = if y == end.0 { end.1 + 1 } else { area.right() };
    first..last
}

fn intersects(left: &Range<u16>, right: &Range<u16>) -> bool {
    left.start < right.end && right.start < left.end
}

fn glyphs(screen: &Buffer, y: u16) -> impl Iterator<Item = (Range<u16>, &str)> {
    let mut x = screen.area.left();
    std::iter::from_fn(move || {
        if x >= screen.area.right() {
            return None;
        }
        let start = x;
        let symbol = screen[(x, y)].symbol();
        x += symbol
            .width()
            .max(1)
            .min((screen.area.right() - x) as usize) as u16;
        Some((start..x, symbol))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::{backend::TestBackend, widgets::Paragraph, Terminal};

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn clicking_still_activates_widgets_and_dragging_selects_wide_text() {
        let mut selection = Selection::default();
        let mut terminal = Terminal::new(TestBackend::new(12, 4)).unwrap();
        let paint = |frame: &mut Frame, selection: &mut Selection| {
            frame.render_widget(Paragraph::new("A來源\n下一行"), frame.area());
            selection.draw(frame);
        };
        terminal.draw(|frame| paint(frame, &mut selection)).unwrap();
        let (down, up, drag) = (
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
        );
        assert!(matches!(
            selection.mouse(mouse(down, 2, 0)),
            MouseAction::Pending
        ));
        assert!(
            matches!(selection.mouse(mouse(up, 2, 0)), MouseAction::Forward(event) if event.kind == down)
        );
        selection.mouse(mouse(down, 2, 0));
        assert!(matches!(
            selection.mouse(mouse(drag, 3, 0)),
            MouseAction::Pending
        ));
        assert!(matches!(
            selection.mouse(mouse(up, 2, 0)),
            MouseAction::Pending
        ));
        selection.mouse(mouse(down, 3, 1));
        assert!(matches!(
            selection.mouse(mouse(drag, 2, 0)),
            MouseAction::Pending
        ));
        assert!(matches!(
            selection.mouse(mouse(up, 2, 0)),
            MouseAction::CopySelection
        ));
        terminal.draw(|frame| paint(frame, &mut selection)).unwrap();
        assert_eq!(selection.text().as_deref(), Some("來源\n下一"));
        let buffer = terminal.backend().buffer();
        assert!(buffer[(1, 0)].modifier.contains(Modifier::REVERSED));
        assert!(!buffer[(0, 0)].modifier.contains(Modifier::REVERSED));
        selection.mouse(mouse(MouseEventKind::ScrollDown, 2, 0));
        assert!(!selection.active());
    }

    #[test]
    fn native_copy_writes_exact_utf8_to_the_clipboard_command() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "IFS= read -r first && IFS= read -r second && test \"$first\" = '來源' && test \"$second\" = 'example'"]);
        write_pasteboard("來源\nexample\n", command).unwrap();
    }

    #[test]
    fn osc52_encodes_clipboard_text_as_utf8_base64() {
        let text = "來源\nhttps://example.org";
        let mut output = Vec::new();
        write_clipboard(&mut output, text).unwrap();
        let payload = output
            .strip_prefix(b"\x1b]52;c;")
            .unwrap()
            .strip_suffix(b"\x07")
            .unwrap();
        assert_eq!(STANDARD.decode(payload).unwrap(), text.as_bytes());
    }
}
