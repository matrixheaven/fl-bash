use super::completion::{matching, Matches};
use super::keymap::{BACK_TAB, META};
use super::modern::{GitKey, Session, Settings, Theme};
use super::output::{Capture, Output};
use super::paste::{Action, Paste};
use crate::parser::Preview;
use std::collections::VecDeque;
use std::sync::Arc;
use super::prompt::Prompt;
use super::terminal::{
    win::{Console, Event, Geometry},
    Input,
};
use crate::shell::{Io, Shell};
use std::fmt::Write as _;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Default)]
struct Buffer {
    accepted: Vec<(String, usize, String)>,
    text: String,
    cursor: usize,
}

impl Buffer {
    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.text[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    // Readline words are runs of letters and digits. Skip punctuation in
    // the direction of travel, but never stop inside a grapheme cluster.
    fn word_edge(&self, forward: bool, count: u16) -> usize {
        let mut pos = self.cursor;
        let mut words = 0;
        let mut in_word = false;
        let mut step = |g: &str| {
            let word = g.starts_with(char::is_alphanumeric);
            if in_word && !word && words == count { return false; }
            if word && !in_word { words += 1; }
            in_word = word;
            true
        };
        if forward {
            for g in self.text[pos..].graphemes(true) {
                if !step(g) { break; }
                pos += g.len();
            }
        } else {
            for g in self.text[..pos].graphemes(true).rev() {
                if !step(g) { break; }
                pos -= g.len();
            }
        }
        pos
    }

    fn insert(&mut self, s: &str) {
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
        self.align_cursor();
    }

    fn remove(&mut self, start: usize, end: usize) {
        self.text.replace_range(start..end, "");
        self.cursor = start;
        self.align_cursor();
    }

    fn align_cursor(&mut self) {
        // Edits can join clusters on either side of the new cursor.
        if self.cursor > 0 && self.cursor < self.text.len() {
            self.cursor = self
                .text
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .find(|&i| i >= self.cursor)
                .unwrap_or(self.text.len());
        }
    }

    fn submit(&self, session: &mut Option<&mut Session>, mode: &str) {
        if let Some(session) = session {
            let ids: Vec<_> = self.accepted.iter().filter(|(_, start, text)| {
                self.text.get(*start..).is_some_and(|tail| tail.starts_with(text))
            }).map(|(id, ..)| id.clone()).collect();
            session.preferences.commit(mode, &ids);
        }
    }

    fn replace(&mut self, s: &str) {
        self.accepted.clear();
        self.text.clear();
        self.text.push_str(s);
        self.cursor = self.text.len();
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Position {
    row: usize,
    col: usize,
}

impl Position {
    fn matches(self, live: Option<Geometry>, width: usize, height: usize, origin: usize) -> bool {
        live.is_some_and(|g| g.width == width && g.height == height
            && g.row == origin + self.row && g.col == self.col.min(width.saturating_sub(1)))
    }

    fn wraps(self, grapheme: &str, width: usize) -> bool {
        if grapheme == "\t" { return self.col == width; }
        if grapheme.contains(['\r', '\n']) { return false; }
        let cells = grapheme.width();
        let extra_margin = grapheme.chars().nth(1).is_some() && self.col > 0;
        self.col + cells > width
            // ConHost can advance to the next row while writing a combining
            // scalar after its base filled the last cell. Wrap the cluster as
            // a unit while there is room to draw it on the next row.
            || (extra_margin
                && self.col + grapheme.chars().map(|c| c.width().unwrap_or(0).max(1)).sum::<usize>() >= width)
    }

    fn advance(&mut self, grapheme: &str, width: usize, screen: &mut String) {
        if matches!(grapheme, "\r\n" | "\n") {
            self.row += 1;
            self.col = 0;
            screen.push_str("\r\n");
            return;
        }
        if grapheme == "\r" {
            self.col = 0;
            screen.push('\r');
            return;
        }
        let tab = grapheme == "\t";
        if self.wraps(grapheme, width) {
            screen.push_str("\r\n");
            self.row += 1;
            self.col = 0;
        }
        let cells = if tab {
            (8 - self.col % 8).min(width - self.col)
        } else {
            grapheme.width()
        };
        if tab {
            screen.extend(std::iter::repeat_n(' ', cells));
        } else {
            screen.push_str(grapheme);
        }
        self.col += cells;
    }

    fn from_prompt(prompt: &str, width: usize) -> Self {
        let mut pos = Self::default();
        let mut unused = String::new();
        for g in prompt.graphemes(true) {
            pos.advance(g, width, &mut unused);
        }
        pos
    }
}

struct Menu {
    matches: Matches,
    visible: Vec<usize>,
    opened_at: usize,
    query: String,
    selected: usize,
}

impl Menu {
    fn choice(&self) -> &super::completion::Candidate {
        &self.matches.candidates[self.visible[self.selected]]
    }

    fn open(mut matches: Matches, old: Option<&Self>, cursor: usize) -> Option<Self> {
        // A refresh keeps surviving IDs in place. Newly discovered entries
        // follow the old snapshot, even when the provider sorted them first.
        if let Some(menu) = old {
            let order: std::collections::HashMap<_,_> = menu.matches.candidates.iter()
                .enumerate().map(|(i,c)| (&c.id, i)).collect();
            matches.candidates.sort_by_key(|c| order.get(&c.id).copied().unwrap_or(usize::MAX));
        }
        let (visible, query) = if let Some((mode, query)) = &matches.filter {
            (matching::select(matches.candidates.iter().map(|c| c.label.as_str()), query, *mode), query.clone())
        } else {
            ((0..matches.candidates.len()).collect(), String::new())
        };
        if visible.is_empty() { return None; }
        let selected = old.and_then(|m| visible.iter().position(|&i| matches.candidates[i].id == m.choice().id))
            .unwrap_or_default();
        Some(Self { matches, visible, query, selected, opened_at: cursor })
    }

    fn weak(&self) -> bool {
        self.matches.filter.is_some() && matching::grade(&self.choice().label, &self.query)
            .is_some_and(|g| g >= matching::WEAK)
    }

    fn filter(&mut self, line: &Buffer) -> bool {
        let Some(tail) = line.text.get(self.opened_at..line.cursor) else {return false};
        let previous = self.visible[self.selected];
        if let Some((mode, initial)) = &self.matches.filter {
            self.query.clone_from(initial);
            self.query.push_str(tail);
            self.visible = matching::select(self.matches.candidates.iter().map(|c| c.label.as_str()), &self.query, *mode);
        } else {
            let prefix = &line.text[self.matches.start..line.cursor];
            self.visible = self.matches.candidates.iter().enumerate()
                .filter_map(|(i,c)| c.insert.starts_with(prefix).then_some(i)).collect();
        }
        self.selected = self.visible.iter().position(|&i| i == previous).unwrap_or(0);
        !self.visible.is_empty()
    }

    fn step(&mut self, amount: isize) {
        self.selected = (self.selected as isize + amount)
            .rem_euclid(self.visible.len() as isize) as usize;
    }

    fn page(&mut self, rows: usize, direction: isize) {
        let last = self.visible.len() - 1;
        let page = (self.selected / rows) as isize;
        let count = last / rows + 1;
        self.selected = ((page + direction).rem_euclid(count as isize) as usize * rows
            + self.selected % rows).min(last);
    }
}

#[derive(Default)]
struct Decor {
    colors: Option<Theme>,
    spans: Vec<(std::ops::Range<usize>, Preview, bool)>,
    ghost: Option<String>,
    menu: Vec<(String, String)>,
    selected: usize,
    correction: bool,
    git: Option<String>,
}

impl Decor {
    fn color(&self, token: Preview, invalid: bool) -> &'static str {
        match (self.colors, token, invalid) {
            (Some(Theme::Dark), Preview::Command, true) => "\x1b[91m",
            (Some(Theme::Light), Preview::Command, true) => "\x1b[31m",
            (_, Preview::Command, _) | (None, _, _) => "",
            (Some(Theme::Dark), Preview::Keyword, _) => "\x1b[96m",
            (Some(Theme::Light), Preview::Keyword, _) => "\x1b[34m",
            (Some(Theme::Dark), Preview::Quote, _) => "\x1b[92m",
            (Some(Theme::Light), Preview::Quote, _) => "\x1b[32m",
            (Some(Theme::Dark), Preview::Variable, _) => "\x1b[93m",
            (Some(Theme::Light), Preview::Variable, _) => "\x1b[35m",
            (_, Preview::Comment, _) => "\x1b[90m",
            (Some(Theme::Dark), Preview::Redirect, _) => "\x1b[95m",
            (Some(Theme::Light), Preview::Redirect, _) => "\x1b[33m",
        }
    }
}

struct Features<'a> {
    settings: Settings,
    session: Option<&'a mut Session>,
    git: Option<GitKey>,
    git_requested: bool,
    skip_suggestion: bool,
    menu: Option<Menu>,
    ghost: Option<String>,
}

impl Drop for Features<'_> {
    fn drop(&mut self) {
        if let Some(session) = &mut self.session { session.invalidate_completion(); }
    }
}

