//! Code editor widget and text manipulation helpers.

use super::highlight::{HighlightCache, Highlighter, SyntaxTheme};
use egui::text::{CCursor, CCursorRange};
use egui::{Color32, FontId, Id, TextEdit, Ui};
use std::path::PathBuf;

pub struct Tab {
    pub path: PathBuf,
    pub text: String,
    pub saved: String,
    pub cache: HighlightCache,
    pub id: Id,
    /// Pending cursor/selection to apply (char indices) and scroll to.
    pub pending_selection: Option<(usize, usize)>,
    pub cursor: (usize, usize),
    pub selection: (usize, usize),
}

impl Tab {
    pub fn new(path: PathBuf, text: String) -> Tab {
        let id = Id::unique(("editor", path.clone()));
        Tab {
            path,
            saved: text.clone(),
            text,
            cache: HighlightCache::default(),
            id,
            pending_selection: None,
            cursor: (1, 1),
            selection: (0, 0),
        }
    }

    pub fn dirty(&self) -> bool {
        self.text != self.saved
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        std::fs::write(&self.path, &self.text)?;
        self.saved = self.text.clone();
        Ok(())
    }
}

pub fn char_to_byte(s: &str, ci: usize) -> usize {
    s.char_indices().nth(ci).map(|(b, _)| b).unwrap_or(s.len())
}

pub fn byte_to_char(s: &str, bi: usize) -> usize {
    s[..bi.min(s.len())].chars().count()
}

/// 1-based (line, column) of a char index.
pub fn line_col(s: &str, ci: usize) -> (usize, usize) {
    let b = char_to_byte(s, ci);
    let before = &s[..b];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map(|l| l.chars().count()).unwrap_or(0) + 1;
    (line, col)
}

/// Char index of the start of a 1-based line.
pub fn line_start_char(s: &str, line: usize) -> usize {
    if line <= 1 {
        return 0;
    }
    let mut count = 1;
    for (ci, c) in s.chars().enumerate() {
        if c == '\n' {
            count += 1;
            if count == line {
                return ci + 1;
            }
        }
    }
    s.chars().count()
}

/// Byte range of the full lines covered by a char selection.
fn selected_lines(s: &str, start: usize, end: usize) -> (usize, usize) {
    let bs = char_to_byte(s, start);
    let mut be = char_to_byte(s, end);
    // A selection ending at column 0 doesn't include that line.
    if be > bs && s[..be].ends_with('\n') {
        be -= 1;
    }
    let ls = s[..bs].rfind('\n').map(|p| p + 1).unwrap_or(0);
    let le = s[be..].find('\n').map(|p| be + p).unwrap_or(s.len());
    (ls, le)
}

/// Apply `f` to each selected line. Returns new text and new char selection.
fn map_lines(s: &str, start: usize, end: usize, f: impl Fn(&[&str]) -> Vec<String>) -> (String, (usize, usize)) {
    let (ls, le) = selected_lines(s, start, end);
    let lines: Vec<&str> = s[ls..le].split('\n').collect();
    let new_block = f(&lines).join("\n");
    let mut out = String::with_capacity(s.len() + 16);
    out.push_str(&s[..ls]);
    out.push_str(&new_block);
    out.push_str(&s[le..]);
    let cs = byte_to_char(&out, ls);
    let ce = byte_to_char(&out, ls + new_block.len());
    (out, (cs, ce))
}

/// Toggle `// ` comments on the selected lines (Ctrl+/).
pub fn toggle_comment(s: &str, start: usize, end: usize) -> (String, (usize, usize)) {
    map_lines(s, start, end, |lines| {
        let all_commented = lines
            .iter()
            .filter(|l| !l.trim().is_empty())
            .all(|l| l.trim_start().starts_with("//"));
        let min_indent = lines
            .iter()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.len() - l.trim_start().len())
            .min()
            .unwrap_or(0);
        lines
            .iter()
            .map(|l| {
                if l.trim().is_empty() {
                    l.to_string()
                } else if all_commented {
                    let ind = l.len() - l.trim_start().len();
                    let rest = &l[ind + 2..];
                    let rest = rest.strip_prefix(' ').unwrap_or(rest);
                    format!("{}{}", &l[..ind], rest)
                } else {
                    format!("{}// {}", &l[..min_indent], &l[min_indent..])
                }
            })
            .collect()
    })
}

pub fn indent_lines(s: &str, start: usize, end: usize, unit: &str) -> (String, (usize, usize)) {
    map_lines(s, start, end, |lines| {
        lines
            .iter()
            .map(|l| {
                if l.is_empty() {
                    String::new()
                } else {
                    format!("{unit}{l}")
                }
            })
            .collect()
    })
}

pub fn outdent_lines(s: &str, start: usize, end: usize, unit: &str) -> (String, (usize, usize)) {
    map_lines(s, start, end, |lines| {
        lines
            .iter()
            .map(|l| {
                if let Some(r) = l.strip_prefix(unit) {
                    r.to_string()
                } else if let Some(r) = l.strip_prefix('\t') {
                    r.to_string()
                } else {
                    l.trim_start_matches(' ').to_string()
                }
            })
            .collect()
    })
}

/// All matches as byte ranges.
pub fn find_all(s: &str, needle: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    if needle.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        return s.match_indices(needle).map(|(i, m)| (i, i + m.len())).collect();
    }
    let re = regex::RegexBuilder::new(&regex::escape(needle))
        .case_insensitive(true)
        .build();
    match re {
        Ok(re) => re.find_iter(s).map(|m| (m.start(), m.end())).collect(),
        Err(_) => Vec::new(),
    }
}

