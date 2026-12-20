//! Storage view of the Clean tab: what fills the disk (`devcmd space`) on this
//! device or a paired one – caches and other items that are safe to delete,
//! items to check first, and the largest folders. Safe items of this device
//! can be marked and freed; other devices are shown read-only.

use std::collections::HashSet;
use std::time::Instant;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph};

use super::*;
use crate::space::{Item, Report};
use crate::sysinfo::human_bytes;
use crate::tui::ui;

#[derive(Default)]
pub struct StorageView {
    /// The Clean tab shows this view instead of the build output.
    pub on: bool,
    /// Paired device (slug); None: this device.
    pub device: Option<String>,
    pub device_name: String,
    pub report: Option<Report>,
    pub error: Option<String>,
    pub loading: bool,
    /// Keys of the marked (safe) items.
    pub marked: HashSet<String>,
    pub pane: Pane,
    pub measured: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Item(usize),
    Folder(usize),
}

impl StorageView {
    /// Safe items first, then those to check, then the largest folders.
    pub fn rows(&self) -> Vec<Row> {
        let Some(r) = &self.report else {
            return Vec::new();
        };
        let mut items: Vec<usize> = (0..r.items.len()).collect();
        items.sort_by(|a, b| {
            r.items[*b]
                .safe
                .cmp(&r.items[*a].safe)
                .then(r.items[*b].size.cmp(&r.items[*a].size))
        });
        items
            .into_iter()
            .map(Row::Item)
            .chain((0..r.folders.len()).map(Row::Folder))
            .collect()
    }

    pub fn item(&self, row: Row) -> Option<&Item> {
        match row {
            Row::Item(i) => self.report.as_ref()?.items.get(i),
            Row::Folder(_) => None,
        }
    }

    fn selected_row(&self) -> Option<Row> {
        self.rows().get(self.pane.selected()).copied()
    }

    pub fn local(&self) -> bool {
        self.device.is_none()
    }

    fn marked_items(&self) -> Vec<Item> {
        let Some(r) = &self.report else {
            return Vec::new();
        };
        r.items
            .iter()
            .filter(|i| i.safe && self.marked.contains(&i.key))
            .cloned()
            .collect()
    }
}