impl Features<'_> {
    fn draw(&mut self, screen: &mut Screen<'_>, prompt: &Prompt, line: &Buffer, sh: &Shell,
        redraw: bool, normal: bool)
    {
        let mut decor = Decor { colors: self.settings.colors, ..Default::default() };
        if normal {
            if let Some(key) = &self.git {
                decor.git = self.session.as_ref().and_then(|s| s.git_label(key)).map(str::to_owned);
            }
            if self.settings.highlight && line.text.len() <= 8192 {
                let mut commands = 0;
                decor.spans = crate::parser::preview(&line.text, sh.opts.comments_enabled()).into_iter().map(|(range, token)| {
                    let invalid = if token == Preview::Command && commands < 16 {
                        commands += 1;
                        self.session.as_mut().is_some_and(|s| s.unknown_command(sh, &line.text[range.clone()]))
                    } else { false };
                    (range, token, invalid)
                }).collect();
            }
            if let Some(menu) = &self.menu {
                let rows = screen.menu_rows();
                let start = menu.selected / rows * rows;
                let end = (start + rows).min(menu.visible.len());
                decor.selected = menu.selected - start;
                decor.correction = menu.matches.correction;
                decor.menu = menu.visible[start..end].iter().map(|&i| {
                    let c = &menu.matches.candidates[i];
                    let mut note = c.annotation();
                    if !note.is_empty() && screen.width >= 64 {
                        let mut detail = format!(" · {}", c.source);
                        if menu.matches.filter.is_some() && !menu.query.is_empty() {
                            let _ = write!(detail, " [{}]", matching::locations(&c.label, &menu.query));
                        }
                        if 4 + c.label.width() + note.width() + detail.width() < screen.width {
                            note.push_str(&detail);
                        }
                    }
                    (c.label.clone(), note)
                }).collect();
                if end < menu.visible.len() || start > 0 {
                    let more = if menu.matches.truncated { crate::messages::tr("+ 继续输入缩小范围后按 Tab", "+ Type more and press Tab") } else { "" };
                    decor.menu.push((format!("  {}-{} / {}{}", start + 1, end, menu.visible.len(), more), String::new()));
                }
            } else if self.settings.suggest && !self.skip_suggestion && line.cursor == line.text.len() {
                decor.ghost = super::history::suggestion(sh, &line.text);
            }
        }
        self.ghost = decor.ghost.clone();
        screen.draw_decorated(prompt, line, redraw, &decor);
        if !self.git_requested {
            if let (Some(session), Some(key)) = (&mut self.session, &self.git) {
                self.git_requested = session.refresh_git(key);
            }
        }
    }
}

// One stop per grapheme, plus the end stop. A wide cluster may wrap
// before it is printed, so repaint and cursor movement use different cells.
#[derive(Clone, Copy)]
struct Stop {
    byte: usize,
    before: Position,
    cursor: Position,
    style: &'static str,
}

impl Stop {
    fn end(byte: usize, pos: Position) -> Self {
        Self { byte, before: pos, cursor: pos, style: "" }
    }
}

struct Screen<'a> {
    console: &'a Console,
    pos: Position,
    end: Position,
    width: usize,
    height: usize,
    origin_row: usize,
    output: Option<Arc<Output>>,
    marker: String,
    decorated: bool,
    shown: Position,
    git_label: Option<String>,
    layout: Vec<Stop>,
    painted: String,
    prompt: String,
}

// If the first query failed, even identical dimensions on retry do not
// prove that the original layout survived. Any stale stops must be discarded.
fn paint_geometry(layout: &mut Vec<Stop>, mut query: impl FnMut() -> Option<Geometry>) -> Option<Geometry> {
    query().or_else(|| {
        layout.clear();
        query()
    })
}

