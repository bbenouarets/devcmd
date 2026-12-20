//! Minimal text editor widget used for commit messages, prompts and (in code
//! mode, with line numbers and horizontal scrolling) whole files.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::theme;

#[derive(Debug, Clone)]
pub struct Editor {
    lines: Vec<String>,
    row: usize,
    /// Cursor column in characters.
    col: usize,
    multiline: bool,
    scroll: usize,
    pub placeholder: String,
    /// A file: line numbers, tabs, horizontal scrolling, no subject-line styling.
    code: bool,
    hscroll: usize,
    /// Rows shown at the last render (page keys).
    height: usize,
    /// Plain text (chat messages): no subject-line styling.
    prose: bool,
}

fn byte_idx(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map(|(i, _)| i).unwrap_or(s.len())
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

impl Editor {
    pub fn new(text: &str, multiline: bool) -> Self {
        let mut lines: Vec<String> = if multiline {
            text.split('\n').map(str::to_string).collect()
        } else {
            vec![text.replace('\n', " ")]
        };
        if lines.is_empty() {
            lines.push(String::new());
        }
        let row = lines.len() - 1;
        let col = char_len(&lines[row]);
        Self {
            lines,
            row,
            col,
            multiline,
            scroll: 0,
            placeholder: String::new(),
            code: false,
            hscroll: 0,
            height: 20,
            prose: false,
        }
    }

    /// A file editor with the cursor at the start.
    pub fn code(text: &str) -> Self {
        Self {
            row: 0,
            col: 0,
            code: true,
            ..Self::new(text, true)
        }
    }

    /// Cursor position (row, column), 0-based.
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    /// Plain text without the commit subject-line styling.
    pub fn prose(mut self) -> Self {
        self.prose = true;
        self
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn with_placeholder(mut self, p: &str) -> Self {
        self.placeholder = p.to_string();
        self
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(|l| l.trim().is_empty())
    }

    pub fn first_line_len(&self) -> usize {
        char_len(&self.lines[0])
    }

    pub fn set_text(&mut self, text: &str) {
        *self = Self {
            placeholder: std::mem::take(&mut self.placeholder),
            code: self.code,
            prose: self.prose,
            ..Self::new(text, self.multiline)
        };
    }

    /// Handles editing keys. Returns `false` for keys the editor does not use.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('u') if ctrl => {
                let b = byte_idx(&self.lines[self.row], self.col);
                self.lines[self.row].drain(..b);
                self.col = 0;
            }
            KeyCode::Char('w') if ctrl => self.delete_word(),
            KeyCode::Backspace if ctrl || alt => self.delete_word(),
            KeyCode::Char('a') if ctrl && !self.multiline => self.col = 0,
            KeyCode::Char('e') if ctrl => self.col = char_len(&self.lines[self.row]),
            KeyCode::Char(c) if !ctrl && !alt => {
                let b = byte_idx(&self.lines[self.row], self.col);
                self.lines[self.row].insert(b, c);
                self.col += 1;
            }
            KeyCode::Enter if self.multiline => {
                let b = byte_idx(&self.lines[self.row], self.col);
                let rest = self.lines[self.row].split_off(b);
                self.lines.insert(self.row + 1, rest);
                self.row += 1;
                self.col = 0;
            }
            KeyCode::Backspace => {
                if self.col > 0 {
                    let b = byte_idx(&self.lines[self.row], self.col - 1);
                    self.lines[self.row].remove(b);
                    self.col -= 1;
                } else if self.row > 0 {
                    let line = self.lines.remove(self.row);
                    self.row -= 1;
                    self.col = char_len(&self.lines[self.row]);
                    self.lines[self.row].push_str(&line);
                }
            }
            KeyCode::Delete => {
                let len = char_len(&self.lines[self.row]);
                if self.col < len {
                    let b = byte_idx(&self.lines[self.row], self.col);
                    self.lines[self.row].remove(b);
                } else if self.row + 1 < self.lines.len() {
                    let next = self.lines.remove(self.row + 1);
                    self.lines[self.row].push_str(&next);
                }
            }
            KeyCode::Left if ctrl => self.word_left(),
            KeyCode::Right if ctrl => self.word_right(),
            KeyCode::Left => {
                if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = char_len(&self.lines[self.row]);
                }
            }
            KeyCode::Right => {
                if self.col < char_len(&self.lines[self.row]) {
                    self.col += 1;
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
            }
            KeyCode::Up if self.multiline && self.row > 0 => {
                self.row -= 1;
                self.col = self.col.min(char_len(&self.lines[self.row]));
            }
            KeyCode::Down if self.multiline && self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.col = self.col.min(char_len(&self.lines[self.row]));
            }
            KeyCode::Tab if self.code => {
                let b = byte_idx(&self.lines[self.row], self.col);
                self.lines[self.row].insert(b, '\t');
                self.col += 1;
            }
            KeyCode::PageDown | KeyCode::PageUp if self.code => {
                let page = self.height.max(2) - 1;
                self.row = if key.code == KeyCode::PageDown {
                    (self.row + page).min(self.lines.len() - 1)
                } else {
                    self.row.saturating_sub(page)
                };
                self.col = self.col.min(char_len(&self.lines[self.row]));
            }
            KeyCode::Home if ctrl && self.code => (self.row, self.col) = (0, 0),
            KeyCode::End if ctrl && self.code => {
                self.row = self.lines.len() - 1;
                self.col = char_len(&self.lines[self.row]);
            }
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = char_len(&self.lines[self.row]),
            _ => return false,
        }
        true
    }

    fn delete_word(&mut self) {
        let start = self.col;
        self.word_left();
        let line = &mut self.lines[self.row];
        let (a, b) = (byte_idx(line, self.col), byte_idx(line, start));
        line.drain(a..b);
    }

    fn word_left(&mut self) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut c = self.col;
        while c > 0 && chars[c - 1].is_whitespace() {
            c -= 1;
        }
        while c > 0 && !chars[c - 1].is_whitespace() {
            c -= 1;
        }
        self.col = c;
    }

    fn word_right(&mut self) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut c = self.col;
        while c < chars.len() && !chars[c].is_whitespace() {
            c += 1;
        }
        while c < chars.len() && chars[c].is_whitespace() {
            c += 1;
        }
        self.col = c;
    }

    /// Moves the cursor to a clicked position inside `area`.
    pub fn click(&mut self, area: Rect, x: u16, y: u16) {
        let row = (y.saturating_sub(area.y) as usize + self.scroll).min(self.lines.len() - 1);
        self.row = row;
        let gutter = if self.code { self.gutter() } else { 0 };
        self.col = (x.saturating_sub(area.x + gutter) as usize + self.hscroll)
            .min(char_len(&self.lines[row]));
    }

    fn gutter(&self) -> u16 {
        self.lines.len().to_string().len() as u16 + 2
    }

    /// Code mode: line numbers, tabs shown as `»`, scrolled to keep the cursor visible.
    fn render_code(&mut self, f: &mut Frame, area: Rect, focused: bool) {
        let h = area.height.max(1) as usize;
        self.height = h;
        if self.row < self.scroll {
            self.scroll = self.row;
        } else if self.row >= self.scroll + h {
            self.scroll = self.row + 1 - h;
        }
        let g = self.gutter();
        let w = area.width.saturating_sub(g).max(1) as usize;
        if self.col < self.hscroll {
            self.hscroll = self.col;
        } else if self.col >= self.hscroll + w {
            self.hscroll = self.col + 1 - w;
        }
        let lines: Vec<Line> = self
            .lines
            .iter()
            .enumerate()
            .skip(self.scroll)
            .take(h)
            .map(|(i, l)| {
                let shown: String = l
                    .chars()
                    .skip(self.hscroll)
                    .take(w)
                    .map(|c| if c == '\t' { '»' } else { c })
                    .collect();
                let num = Span::styled(
                    format!("{:>width$} ", i + 1, width = g as usize - 2),
                    if i == self.row {
                        theme::bold(theme::ACCENT)
                    } else {
                        theme::subtle()
                    },
                );
                Line::from(vec![
                    num,
                    Span::raw(" "),
                    Span::styled(shown, theme::text()),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(lines), area);
        if focused {
            let x = area.x + g + (self.col - self.hscroll) as u16;
            let y = area.y + (self.row - self.scroll) as u16;
            f.set_cursor_position(Position::new(x.min(area.right().saturating_sub(1)), y));
        }
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect, focused: bool) {
        if self.code {
            return self.render_code(f, area, focused);
        }
        let h = area.height.max(1) as usize;
        if self.row < self.scroll {
            self.scroll = self.row;
        } else if self.row >= self.scroll + h {
            self.scroll = self.row + 1 - h;
        }
        if self.is_empty() && !self.placeholder.is_empty() && self.lines.len() == 1 {
            f.render_widget(
                Paragraph::new(Span::styled(self.placeholder.clone(), theme::subtle())),
                area,
            );
        } else {
            let lines: Vec<Line> = self
                .lines
                .iter()
                .enumerate()
                .skip(self.scroll)
                .take(h)
                .map(|(i, l)| {
                    // Highlight an overlong subject line in commit messages.
                    if self.multiline && !self.prose && i == 0 && char_len(l) > 72 {
                        let b = byte_idx(l, 72);
                        Line::from(vec![
                            Span::styled(l[..b].to_string(), theme::bold(theme::TEXT)),
                            Span::styled(l[b..].to_string(), theme::bold(theme::RED)),
                        ])
                    } else if self.multiline && !self.prose && i == 0 {
                        Line::styled(l.clone(), theme::bold(theme::TEXT))
                    } else {
                        Line::styled(l.clone(), theme::text())
                    }
                })
                .collect();
            f.render_widget(Paragraph::new(lines), area);
        }
        if focused {
            let x = area.x + (self.col as u16).min(area.width.saturating_sub(1));
            let y = area.y + (self.row - self.scroll) as u16;
            f.set_cursor_position(Position::new(x, y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyEventKind;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: ratatui::crossterm::event::KeyEventState::NONE,
        }
    }

    #[test]
    fn typing_and_newlines() {
        let mut e = Editor::new("", true);
        for c in "Fix ü".chars() {
            e.handle_key(key(KeyCode::Char(c)));
        }
        e.handle_key(key(KeyCode::Enter));
        e.handle_key(key(KeyCode::Char('x')));
        assert_eq!(e.text(), "Fix ü\nx");
        e.handle_key(key(KeyCode::Backspace));
        e.handle_key(key(KeyCode::Backspace));
        assert_eq!(e.text(), "Fix ü");
        e.handle_key(key(KeyCode::Left));
        e.handle_key(key(KeyCode::Backspace));
        assert_eq!(e.text(), "Fixü");
    }

    #[test]
    fn code_mode() {
        let mut e = Editor::code("[user]\n\tname = me\n");
        assert_eq!(e.cursor(), (0, 0));
        e.handle_key(key(KeyCode::Down));
        e.handle_key(key(KeyCode::Tab));
        assert_eq!(e.text(), "[user]\n\t\tname = me\n");
        e.handle_key(key(KeyCode::PageDown));
        assert_eq!(e.cursor().0, 2);
        // The trailing newline survives a round trip.
        assert!(e.text().ends_with("me\n"));
    }
}