impl App {
    /// Measures the disk of `device` (slug; None: this device) in the background.
    pub(super) fn load_space(&mut self, device: Option<String>) {
        if self.storage.loading {
            return;
        }
        let name = match &device {
            None => self.cfg.device_name(),
            Some(s) => self
                .cfg
                .peer(s)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| s.clone()),
        };
        if self.storage.device != device {
            self.storage.report = None;
            self.storage.marked.clear();
            self.storage.pane = Pane::default();
        }
        self.storage.device = device.clone();
        self.storage.device_name = name;
        self.storage.loading = true;
        self.storage.error = None;
        self.spawn("measuring", move || {
            // Never the folders macOS guards with a permission prompt.
            let result =
                crate::space::fetch(device.as_deref(), false).map_err(|e| format!("{e:#}"));
            JobResult::Extra(ExtraJob::Space {
                device,
                result: Box::new(result),
            })
        });
    }

    pub(super) fn on_space(&mut self, device: Option<String>, result: Result<Report, String>) {
        if device != self.storage.device {
            return;
        }
        self.storage.loading = false;
        match result {
            Ok(r) => {
                let keep: HashSet<String> = r
                    .items
                    .iter()
                    .filter(|i| i.safe)
                    .map(|i| i.key.clone())
                    .collect();
                self.storage.marked.retain(|k| keep.contains(k));
                self.storage.report = Some(r);
                self.storage.measured = Some(Instant::now());
                self.storage.error = None;
            }
            Err(e) => self.storage.error = Some(e),
        }
        let n = self.storage.rows().len();
        self.storage.pane.set_len(n);
        if self.tab == Tab::Clean && self.storage.on {
            self.reload_detail(true);
        }
    }

    pub(super) fn on_space_freed(&mut self, freed: u64, errors: Vec<String>) {
        if errors.is_empty() {
            self.toast(Level::Success, format!("{} freed", human_bytes(freed)));
        } else {
            self.show_error(&format!(
                "{} freed, but:\n{}",
                human_bytes(freed),
                errors.join("\n")
            ));
        }
        self.storage.marked.clear();
        self.load_space(None);
    }

    pub(super) fn toggle_storage(&mut self) {
        self.storage.on = !self.storage.on;
        self.focus = Focus::List;
        if self.storage.on && self.storage.report.is_none() && !self.storage.loading {
            self.load_space(self.storage.device.clone());
        }
        self.reload_detail(true);
    }

    fn pick_space_device(&mut self) {
        let mut items = vec![PickItem::new(
            format!("{} (this device)", self.cfg.device_name()),
            "can free space here",
            "",
        )];
        for p in &self.cfg.peers {
            items.push(PickItem::new(
                p.name.clone(),
                if p.addr.is_empty() {
                    "offline?"
                } else {
                    "read-only"
                },
                p.slug.clone(),
            ));
        }
        let selected = self
            .storage
            .device
            .as_ref()
            .and_then(|d| items.iter().position(|i| &i.value == d))
            .unwrap_or(0);
        self.modal = Some(Modal::Pick {
            title: "Disk of …".into(),
            items,
            selected,
            action: PickAction::Extra(ExtraPick::SpaceDevice),
        });
    }

    pub(super) fn space_device_chosen(&mut self, value: String) {
        self.load_space((!value.is_empty()).then_some(value));
    }

    pub(super) fn storage_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('s') => return self.toggle_storage(),
            KeyCode::Char('r') => return self.load_space(self.storage.device.clone()),
            KeyCode::Char('d') => return self.pick_space_device(),
            KeyCode::Char(' ') => {
                let Some(row) = self.storage.selected_row() else {
                    return;
                };
                match self.storage.item(row).cloned() {
                    Some(i) if i.safe && self.storage.local() => {
                        if !self.storage.marked.remove(&i.key) {
                            self.storage.marked.insert(i.key);
                        }
                        self.move_selection(ListId::Storage, 1);
                    }
                    Some(i) if i.safe => self.toast(
                        Level::Info,
                        format!(
                            "Only on this device – there: devcmd space --clean {}",
                            i.key
                        ),
                    ),
                    Some(_) => self.toast(
                        Level::Info,
                        "Check first: not marked automatically – remove it with its own tool",
                    ),
                    None => {}
                }
            }
            KeyCode::Char('a') if self.storage.local() => {
                let keys: Vec<String> = self
                    .storage
                    .report
                    .iter()
                    .flat_map(|r| r.items.iter())
                    .filter(|i| i.safe && i.size > 0)
                    .map(|i| i.key.clone())
                    .collect();
                if keys.iter().all(|k| self.storage.marked.contains(k)) {
                    self.storage.marked.clear();
                } else {
                    self.storage.marked.extend(keys);
                }
            }
            KeyCode::Char('D') => {
                if !self.storage.local() {
                    return self.toast(
                        Level::Info,
                        format!(
                            "Read-only – on {}: devcmd space --clean",
                            self.storage.device_name
                        ),
                    );
                }
                let mut list = self.storage.marked_items();
                if list.is_empty() {
                    match self
                        .storage
                        .selected_row()
                        .and_then(|r| self.storage.item(r))
                        .cloned()
                    {
                        Some(i) if i.safe => list.push(i),
                        Some(_) => {
                            let key = self
                                .action_keys("storage.mark")
                                .unwrap_or_else(|| "x".into());
                            return self.toast(
                                Level::Info,
                                format!(
                                    "Only items that are safe to delete – mark them with {key}"
                                ),
                            );
                        }
                        None => return,
                    }
                }
                let size: u64 = list.iter().map(|i| i.size).sum();
                let what = if list.len() == 1 {
                    list[0].name.clone()
                } else {
                    format!("{} items", list.len())
                };
                self.confirm(
                    "Free disk space",
                    &format!(
                        "Delete {what} ({})? Downloaded or rebuilt again when needed.",
                        human_bytes(size)
                    ),
                    ConfirmAction::Extra(ExtraConfirm::SpaceDelete(list)),
                    true,
                );
            }
            _ => {}
        }
        self.reload_detail(true);
    }

    pub(super) fn free_space(&mut self, items: Vec<Item>) {
        self.spawn("freeing", move || {
            let mut freed = 0;
            let mut errors = Vec::new();
            for i in &items {
                match crate::space::delete(i) {
                    Ok(b) => freed += b,
                    Err(e) => errors.push(format!("{e:#}")),
                }
            }
            JobResult::Extra(ExtraJob::SpaceFreed { freed, errors })
        });
    }

    pub(super) fn load_storage_detail(&mut self) {
        let label = |k: &str, v: String, c| {
            Line::from(vec![
                Span::styled(format!("{k:<12}"), theme::subtle()),
                Span::styled(v, Style::new().fg(c)),
            ])
        };
        let s = &self.storage;
        let mut lines = Vec::new();
        let title = format!(
            "Disk · {}",
            if s.device_name.is_empty() {
                self.cfg.device_name()
            } else {
                s.device_name.clone()
            }
        );
        if let Some(e) = &s.error {
            lines.push(Line::styled(e.clone(), theme::bold(theme::RED)));
            lines.push(Line::raw(""));
        }
        let Some(r) = &s.report else {
            lines.push(Line::styled(
                if s.loading {
                    "Measuring … (may take a minute)"
                } else {
                    "r measures the disk"
                },
                theme::subtle(),
            ));
            self.detail = Detail {
                title,
                lines,
                height: self.detail.height,
                ..Default::default()
            };
            return;
        };
        let used = r.disk_total.saturating_sub(r.disk_free);
        let safe: u64 = r.items.iter().filter(|i| i.safe).map(|i| i.size).sum();
        lines.push(disk_bar(r.disk_total, used, safe, 40));
        lines.push(label(
            "Free",
            human_bytes(r.disk_free),
            if r.disk_free < 10_000_000_000 {
                theme::RED
            } else {
                theme::GREEN
            },
        ));
        lines.push(label(
            "Used",
            format!("{} of {}", human_bytes(used), human_bytes(r.disk_total)),
            theme::TEXT,
        ));
        lines.push(label(
            "Safe",
            format!("{} can go without losing anything", human_bytes(safe)),
            theme::GREEN,
        ));
        lines.push(label("Home", human_bytes(r.home), theme::TEXT));
        if !s.marked.is_empty() {
            let m: u64 = s.marked_items().iter().map(|i| i.size).sum();
            lines.push(label(
                "Marked",
                format!("{} in {} – D frees it", human_bytes(m), s.marked.len()),
                theme::PEACH,
            ));
        }
        if !s.local() {
            lines.push(label(
                "Mode",
                "read-only (another device)".into(),
                theme::SUBTLE,
            ));
        }
        lines.push(Line::raw(""));
        match s.selected_row() {
            Some(Row::Item(i)) => {
                let it = &r.items[i];
                lines.push(Line::styled(it.name.clone(), theme::bold(theme::MAUVE)));
                lines.push(label("Group", it.group.clone(), theme::TEXT));
                lines.push(label("Size", human_bytes(it.size), theme::TEXT));
                lines.push(label(
                    "Safe",
                    if it.safe {
                        "yes – comes back when needed".into()
                    } else {
                        "check first".into()
                    },
                    if it.safe { theme::GREEN } else { theme::YELLOW },
                ));
                lines.push(label("Key", it.key.clone(), theme::SUBTLE));
                if !it.note.is_empty() {
                    lines.push(Line::raw(""));
                    lines.push(Line::styled(it.note.clone(), theme::text()));
                }
                match &it.action {
                    crate::space::Action::Command(a) => {
                        lines.push(label("Runs", a.join(" "), theme::ACCENT))
                    }
                    crate::space::Action::Remove(_) => {}
                    crate::space::Action::None => {
                        lines.push(label("Delete", "with its own tool".into(), theme::SUBTLE))
                    }
                }
                if !it.paths.is_empty() {
                    lines.push(Line::raw(""));
                    for p in it.paths.iter().take(30) {
                        lines.push(Line::styled(format!("  {}", p.display()), theme::subtle()));
                    }
                }
            }
            Some(Row::Folder(i)) => {
                let f = &r.folders[i];
                lines.push(Line::styled(
                    f.path.display().to_string(),
                    theme::bold(theme::MAUVE),
                ));
                lines.push(label("Size", human_bytes(f.size), theme::TEXT));
                lines.push(Line::styled(
                    "One of the largest folders – look inside before deleting anything.",
                    theme::subtle(),
                ));
            }
            None => {}
        }
        if !r.skipped.is_empty() {
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                format!(
                    "Not scanned (macOS asks for permission): {} folder(s) – devcmd space --deep",
                    r.skipped.len()
                ),
                theme::subtle(),
            ));
        }
        let scroll = if self.detail.title == title {
            self.detail.scroll
        } else {
            0
        };
        self.detail = Detail {
            key: "storage".into(),
            title,
            lines,
            scroll,
            height: self.detail.height,
            wrap: true,
            ..Default::default()
        };
    }
}