impl Screen<'_> {
    fn cursor_offset(
        prompt: &Prompt,
        line: &Buffer,
        width: usize,
        git: Option<&str>,
    ) -> Position {
        let mut pos = Position::from_prompt(&prompt.plain, width);
        let mut scratch = String::new();
        if let Some(git) = git {
            for g in git.graphemes(true) {
                pos.advance(g, width, &mut scratch);
                scratch.clear();
            }
        }
        for (at, g) in line.text.grapheme_indices(true) {
            if at == line.cursor {
                return if pos.wraps(g, width) {
                    Position { row: pos.row + 1, col: 0 }
                } else {
                    pos
                };
            }
            pos.advance(g, width, &mut scratch);
            scratch.clear();
        }
        pos
    }

    fn resized_origin(row: usize, old_origin: usize, new_offset: usize, height: usize) -> usize {
        // Keep the earliest row that could contain the old edit. When a wide
        // resize reduces the logical row offset, the current cursor can be
        // below wrapped rows that were drawn before the resize.
        old_origin
            .min(row.saturating_sub(new_offset))
            .min(height - 1)
    }

    fn move_to(out: &mut String, from: Position, to: Position) {
        if to.row < from.row {
            let _ = write!(out, "\x1b[{}A", from.row - to.row);
        } else if to.row > from.row {
            let _ = write!(out, "\x1b[{}B", to.row - from.row);
        }
        let _ = write!(out, "\x1b[{}G", to.col + 1);
    }

    fn menu_rows(&self) -> usize {
        self.console.geometry().map_or(25, |g| g.height).saturating_sub(4).clamp(1, 5)
    }

    fn draw(&mut self, prompt: &Prompt, line: &Buffer, redraw: bool) {
        self.draw_decorated(prompt, line, redraw, &Decor::default());
    }

    fn draw_decorated(&mut self, prompt: &Prompt, line: &Buffer, redraw: bool, decor: &Decor) {
        let output = self.output.clone();
        let mut frame = output.as_ref().map(|o| o.lock());
        let dirty = frame.as_ref().is_some_and(|f| f.dirty);
        if dirty && self.console.column() != 0 { self.console.write("\r\n"); }
        // Retry a transient query failure. Never reuse a partial layout
        // after a failed read, even if the next width happens to match.
        let live = paint_geometry(&mut self.layout, || self.console.geometry());
        let (width, row, height) = match live {
            Some(g) => (g.width, g.row, g.height),
            None => {
                self.layout.clear();
                if self.width != 0 && redraw && !dirty { return; }
                (80, 0, 25)
            }
        };
        let resized = self.width != 0 && (self.width != width || self.height != height);
        if redraw && !dirty && !self.pos.matches(live, self.width, self.height, self.origin_row) {
            self.layout.clear();
        }
        let start = if redraw && !dirty { self.origin_row.min(height - 1) } else { row };
        self.draw_inner(prompt, line, redraw && !dirty, decor, width, row, height);
        if live.is_none() { self.layout.clear(); }
        if let Some(frame) = &mut frame { frame.drawn(start, self.origin_row, resized); }
    }

    fn move_cursor_only(&mut self, line: &Buffer) -> bool {
        let output = self.output.clone();
        let frame = output.as_ref().map(|output| output.lock());
        if frame.as_ref().is_some_and(|frame| frame.dirty) {
            return false;
        }
        if !self.layout_current() {
            return false;
        }
        let Ok(index) = self.layout.binary_search_by_key(&line.cursor, |s| s.byte) else {
            return false;
        };
        let target = self.layout[index].cursor;
        if self.origin_row.saturating_add(target.row) >= self.height {
            return false;
        }
        let mut out = String::new();
        Self::move_to(&mut out, self.pos, target);
        self.console.write(&out);
        self.pos = target;
        true
    }

    fn draw_inner(&mut self, prompt: &Prompt, line: &Buffer, redraw: bool, decor: &Decor,
        width: usize, row: usize, height: usize)
    {
        let old_width = self.width;
        let resized = old_width != width;
        if self.height != height { self.layout.clear(); }
        self.height = height;
        self.width = width;
        let mut out = String::new();
        let mut spans = decor.spans.iter().peekable();
        let mut clusters = line.text.grapheme_indices(true).map(|(at, g)| {
            while spans.peek().is_some_and(|(range, _, _)| range.end <= at) { spans.next(); }
            let style = spans.peek().filter(|(range, _, _)| range.contains(&at))
                .map_or("", |(_, token, invalid)| decor.color(*token, *invalid));
            (at, g, style)
        }).peekable();
        let reuse = redraw && !resized && self.prompt == prompt.styled && self.git_label == decor.git
            && self.origin_row + self.shown.row < height && !self.layout.is_empty();
        let mut keep = 0;
        if reuse {
            // Compare whole graphemes, including their syntax color. A new
            // combining mark can change the cluster just before the edit.
            for pair in self.layout.windows(2) {
                let Some(&(at, g, style)) = clusters.peek() else { break };
                let old = pair[0];
                if old.byte != at || old.style != style || &self.painted[at..pair[1].byte] != g
                {
                    break;
                }
                keep += 1;
                clusters.next();
            }
        }
        let mut end = if reuse { self.layout[keep].before } else { Position::default() };
        self.layout.truncate(keep);
        if redraw {
            if resized {
                let offset = Self::cursor_offset(prompt, line, width, decor.git.as_deref());
                self.origin_row = Self::resized_origin(row, self.origin_row, offset.row, height);
            } else {
                self.origin_row = self.origin_row.min(height - 1);
            }
            let first = Position { row: self.origin_row + end.row, col: end.col.min(width - 1) };
            Self::move_to(&mut out, Position { row, col: 0 }, first);
            // A full row's virtual end is one cell past the physical cursor.
            // Erasing there would remove its last character.
            if end.col < width { out.push_str("\x1b[K"); }
            // Bound erasure to the edit, accounting for old rows reflowing
            // when the host narrows. Do not erase to the end of the screen.
            let mut last = self.shown.row;
            if resized {
                let cells = last * old_width + self.shown.col;
                last = last.max(cells.saturating_sub(1) / width).max(row.saturating_sub(self.origin_row));
            }
            let rows = last.min(height - 1 - self.origin_row).saturating_sub(end.row);
            if rows > 0 {
                out.push('\r');
                for _ in 0..rows { out.push_str("\x1b[B\x1b[K"); }
                let _ = write!(out, "\x1b[{}A\x1b[{}G", rows, first.col + 1);
            }
        } else {
            self.origin_row = row;
        }
        if !reuse {
            out.push_str(&prompt.styled.replace("\r\n", "\n").replace('\n', "\r\n"));
            end = Position::from_prompt(&prompt.plain, width);
            if let Some(git) = &decor.git {
                for g in git.graphemes(true) { end.advance(g, width, &mut out); }
            }
            out.push_str(&std::mem::take(&mut self.marker));
            self.prompt.clone_from(&prompt.styled);
        }
        // Wrapped previews and measured clusters need multiple writes.
        // Preserve an already hidden cursor and restore visibility on return.
        let preview = self.decorated || decor.ghost.is_some() || !decor.menu.is_empty();
        let mut hidden = None;
        let mut measured = true;
        let mut color = "";
        for (at, g, next) in clusters {
            let start = if end.wraps(g, width) {
                Position { row: end.row + 1, col: 0 }
            } else {
                end
            };
            self.layout.push(Stop { byte: at, before: end, cursor: start, style: next });
            if color != next {
                out.push_str(if next.is_empty() { "\x1b[0m" } else { next });
                color = next;
            }
            end.advance(g, self.width, &mut out);
            if g.chars().nth(1).is_some() && !g.contains(['\r', '\n']) {
                // Console hosts can charge cells for combining marks and ZWJ
                // sequences differently. Keep the cluster intact and use the
                // column the host actually moved to for the rest of this draw.
                if preview && hidden.is_none() { hidden = self.console.hide_cursor(); }
                self.console.write(&out);
                out.clear();
                if let Some(g) = self.console.geometry().filter(|g| g.width == width && g.height == height) {
                    end.row = g.row.saturating_sub(self.origin_row);
                    end.col = g.col;
                } else {
                    // Keep the estimated grapheme position for this frame.
                    // A missing reading is not evidence that we moved to 0,0.
                    measured = false;
                }
            }
        }
        self.layout.push(Stop::end(line.text.len(), end));
        self.painted.clone_from(&line.text);
        if !color.is_empty() { out.push_str("\x1b[0m"); }
        let mut shown = end;
        self.git_label.clone_from(&decor.git);
        self.decorated = decor.ghost.is_some() || !decor.menu.is_empty();
        if let Some(ghost) = &decor.ghost {
            // Without color the brackets still distinguish a suggestion from input.
            if decor.colors.is_some() { out.push_str("\x1b[90m"); }
            else { shown.advance("‹", width, &mut out); }
            for g in ghost.graphemes(true).take(512) {
                shown.advance(g, width, &mut out);
                if shown.row >= end.row + height.saturating_sub(2).clamp(1, 4) { break; }
            }
            if decor.colors.is_some() { out.push_str("\x1b[0m"); }
            else { shown.advance("›", width, &mut out); }
        }
        let column = decor.menu.iter().filter(|(_,n)| !n.is_empty()).map(|(l,_)| l.width()).max().unwrap_or(0);
        for (i, (label, note)) in decor.menu.iter().enumerate() {
            // Recompute at paint time, including after resize. Never truncate
            // the insertion text or show a partial description.
            let show_note = !note.is_empty() && 4 + column + note.width() < width;
            let gap = if show_note { " ".repeat(2 + column - label.width()) } else { String::new() };
            let extra = if show_note { note.as_str() } else { "" };
            shown.advance("\n", width, &mut out);
            if i == decor.selected && decor.colors.is_some() { out.push_str("\x1b[7m"); }
            let prefix = if i == decor.selected {
                if decor.correction { "? " } else { "> " }
            } else { "  " };
            let mut cells = 0;
            for g in prefix.graphemes(true).chain(label.graphemes(true))
                .chain(gap.graphemes(true)).chain(extra.graphemes(true)) {
                let n = g.width();
                if cells + n >= width { break; }
                shown.advance(g, width, &mut out);
                cells += n;
            }
            if i == decor.selected && decor.colors.is_some() { out.push_str("\x1b[0m"); }
        }
        let target = self.layout.binary_search_by_key(&line.cursor, |s| s.byte)
            .map_or(end, |i| self.layout[i].cursor);
        // Don't expose the end of a suggestion between WriteConsoleW and
        // a cursor query. A short single-row edit needs only one write.
        if measured && reuse && shown.row == 0 && shown.col < width && target.row == 0
            && (decor.ghost.is_some() || line.cursor != line.text.len())
        {
            let before_move = out.len();
            Self::move_to(&mut out, shown, target);
            if Console::fits_one_write(&out) {
                self.console.write(&out);
                self.end = end;
                self.shown = shown;
                self.pos = target;
                return;
            }
            out.truncate(before_move);
        }
        let _hidden = hidden.or_else(|| {
            if preview { self.console.hide_cursor() } else { None }
        });
        self.console.write(&out);
        let Some(g) = self.console.geometry().filter(|g| g.width == width && g.height == height) else {
            // A resize may race the write. Do not move against stale coordinates.
            self.shown = shown;
            self.end = end;
            self.pos = target;
            self.layout.clear();
            return;
        };
        let (live_column, live_end_row) = (g.col, g.row);
        let at_end_without_preview = line.cursor == line.text.len()
            && decor.ghost.is_none()
            && decor.menu.is_empty();
        // A menu or suggestion can scroll the input up even when the
        // input itself fits. Anchor the next redraw to the visible prompt.
        if self.decorated && self.origin_row + shown.row >= height {
            self.origin_row = live_end_row.saturating_sub(shown.row);
        }
        if at_end_without_preview {
            // Hosts may scroll the entire edit up when the last row fills.
            self.origin_row = self.origin_row.min(live_end_row.saturating_sub(end.row));
            end = Position { row: live_end_row.saturating_sub(self.origin_row), col: live_column };
            self.layout.last_mut().unwrap().cursor = end;
        }
        self.end = end;
        self.shown = shown;
        if !measured { self.layout.clear(); }
        self.pos = if at_end_without_preview { end } else { target };
        if !at_end_without_preview {
            out.clear();
            Self::move_to(&mut out, Position { row: live_end_row, col: live_column }, Position {
                row: (self.origin_row + self.pos.row).min(height - 1),
                col: self.pos.col.min(width - 1),
            });
            self.console.write(&out);
        }
    }

    // Input may already be queued when the host reflows the buffer.
    // Validate the cursor and both dimensions in one host round trip.
    fn layout_current(&mut self) -> bool {
        if !self.pos.matches(self.console.geometry(), self.width, self.height, self.origin_row) {
            self.layout.clear();
        }
        !self.layout.is_empty()
    }

    fn append(&mut self, c: char) -> bool {
        let output = self.output.clone();
        let frame = output.as_ref().map(|o| o.lock());
        if frame.as_ref().is_some_and(|f| f.dirty) { return false; }
        if self.pos != self.end
            || !c.is_ascii_graphic() && c != ' '
            || self.pos.col + 1 >= self.width
            || !self.layout_current()
        {
            return false;
        }
        let mut buf = [0u8; 4];
        self.console.write(c.encode_utf8(&mut buf));
        self.pos.col += 1;
        self.end = self.pos;
        self.shown = self.pos;
        self.painted.push(c);
        self.layout.push(Stop::end(self.painted.len(), self.pos));
        true
    }

    fn end_line(&mut self, prompt: &Prompt, line: &Buffer, suffix: &str) {
        let output = self.output.clone();
        let mut frame = output.as_ref().map(|o| o.lock());
        let dirty = frame.as_ref().is_some_and(|f| f.dirty);
        if self.decorated || dirty || !self.layout_current() {
            if dirty && self.console.column() != 0 { self.console.write("\r\n"); }
            if let Some(g) = paint_geometry(&mut self.layout, || self.console.geometry()) {
                if !self.pos.matches(Some(g), self.width, self.height, self.origin_row) {
                    self.layout.clear();
                }
                let decor = Decor { git: self.git_label.clone(), ..Default::default() };
                self.draw_inner(prompt, line, !dirty, &decor, g.width, g.row, g.height);
            } else {
                // Do not move relative to stale coordinates on terminal loss.
                self.pos = self.end;
            }
        }
        if let Some(frame) = &mut frame { frame.origin = None; frame.dirty = false; }
        let mut out = String::new();
        if self.pos != self.end {
            Self::move_to(&mut out, self.pos, self.end);
        }
        out.push_str(suffix);
        out.push_str("\r\n");
        self.console.write(&out);
        self.pos = Position::default();
        self.end = self.pos;
    }
}