pub struct EditorStyle<'a> {
    pub font: FontId,
    pub theme: &'a SyntaxTheme,
    pub dark: bool,
    pub line_marks: Vec<(usize, Color32)>,
    pub matches: Vec<(usize, usize)>,
}

/// Draw the editor for a tab. Returns true if the text changed.
pub fn show_editor(ui: &mut Ui, tab: &mut Tab, hl: &Highlighter, style: &EditorStyle<'_>) -> bool {
    let mut changed = false;
    let row_height = ui.fonts_mut(|f| f.row_height(&style.font));
    let line_count = tab.text.matches('\n').count() + 1;
    let digits = line_count.to_string().len().max(3);
    let gutter_width = ui.fonts_mut(|f| f.glyph_width(&style.font, '0')) * digits as f32 + 16.0;
    let pending = tab.pending_selection.take();

    egui::ScrollArea::both()
        .id_salt(tab.id.with("scroll"))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // Gutter: reserve space now, paint numbers after layout so they
                // line up exactly with the galley rows.
                let (gutter_rect, _) = ui.allocate_exact_size(
                    egui::vec2(
                        gutter_width,
                        (row_height * line_count as f32).max(ui.available_height()),
                    ),
                    egui::Sense::hover(),
                );
                let cache = &mut tab.cache;
                let mut cached_layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, _wrap: f32| {
                    let mut job = cache.get(
                        hl,
                        buf.as_str(),
                        &style.font,
                        style.theme,
                        style.dark,
                        &style.line_marks,
                        &style.matches,
                    );
                    job.wrap.max_width = f32::INFINITY;
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                let output = TextEdit::multiline(&mut tab.text)
                    .id(tab.id)
                    .font(style.font.clone())
                    .code_editor()
                    .lock_focus(true)
                    .desired_width(f32::INFINITY)
                    .desired_rows(40)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::symmetric(4, 2))
                    .layouter(&mut cached_layouter)
                    .show(ui);
                let painter = ui.painter_at(gutter_rect.expand2(egui::vec2(0.0, 4.0)));
                let visible = ui.clip_rect();
                let num_color = if style.dark {
                    Color32::from_gray(110)
                } else {
                    Color32::from_gray(150)
                };
                let cur_color = if style.dark {
                    Color32::from_gray(220)
                } else {
                    Color32::from_gray(40)
                };
                let mut line = 0usize;
                let mut new_line = true;
                for row in &output.galley.rows {
                    let r = row.rect().translate(output.galley_pos.to_vec2());
                    if new_line && r.bottom() >= visible.top() && r.top() <= visible.bottom() {
                        if let Some((_, c)) = style.line_marks.iter().find(|(l, _)| *l == line) {
                            painter.rect_filled(
                                egui::Rect::from_x_y_ranges(gutter_rect.x_range(), r.y_range()),
                                0.0,
                                *c,
                            );
                        }
                        painter.text(
                            egui::pos2(gutter_rect.right() - 8.0, r.center().y),
                            egui::Align2::RIGHT_CENTER,
                            (line + 1).to_string(),
                            style.font.clone(),
                            if line + 1 == tab.cursor.0 { cur_color } else { num_color },
                        );
                    }
                    new_line = row.ends_with_newline;
                    if row.ends_with_newline {
                        line += 1;
                    }
                }
                if output.response.changed() {
                    changed = true;
                }
                if let Some((a, b)) = pending {
                    let mut state = output.state.clone();
                    state
                        .cursor
                        .set_char_range(Some(CCursorRange::two(CCursor::new(a), CCursor::new(b))));
                    state.store(ui.ctx(), tab.id);
                    output.response.request_focus();
                    let r = output.galley.pos_from_cursor(CCursor::new(a));
                    let rect = r.translate(output.galley_pos.to_vec2()).expand(row_height * 3.0);
                    ui.scroll_to_rect(rect, Some(egui::Align::Center));
                }
                if let Some(range) = output.cursor_range {
                    let [a, b] = range.sorted_cursors();
                    tab.selection = (a.index.0, b.index.0);
                    tab.cursor = line_col(&tab.text, range.primary.index.0);
                }
            });
        });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions() {
        let s = "ab\ncdé\nf";
        assert_eq!(line_col(s, 0), (1, 1));
        assert_eq!(line_col(s, 3), (2, 1));
        assert_eq!(line_col(s, 6), (2, 4));
        assert_eq!(line_start_char(s, 3), 7);
        assert_eq!(char_to_byte(s, 6), 7);
        assert_eq!(byte_to_char(s, 7), 6);
    }

    #[test]
    fn comments_toggle() {
        let s = "a\n  b\n\n  c\nd";
        let (t, sel) = toggle_comment(s, 2, 9);
        assert_eq!(t, "a\n  // b\n\n  // c\nd");
        let (u, _) = toggle_comment(&t, sel.0, sel.1);
        assert_eq!(u, s);
    }

    #[test]
    fn indentation() {
        let s = "x\ny\nz";
        let (t, sel) = indent_lines(s, 0, 3, "  ");
        assert_eq!(t, "  x\n  y\nz");
        let (u, _) = outdent_lines(&t, sel.0, sel.1, "  ");
        assert_eq!(u, s);
    }

    #[test]
    fn find() {
        assert_eq!(find_all("Led led LED", "led", false).len(), 3);
        assert_eq!(find_all("Led led LED", "led", true), vec![(4, 7)]);
        assert_eq!(find_all("a.b", ".", false), vec![(1, 2)]);
    }
}