/// `██████▓▓▓░░░░` – used (of which safe to delete) and free.
pub fn disk_bar(total: u64, used: u64, safe: u64, width: usize) -> Line<'static> {
    if total == 0 {
        return Line::styled("disk size unknown", theme::subtle());
    }
    let cells = |b: u64| ((b as f64 / total as f64) * width as f64).round() as usize;
    let used_c = cells(used).min(width);
    let safe_c = cells(safe).min(used_c);
    let pct = used as f64 * 100.0 / total as f64;
    let color = if pct >= 90.0 {
        theme::RED
    } else if pct >= 75.0 {
        theme::PEACH
    } else {
        theme::ACCENT
    };
    Line::from(vec![
        Span::styled("█".repeat(used_c - safe_c), Style::new().fg(color)),
        Span::styled("▓".repeat(safe_c), Style::new().fg(theme::GREEN)),
        Span::styled("░".repeat(width - used_c), Style::new().fg(theme::BORDER)),
        Span::styled(format!(" {pct:.0}% used"), theme::subtle()),
    ])
}

pub(in crate::tui) fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let [bar, rest] = Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(area);
    let s = &app.storage;
    let head = match &s.report {
        Some(r) => {
            let used = r.disk_total.saturating_sub(r.disk_free);
            let safe: u64 = r.items.iter().filter(|i| i.safe).map(|i| i.size).sum();
            let mut l = disk_bar(r.disk_total, used, safe, 30);
            l.spans.insert(
                0,
                Span::styled(
                    format!(
                        " {}  ",
                        if s.device_name.is_empty() {
                            "this device"
                        } else {
                            &s.device_name
                        }
                    ),
                    theme::bold(theme::TEXT),
                ),
            );
            l.spans.push(Span::styled(
                format!(" · {} free", human_bytes(r.disk_free)),
                theme::bold(if r.disk_free < 10_000_000_000 {
                    theme::RED
                } else {
                    theme::GREEN
                }),
            ));
            l
        }
        None => Line::styled(
            format!(
                " {}",
                if s.loading {
                    "Measuring …"
                } else {
                    "r measures the disk"
                }
            ),
            theme::subtle(),
        ),
    };
    f.render_widget(Paragraph::new(head), bar);

    let (list_area, detail_area) = ui::split(rest, 60);
    let focused = app.focus == Focus::List;
    let rows = s.rows();
    let mut seen_unsafe = false;
    let mut seen_folder = false;
    let items: Vec<ListItem> = rows
        .iter()
        .filter_map(|row| {
            let r = s.report.as_ref()?;
            Some(match *row {
                Row::Item(i) => {
                    let it = &r.items[i];
                    let first_unsafe = !it.safe && !seen_unsafe;
                    seen_unsafe |= !it.safe;
                    let marked = s.marked.contains(&it.key);
                    let (mark, mc) = if it.safe {
                        (
                            if marked {
                                theme::State::Marked.glyph()
                            } else {
                                theme::State::Off.glyph()
                            },
                            if marked { theme::PEACH } else { theme::GREEN },
                        )
                    } else {
                        (theme::State::Warn.glyph(), theme::YELLOW)
                    };
                    let mark = format!("{mark} ");
                    let size_color = if it.size >= 10_000_000_000 {
                        theme::RED
                    } else if it.size >= 1_000_000_000 {
                        theme::PEACH
                    } else {
                        theme::TEXT
                    };
                    let line = Line::from(vec![
                        Span::styled(mark, theme::bold(mc)),
                        Span::styled(
                            format!("{:>9} ", human_bytes(it.size)),
                            theme::bold(size_color),
                        ),
                        Span::styled(
                            format!("{:<16} ", ui::truncate(&it.group, 16)),
                            Style::new().fg(if it.safe { theme::TEAL } else { theme::MAUVE }),
                        ),
                        Span::styled(it.name.clone(), theme::text()),
                        Span::styled(
                            if first_unsafe {
                                "   check first".to_string()
                            } else {
                                String::new()
                            },
                            theme::subtle(),
                        ),
                    ]);
                    ListItem::new(line)
                }
                Row::Folder(i) => {
                    let fo = &r.folders[i];
                    let first = !seen_folder;
                    seen_folder = true;
                    ListItem::new(Line::from(vec![
                        Span::styled("▸ ", theme::bold(theme::OVERLAY)),
                        Span::styled(
                            format!("{:>9} ", human_bytes(fo.size)),
                            theme::bold(theme::TEXT),
                        ),
                        Span::styled(
                            format!("{:<16} ", if first { "largest folders" } else { "" }),
                            theme::subtle(),
                        ),
                        Span::styled(tilde(&fo.path), theme::subtle()),
                    ]))
                }
            })
        })
        .collect();
    let safe: u64 = s
        .report
        .iter()
        .flat_map(|r| r.items.iter())
        .filter(|i| i.safe)
        .map(|i| i.size)
        .sum();
    let extra = if s.report.is_some() {
        Some(format!("{} safe to delete", human_bytes(safe)))
    } else {
        None
    };
    let block = ui::pane_block(ui::title_line("Storage", extra, focused), focused);
    let empty = if s.loading {
        "Measuring … (may take a minute)"
    } else if s.error.is_some() {
        "Could not measure – r tries again"
    } else {
        "r measures the disk"
    };
    ui::render_list(
        f,
        app,
        ListId::Storage,
        list_area,
        block,
        items,
        focused,
        empty,
    );
    ui::draw_detail(f, app, detail_area);
}

fn tilde(p: &std::path::Path) -> String {
    match dirs::home_dir().and_then(|h| p.strip_prefix(h).ok().map(|r| r.to_path_buf())) {
        Some(r) => format!("~/{}", r.display()),
        None => p.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str, size: u64, safe: bool) -> Item {
        Item {
            key: key.into(),
            name: key.into(),
            size,
            safe,
            ..Default::default()
        }
    }

    #[test]
    fn rows_order() {
        let mut s = StorageView {
            report: Some(Report {
                items: vec![item("a", 5, false), item("b", 1, true), item("c", 9, true)],
                folders: vec![Default::default()],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            s.rows(),
            vec![Row::Item(2), Row::Item(1), Row::Item(0), Row::Folder(0)]
        );
        s.marked.insert("b".into());
        s.marked.insert("a".into());
        // Only safe items are ever freed.
        assert_eq!(
            s.marked_items()
                .iter()
                .map(|i| i.key.as_str())
                .collect::<Vec<_>>(),
            vec!["b"]
        );
    }

    #[test]
    fn bar_width() {
        let l = disk_bar(100, 50, 10, 20);
        let cells: usize = l.spans[..3].iter().map(|s| s.content.chars().count()).sum();
        assert_eq!(cells, 20);
    }
}