#[derive(Default)]
pub(super) struct KillRing(VecDeque<String>);

impl KillRing {
    fn save(&mut self, text: &str, merge: bool, backward: bool) {
        if merge {
            if let Some(last) = self.0.front_mut() {
                if backward { last.insert_str(0, text); } else { last.push_str(text); }
                return;
            }
        }
        const CAPACITY: usize = 32;
        self.0.truncate(CAPACITY - 1);
        self.0.push_front(text.to_owned());
    }
}

enum LastEdit {
    Kill,
    // Exact byte range, since inserting text may join adjacent graphemes.
    Yank(std::ops::Range<usize>),
}

fn remember(undo: &mut VecDeque<Buffer>, line: &Buffer) {
    let mut snapshot = if undo.len() == 48 {
        undo.pop_front().unwrap()
    } else {
        Buffer::default()
    };
    snapshot.text.clone_from(&line.text);
    snapshot.cursor = line.cursor;
    snapshot.accepted.clone_from(&line.accepted);
    undo.push_back(snapshot);
}

pub(super) fn read(console: &Console, prompt: &Prompt, sh: &mut Shell, io: &Io, initial: &str,
    command_line: bool, settings: Settings, mut session: Option<&mut Session>, continued: bool, kills: &mut KillRing,
) -> Option<Input> {
    let _editing = console.edit(settings.paste)?;
    let notify = sh.opts.notify && session.is_some() && !sh.jobs.list.is_empty();
    let wake = if settings.needs_event() || notify || command_line {
        session.as_mut().and_then(|s| s.wake()).cloned()
    } else { None };
    if let Some(s) = &mut session { s.begin_edit(); s.collect(); }
    let capture = if settings.async_output || notify {
        console.output_fds().zip(wake.clone()).map(|((err, out), wake)| Capture::new(err, out, wake))
    } else { None };
    let git = (settings.git && !continued && wake.is_some()).then(|| GitKey::new(sh));
    let rank_mode = sh.get_str("FSH_COMPLETION_RANK").unwrap_or_default();
    let mut features = Features {
        settings, session, git, git_requested: false, skip_suggestion: false, menu: None, ghost: None,
    };
    let mut paste = Paste::default();
    let mut replay = VecDeque::new();
    let mut line = Buffer::default();
    line.replace(initial);
    let mut undo = VecDeque::new();
    let mut last_edit = None;
    let mut history = None;
    let mut index = None;
    let mut draft = Buffer::default();
    let mut search: Option<(String, usize, Buffer)> = None;
    let mut pending_steps = 0isize;
    let mut key_prefix = Vec::new();
    let mut literal = false;
    let mut high = None;
    let vi = sh.opts.edit_mode == super::EditMode::Vi;
    let mut vi_command = false;
    let mut screen = Screen {
        console,
        pos: Position::default(),
        end: Position::default(),
        width: 0, // Initialized by the first draw under the output lock.
        height: 0,
        origin_row: 0,
        output: capture.as_ref().map(Capture::output),
        marker: settings.integration.map_or_else(String::new, |host| host.after_prompt(continued).into()),
        decorated: false,
        shown: Position::default(),
        git_label: None,
        layout: Vec::new(),
        painted: String::new(),
        prompt: String::new(),
    };
    if console.column() != 0 {
        console.write("\r\n");
    }
    if let Some(host) = settings.integration { console.write(&host.prompt(&sh.cwd, continued)); }
    features.draw(&mut screen, prompt, &line, sh, false, true);
    let mut poll = notify && capture.is_some();
    let mut last_poll = std::time::Instant::now();
    loop {
        let (key, c, count) = if let Some(key) = replay.pop_front() { key } else {
        // Only arm a timer while visible jobs exist. Route notices through the
        // same wake/redraw path as asynchronous shell output, including search.
        if poll && last_poll.elapsed().as_millis() >= 80 {
            sh.jobs.notify_completed(io, true);
            poll = sh.jobs.list.iter().any(|e| !e.procsub);
            last_poll = std::time::Instant::now();
        }
        let paste_ms = if settings.paste { paste.timeout() } else { u32::MAX };
        let timeout = if poll { paste_ms.min(80) } else { paste_ms };
        let mut event = console.input(wake.as_ref().map(|w| w.handle()), timeout);
        if settings.menu && features.menu.is_none() {
            if let Event::Key(key, 13 | 10, count) = event {
                match features.session.as_mut().and_then(|s| s.enter_after_tab()) {
                    Some(true) => {
                        // Process the completion before dispatching this Enter.
                        replay.push_front((key, '\r', count));
                        event = Event::Wake;
                    }
                    Some(false) => continue,
                    None => {}
                }
            }
        }
        let (key, unit, count) = match event {
            Event::Key(k, ch, n) => (k, ch, n),
            Event::Interrupt => {
                screen.end_line(prompt, &line, "^C");
                return Some(Input::Interrupt);
            }
            Event::Signal => return Some(Input::Signal),
            Event::Eof => return Some(Input::Eof),
            event @ (Event::Wake | Event::Resize) => {
                // A shrink followed by a grow can leave the original width
                // but different line breaks. Repaint the full edit in that case.
                if matches!(event, Event::Resize) { screen.layout.clear(); }
                if let Some(session) = &mut features.session {
                    session.collect();
                    if let Some(message) = session.cache.local_rules.warning() {
                        screen.end_line(prompt, &line, "");
                        console.write(&message);
                        console.write("\r\n");
                    }
                    let result = session.take_completion(&line.text, line.cursor);
                    if matches!(result, Some(None)) {
                        features.menu = None;
                        pending_steps = 0;
                    }
                    if let Some(Some(mut matches)) = result {
                        last_edit = None;
                        if !settings.menu {
                            let (start, insert, labels) = super::completion::display(matches);
                            if line.text[start..line.cursor] != insert {
                                remember(&mut undo, &line);
                                line.text.replace_range(start..line.cursor, &insert);
                                line.cursor = start + insert.len();
                                line.align_cursor();
                            }
                            if !labels.is_empty() {
                                screen.end_line(prompt, &line, "");
                                console.write(&labels.join("  "));
                                console.write("\r\n");
                                features.draw(&mut screen, prompt, &line, sh, false, !vi_command);
                                continue;
                            }
                        } else {
                            if matches.filter.is_some() && matches.candidates.first().is_some_and(|c| c.source == "builtin") {
                                session.preferences.order(&rank_mode, &mut matches.candidates);
                            }
                            if let Some(mut menu) = Menu::open(matches, features.menu.as_ref(), line.cursor) {
                                let steps = std::mem::take(&mut pending_steps);
                                if features.menu.is_none() && menu.visible.len() == 1 && !menu.matches.correction
                                    && menu.choice().source != "project" && !menu.weak() {
                                    remember(&mut undo, &line);
                                    let choice = menu.choice();
                                    line.text.replace_range(choice.range.start..line.cursor, &choice.insert);
                                    line.cursor = choice.range.start + choice.insert.len();
                                    line.align_cursor();
                                } else {
                                    menu.step(steps);
                                    features.menu = Some(menu);
                                }
                            }
                        }
                    }
                }
                if let Some((query, ..)) = &search {
                    let name = format!("(reverse-i-search)[{}] ", query);
                    features.draw(&mut screen, &Prompt { plain: name.clone(), styled: name },
                        &line, sh, true, false);
                } else {
                    features.draw(&mut screen, prompt, &line, sh, true, !vi_command);
                }
                continue;
            }
            Event::Timeout if timeout < paste_ms => continue,
            Event::Timeout => {
                if let Action::Key(key) = paste.expire() { replay.push_back(key); }
                continue;
            }
            Event::Other => continue,
        };
        // ReadConsoleInputW returns UTF-16 code units; combine surrogate pairs
        // before editing so they never become separate cursor stops.
        if unit == 0 && !matches!(key, 0x21..=0x28 | 0x2e) {
            continue;
        }
        let decoded = if (0xd800..=0xdbff).contains(&unit) {
            high = Some(unit);
            continue;
        } else if (0xdc00..=0xdfff).contains(&unit) {
            high.take()
                .and_then(|h| char::decode_utf16([h, unit]).next()?.ok())
        } else {
            high = None;
            char::from_u32(u32::from(unit))
        };
        let Some(c) = decoded else { continue };
        if settings.paste {
            if c == '\x1b' {
                if let Some(session) = &mut features.session { session.invalidate_completion(); }
            }
            match paste.key((key, c, count)) {
                Action::Key(key) => key,
                Action::Keys(keys) => {
                    if let [(_, '\x1b', _), (_, letter, n)] = keys.as_slice() {
                        if letter.is_ascii_alphabetic() && !vi {
                            replay.push_back((META, *letter, *n));
                            continue;
                        }
                    }
                    replay.extend(keys);
                    continue;
                }
                Action::Insert(text) => {
                    key_prefix.clear();
                    last_edit = None;
                    if let Some((_, _, original)) = search.take() { line = original; }
                    if let Some(session) = &mut features.session { session.invalidate_completion(); }
                    features.menu = None;
                    literal = false;
                    vi_command = false;
                    remember(&mut undo, &line);
                    line.insert(&text);
                    features.draw(&mut screen, prompt, &line, sh, true, true);
                    continue;
                }
                Action::Wait => continue,
            }
        } else { (key, c, count) }
        };
        let previous_edit = last_edit.take();
        let c = if key == META { c.to_ascii_lowercase() } else { c };
        let mut filtering = None;
        if key != META && !vi_command && line.cursor == line.text.len()
            && (c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '\x08' | '\x7f'))
            && features.menu.as_ref().is_some_and(|m| !m.matches.correction && !m.matches.truncated
                && matches!(m.choice().source, "builtin" | "project" | "user" | "installed" | "generated"))
        {
            filtering = features.menu.take();
        }
        if let Some(menu) = &mut features.menu {
            if matches!(key, 0x0d | 0x1b) || matches!(c, '\r' | '\n' | '\x1b') {
                if let Some(s) = &mut features.session { s.invalidate_completion(); }
            }
            match (key, c) {
                (0x09, _) | (_, '\t') | (0x28 | 0x27, _) => {
                    menu.step(if key == BACK_TAB { -(count as isize) } else { count as isize });
                    // Refresh an open project menu on explicit Tab only. The
                    // new snapshot is reconciled with the current selection.
                    if (key == 0x09 || c == '\t') && menu.matches.candidates[0].source == "project" {
                        if let Some(s) = &mut features.session { s.complete(sh, io, &line.text, line.cursor); }
                    }
                }
                (0x26 | 0x25, _) => menu.step(-(count as isize)),
                (0x22, _) => menu.page(screen.menu_rows(), 1),
                (0x21, _) => menu.page(screen.menu_rows(), -1),
                (0x0d, _) | (_, '\r' | '\n') => {
                    remember(&mut undo, &line);
                    let choice = menu.choice();
                    if matches!(rank_mode.as_str(), "session" | "history") && choice.source == "builtin"
                        && matches!(choice.kind, "subcommand" | "option") {
                        line.accepted.push((choice.id.clone(), choice.range.start, choice.insert.clone()));
                    }
                    line.text.replace_range(choice.range.start..line.cursor, &choice.insert);
                    line.cursor = choice.range.start + choice.insert.len();
                    line.align_cursor();
                    features.menu = None;
                }
                (_, '\x1b') => features.menu = None,
                _ => {
                    features.menu = None;
                    features.draw(&mut screen, prompt, &line, sh, true, !vi_command && c != '\x03');
                    replay.push_front((key, c, count));
                    continue;
                }
            }
            features.draw(&mut screen, prompt, &line, sh, true, !vi_command);
            continue;
        }
        if filtering.is_some() { pending_steps = 0; }
        if c != '\t' && key != 0x09 {
            if let Some(session) = &mut features.session { session.invalidate_completion(); }
        }
        if let Some((query, from, original)) = &mut search {
            match c {
                '\r' | '\n' => {
                    screen.end_line(prompt, &line, "");
                    line.text.push('\n');
                    return Some(Input::Line(line.text));
                }
                '\x1b' | '\x07' => {
                    line = original.clone();
                    search = None;
                    features.skip_suggestion = true;
                    features.draw(&mut screen, prompt, &line, sh, true, !vi_command);
                    continue;
                }
                '\x08' | '\x7f' => {
                    if let Some((i, _)) = query.grapheme_indices(true).next_back() {
                        query.truncate(i);
                    }
                    *from = usize::MAX;
                }
                '\x12' => {}
                c if !c.is_control() => {
                    query.push(c);
                    *from = usize::MAX;
                }
                '\x03' => {
                    screen.end_line(prompt, &line, "^C");
                    return Some(Input::Interrupt);
                }
                _ => continue,
            }
            let entries = history.get_or_insert_with(|| super::history::entries(sh));
            if let Some((i, text)) = entries
                .iter()
                .enumerate()
                .take(*from)
                .rev()
                .find(|(_, s)| s.contains(query.as_str()))
            {
                *from = i;
                line.replace(text);
            } else if c != '\x12' {
                line = original.clone();
            }
            let name = format!("(reverse-i-search)[{}] ", query);
            let search_prompt = Prompt {
                plain: name.clone(),
                styled: name,
            };
            screen.draw(&search_prompt, &line, true);
            continue;
        }
        if literal {
            literal = false;
            if c == '\t' || !c.is_control() {
                remember(&mut undo, &line);
                line.insert(c.encode_utf8(&mut [0; 4]));
                features.draw(&mut screen, prompt, &line, sh, true, !vi_command);
            }
            continue;
        }
        let (key, c) = if let Some(binding) = sh.rare.as_ref().and_then(|r| r.keymaps.mapped(vi, vi_command, &mut key_prefix, super::keymap::Key(key, c))) {
            if filtering.take().is_some() {
                features.draw(&mut screen, prompt, &line, sh, true, !vi_command);
            }
            let Some(super::keymap::Key(key, c)) = binding else { continue };
            (key, c)
        } else if vi && c == '\x1b' {
            if !vi_command { line.cursor = line.previous(); }
            vi_command = true;
            features.draw(&mut screen, prompt, &line, sh, true, !vi_command);
            continue;
        } else if vi_command && key != META && key != 0x0d && !c.is_control() {
            match c {
                'h' => (0, '\x02'), 'l' => (0, '\x06'), '0' => (0, '\x01'), '$' => (0, '\x05'),
                'x' => (0x2e, '\0'), 'X' => (0, '\x08'), 'u' => (0, '\x1f'), 'D' => (0, '\x0b'),
                'j' => (0, '\x0e'), 'k' => (0, '\x10'),
                'i' | 'a' | 'I' | 'A' => {
                    vi_command = false;
                    line.cursor = match c { 'a' => line.next(), 'A' => line.text.len(), 'I' => 0, _ => line.cursor };
                    features.draw(&mut screen, prompt, &line, sh, true, !vi_command);
                    continue;
                }
                'w' | 'b' => {
                    for _ in 0..count {
                        if c == 'w' {
                            let tail = &line.text[line.cursor..];
                            let white = tail.find(char::is_whitespace).unwrap_or(tail.len());
                            line.cursor += white + tail[white..].len() - tail[white..].trim_start_matches(char::is_whitespace).len();
                        } else {
                            let head = line.text[..line.cursor].trim_end_matches(char::is_whitespace);
                            line.cursor = head.rfind(char::is_whitespace).map_or(0, |i| i + head[i..].chars().next().unwrap().len_utf8());
                        }
                        line.align_cursor();
                    }
                    if line.cursor == line.text.len() { line.cursor = line.previous(); }
                    features.draw(&mut screen, prompt, &line, sh, true, !vi_command);
                    continue;
                }
                _ => continue,
            }
        } else { (key, c) };
        features.skip_suggestion = false;
        match (key, c) {
            (_, '\r' | '\n') | (0x0d, _) => {
                screen.end_line(prompt, &line, "");
                line.submit(&mut features.session, &rank_mode);
                line.text.push('\n');
                return Some(Input::Line(line.text));
            }
            (_, '\x03') => {
                if sh.traps.get("INT").is_some_and(String::is_empty) {
                    continue;
                }
                screen.end_line(prompt, &line, "^C");
                return Some(Input::Interrupt);
            }
            (_, '\x04' | '\x1a') if line.text.is_empty() => {
                screen.end_line(prompt, &line, "");
                return Some(Input::Eof);
            }
            (META, 'b' | 'f') => line.cursor = line.word_edge(c == 'f', count),
            (META, 'd') | (_, '\x15' | '\x0b' | '\x17') => {
                let edge = match c {
                    'd' => line.word_edge(true, count),
                    '\x15' => 0,
                    '\x0b' => line.text.len(),
                    _ => line.text[..line.cursor].grapheme_indices(true).rev()
                        .skip_while(|(_, g)| g.starts_with(char::is_whitespace))
                        .find(|(_, g)| g.starts_with(char::is_whitespace))
                        .map_or(0, |(i, g)| i + g.len()),
                };
                let start = edge.min(line.cursor);
                let end = edge.max(line.cursor);
                if start == end { continue; }
                remember(&mut undo, &line);
                kills.save(&line.text[start..end], matches!(previous_edit, Some(LastEdit::Kill)), edge < line.cursor);
                line.remove(start, end);
                last_edit = Some(LastEdit::Kill);
            }
            (_, '\x19') | (META, 'y') => {
                if kills.0.is_empty() { continue; }
                let range = if key == META {
                    let Some(LastEdit::Yank(range)) = previous_edit else { continue };
                    kills.0.rotate_left(1);
                    range
                } else {
                    remember(&mut undo, &line);
                    line.cursor..line.cursor
                };
                let text = &kills.0[0];
                let start = range.start;
                line.text.replace_range(range, text);
                line.cursor = start + text.len();
                last_edit = Some(LastEdit::Yank(start..line.cursor));
                line.align_cursor();
            }
            (META, _) => continue,
            (0x25, _) | (_, '\x02') => {
                for _ in 0..count {
                    line.cursor = line.previous();
                }
            }
            (0x27, _) | (_, '\x06') => {
                if key == 0x27 && line.cursor == line.text.len() && !vi_command {
                    if let Some(ghost) = features.ghost.take() {
                        remember(&mut undo, &line);
                        line.insert(&ghost);
                        features.draw(&mut screen, prompt, &line, sh, true, true);
                        continue;
                    }
                }
                for _ in 0..count {
                    line.cursor = line.next();
                }
            }
            (0x24, _) | (_, '\x01') => line.cursor = 0,
            (0x23, _) | (_, '\x05') => line.cursor = line.text.len(),
            (_, '\x08' | '\x7f') | (0x08, _) => {
                remember(&mut undo, &line);
                for _ in 0..count {
                    let start = line.previous();
                    line.remove(start, line.cursor);
                }
            }
            (0x2e, _) | (_, '\x04') => {
                remember(&mut undo, &line);
                for _ in 0..count {
                    let end = line.next();
                    line.remove(line.cursor, end);
                }
            }
            (_, '\x0c') => {
                console.write("\x1b[2J\x1b[H");
                features.draw(&mut screen, prompt, &line, sh, false, !vi_command);
                continue;
            }
            (_, '\x1f') => {
                if let Some(previous) = undo.pop_back() {
                    line = previous;
                    index = None;
                }
            }
            (_, '\x16') => {
                literal = true;
                continue;
            }
            (0x26 | 0x28, _) | (_, '\x10' | '\x0e') => {
                let entries = history.get_or_insert_with(|| super::history::entries(sh));
                let up = key == 0x26 || c == '\x10';
                if entries.is_empty() {
                    continue;
                }
                let from = index.unwrap_or(entries.len());
                if index.is_none() {
                    if !up { continue; }
                    remember(&mut undo, &line);
                    draft = line.clone();
                }
                let to = if up {
                    from.saturating_sub(1)
                } else {
                    (from + 1).min(entries.len())
                };
                index = (to < entries.len()).then_some(to);
                if let Some(i) = index {
                    line.replace(&entries[i]);
                } else {
                    line = draft.clone();
                }
            }
            (_, '\x12') => {
                search = Some((String::new(), usize::MAX, line.clone()));
                let name = "(reverse-i-search)[] ".to_owned();
                screen.draw(
                    &Prompt {
                        plain: name.clone(),
                        styled: name,
                    },
                    &line,
                    true,
                );
                continue;
            }
            (_, '\t') | (0x09, _) => {
                if settings.menu && wake.is_some() {
                    if let Some(session) = &mut features.session {
                        // Key events can outrun the worker. Apply all queued
                        // navigation once to the first result for this line.
                        let steps = if key == BACK_TAB { -(count as isize) } else { count as isize };
                        if session.completion_pending() {
                            pending_steps = pending_steps.saturating_add(steps);
                        } else {
                            pending_steps = if steps > 0 { steps - 1 } else { steps };
                            session.complete(sh, io, &line.text, line.cursor);
                        }
                    }
                    continue;
                }
                let completed = super::completion::complete(features.session.as_deref_mut(), sh, io, &line.text, line.cursor, command_line);
                if let Some(message) = features.session.as_ref().and_then(|s| s.cache.local_rules.warning()) {
                    screen.end_line(prompt, &line, "");
                    console.write(&message);
                    console.write("\r\n");
                    features.draw(&mut screen, prompt, &line, sh, false, !vi_command);
                }
                if let Some((start, insert, candidates)) = completed {
                    remember(&mut undo, &line);
                    line.text.replace_range(start..line.cursor, &insert);
                    line.cursor = start + insert.len();
                    line.align_cursor();
                    if !candidates.is_empty() {
                        screen.end_line(prompt, &line, "");
                        console.write(&candidates.join("  "));
                        console.write("\r\n");
                        features.draw(&mut screen, prompt, &line, sh, false, !vi_command);
                        continue;
                    }
                } else {
                    continue;
                }
            }
            (_, c) if !c.is_control() && c != '\0' => {
                remember(&mut undo, &line);
                let at_end = line.cursor == line.text.len();
                for _ in 0..count {
                    line.insert(c.encode_utf8(&mut [0; 4]));
                }
                if filtering.is_none() && at_end && count == 1 && !settings.highlight && !settings.suggest && screen.append(c) {
                    continue;
                }
            }
            _ => continue,
        }
        if vi_command && line.cursor == line.text.len() { line.cursor = line.previous(); }
        if let Some(mut menu) = filtering {
            if menu.filter(&line) { features.menu = Some(menu); }
        }
        let horizontal_move = matches!((key, c), (0x25 | 0x27, _) | (META, 'b' | 'f')) || matches!(c, '\x02' | '\x06');
        if horizontal_move
            && !screen.decorated
            && features.ghost.is_none()
            && features.menu.is_none()
            && screen.move_cursor_only(&line)
        {
            continue;
        }
        features.draw(&mut screen, prompt, &line, sh, true, !vi_command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_geometry_invalidates_even_when_retry_restores_the_same_width() {
        let g = Geometry { width: 12, height: 8, row: 2, col: 1 };
        let mut layout = vec![Stop::end(0, Position::default())];
        let mut readings = [Some(g), None, Some(g), None, None].into_iter();
        let mut query = || readings.next().unwrap();
        assert!(paint_geometry(&mut layout, &mut query).is_some());
        assert_eq!(layout.len(), 1);
        assert_eq!(paint_geometry(&mut layout, &mut query).unwrap().width, 12);
        assert!(layout.is_empty());
        layout.push(Stop::end(0, Position::default()));
        assert!(paint_geometry(&mut layout, &mut query).is_none());
        assert!(layout.is_empty());
    }

    #[test]
    fn cached_position_requires_live_geometry_and_cursor() {
        let pos = Position { row: 1, col: 4 };
        let g = Geometry { width: 20, height: 8, row: 3, col: 4 };
        let valid = |live| pos.matches(live, 20, 8, 2);
        assert!(valid(Some(g)));
        assert!(!valid(None));
        assert!(!valid(Some(Geometry { width: 16, ..g })));
        assert!(!valid(Some(Geometry { height: 6, ..g })));
        assert!(!valid(Some(Geometry { row: 2, ..g })));
        assert!(!valid(Some(Geometry { col: 3, ..g })));
    }

    #[test]
    fn undo_retains_last_48_edits_across_wraparound() {
        let mut undo = VecDeque::new();
        for i in 0..101 {
            let line = Buffer { text: format!("中{i}"), cursor: 3, ..Default::default() };
            remember(&mut undo, &line);
        }
        for i in (53..101).rev() {
            let line = undo.pop_back().unwrap();
            assert_eq!(line.text, format!("中{i}"));
            assert_eq!(line.cursor, 3);
        }
        assert!(undo.is_empty());
    }

    #[test]
    fn word_moves_preserve_graphemes_and_count_repeats() {
        let mut line = Buffer::default();
        line.replace("中e\u{301}👨‍👩‍👧‍👦/dir-name!");
        let end = line.text.len();
        assert_eq!(line.word_edge(false, 2), line.text.find("dir").unwrap());
        assert_eq!(line.word_edge(false, 3), 0);
        line.cursor = 0;
        assert_eq!(line.word_edge(true, 1), "中e\u{301}".len());
        assert_eq!(line.word_edge(true, 3), end - 1);
        assert_eq!(line.word_edge(true, 4), end);
    }

    #[test]
    fn positions_follow_clusters_and_cells() {
        let mut line = Buffer::default();
        line.replace("中e\u{301}👨‍👩‍👧‍👦");
        let cursor = line.previous();
        assert_eq!(&line.text[cursor..], "👨‍👩‍👧‍👦");
        line.cursor = cursor;
        assert_eq!(&line.text[line.previous()..line.cursor], "e\u{301}");
        let mut pos = Position::default();
        let mut out = String::new();
        for g in "ab中e\u{301}".graphemes(true) {
            pos.advance(g, 3, &mut out);
        }
        assert_eq!(out, "ab\r\n中\r\ne\u{301}");
        assert_eq!(pos, Position { row: 2, col: 1 });
        pos.advance("\t", 3, &mut out);
        assert_eq!(pos, Position { row: 2, col: 3 });
        assert!(out.ends_with("e\u{301}  "));
    }

    #[test]
    fn deletion_keeps_cursor_at_cluster_boundaries() {
        let mut line = Buffer::default();
        line.replace("🇨x🇳");
        let start = "🇨".len();
        line.remove(start, start + 1);
        assert_eq!(line.text, "🇨🇳");
        assert_eq!(line.cursor, line.text.len());
        assert_eq!(line.previous(), 0);
    }

    #[test]
    fn resized_origin_tracks_console_reflow() {
        let mut line = Buffer::default();
        line.replace("probe '0000000000000000000000000000000000000000 中文 e\u{301}🙂👨‍👩‍👧‍👦'");
        line.cursor = line.text.find("👨").unwrap();
        let prompt = Prompt {
            plain: "RC-ACCEPT> ".into(),
            styled: String::new(),
        };
        let narrow = Screen::cursor_offset(&prompt, &line, 23, None);
        let wide = Screen::cursor_offset(&prompt, &line, 85, None);
        assert_eq!(narrow, Position { row: 3, col: 0 });
        assert_eq!(wide, Position { row: 0, col: 67 });
        assert_eq!(Screen::resized_origin(8, 5, 0, 25), 5);
        assert_eq!(Screen::resized_origin(8, 5, 3, 25), 5);
        assert_eq!(Screen::resized_origin(8, 5, 6, 25), 2);
        assert_eq!(Screen::resized_origin(2, 8, 0, 25), 2);
    }
}
