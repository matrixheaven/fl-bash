use super::prompt::Prompt;
use super::terminal::{
    win::{Console, Event},
    Input,
};
use crate::shell::{Io, Shell};
use std::fmt::Write as _;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Default)]
struct Buffer {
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

    fn replace(&mut self, s: &str) {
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

struct Screen<'a> {
    console: &'a Console,
    pos: Position,
    end: Position,
    width: usize,
    origin_row: usize,
}

impl Screen<'_> {
    fn move_to(out: &mut String, from: Position, to: Position) {
        if to.row < from.row {
            let _ = write!(out, "\x1b[{}A", from.row - to.row);
        } else if to.row > from.row {
            let _ = write!(out, "\x1b[{}B", to.row - from.row);
        }
        let _ = write!(out, "\x1b[{}G", to.col + 1);
    }

    fn draw(&mut self, prompt: &Prompt, line: &Buffer, redraw: bool) {
        let (width, row, height) = self.console.row_geometry();
        self.width = width;
        let mut out = String::new();
        if redraw {
            self.origin_row = self.origin_row.min(height - 1);
            // The host can reflow the old edit on resize. Its live cursor row
            // supersedes the previous width's logical cursor offset.
            Self::move_to(&mut out, Position { row, col: 0 }, Position { row: self.origin_row, col: 0 });
            out.push_str("\x1b[J");
        } else {
            self.origin_row = row;
        }
        // Explicit CR keeps the prompt position stable even if the last command
        // did not end with a newline. The caller starts a fresh row in that case.
        out.push_str(&prompt.styled.replace("\r\n", "\n").replace('\n', "\r\n"));
        let mut end = Position::from_prompt(&prompt.plain, self.width);
        let mut target = end;
        for (at, g) in line.text.grapheme_indices(true) {
            if line.cursor == at {
                target = end;
                if end.wraps(g, self.width) {
                    target = Position {
                        row: end.row + 1,
                        col: 0,
                    };
                }
            }
            end.advance(g, self.width, &mut out);
            if g.chars().nth(1).is_some() && !g.contains(['\r', '\n']) {
                // Console hosts can charge cells for combining marks and ZWJ
                // sequences differently. Keep the cluster intact and use the
                // column the host actually moved to for the rest of this draw.
                self.console.write(&out);
                out.clear();
                let (column, live_row) = self.console.cursor_position();
                if live_row < self.origin_row + end.row {
                    self.origin_row = live_row.saturating_sub(end.row);
                } else {
                    end.row = live_row.saturating_sub(self.origin_row);
                }
                end.col = column;
            }
        }
        if line.cursor == line.text.len() {
            target = end;
        }
        self.pos = target;
        self.end = end;
        self.console.write(&out);
        let (_, live_end_row, _) = self.console.row_geometry();
        self.origin_row = live_end_row.saturating_sub(end.row);
        if target != end {
            out.clear();
            Self::move_to(&mut out, Position { row: live_end_row, col: 0 }, Position {
                row: (self.origin_row + target.row).min(height - 1),
                col: target.col.min(width - 1),
            });
            self.console.write(&out);
        }
    }

    fn append(&mut self, c: char) -> bool {
        if self.width != self.console.width()
            || self.pos != self.end
            || !c.is_ascii_graphic() && c != ' '
            || self.pos.col + 1 >= self.width
        {
            return false;
        }
        let mut buf = [0u8; 4];
        self.console.write(c.encode_utf8(&mut buf));
        self.pos.col += 1;
        self.end = self.pos;
        true
    }

    fn end_line(&mut self, suffix: &str) {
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

fn remember(undo: &mut Vec<Buffer>, line: &Buffer) {
    if undo.len() >= 48 {
        undo.remove(0);
    }
    undo.push(line.clone());
}

pub(super) fn read(console: &Console, prompt: &Prompt, sh: &Shell, io: &Io, initial: &str, command_line: bool) -> Option<Input> {
    let _editing = console.edit()?;
    let mut line = Buffer::default();
    line.replace(initial);
    let mut undo = Vec::new();
    let mut history = None;
    let mut index = None;
    let mut draft = Buffer::default();
    let mut search: Option<(String, usize)> = None;
    let mut literal = false;
    let mut high = None;
    let vi = sh.opts.edit_mode == super::EditMode::Vi;
    let mut vi_command = false;
    let mut screen = Screen {
        console,
        pos: Position::default(),
        end: Position::default(),
        width: console.width(),
        origin_row: 0,
    };
    if console.column() != 0 {
        console.write("\r\n");
    }
    screen.draw(prompt, &line, false);
    loop {
        let (key, unit, count) = match console.input() {
            Event::Key(k, ch, n) => (k, ch, n),
            Event::Interrupt => {
                screen.end_line("^C");
                return Some(Input::Interrupt);
            }
            Event::Signal => return Some(Input::Signal),
            Event::Eof => return Some(Input::Eof),
            Event::Resize => {
                screen.draw(prompt, &line, true);
                continue;
            }
            Event::Other => continue,
        };
        // ReadConsoleInputW returns UTF-16 code units; combine surrogate pairs
        // before editing so they never become separate cursor stops.
        if unit == 0 && !matches!(key, 0x23..=0x28 | 0x2e) {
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
        if let Some((query, from)) = &mut search {
            match c {
                '\r' | '\n' => {
                    screen.end_line("");
                    line.text.push('\n');
                    return Some(Input::Line(line.text));
                }
                '\x1b' | '\x07' => {
                    line = draft.clone();
                    search = None;
                    screen.draw(prompt, &line, true);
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
                    screen.end_line("^C");
                    return Some(Input::Interrupt);
                }
                _ => continue,
            }
            let entries = history.get_or_insert_with(super::history::entries);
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
                line = draft.clone();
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
                screen.draw(prompt, &line, true);
            }
            continue;
        }
        let (key, c) = if let Some(binding) = sh.rare.as_ref().and_then(|r| r.keymaps.mapped(vi, vi_command, super::keymap::Key(key, c))) {
            let Some(super::keymap::Key(key, c)) = binding else { continue };
            (key, c)
        } else if vi && c == '\x1b' {
            if !vi_command { line.cursor = line.previous(); }
            vi_command = true;
            screen.draw(prompt, &line, true);
            continue;
        } else if vi_command && key != 0x0d && !c.is_control() {
            match c {
                'h' => (0, '\x02'), 'l' => (0, '\x06'), '0' => (0, '\x01'), '$' => (0, '\x05'),
                'x' => (0x2e, '\0'), 'X' => (0, '\x08'), 'u' => (0, '\x1f'), 'D' => (0, '\x0b'),
                'j' => (0, '\x0e'), 'k' => (0, '\x10'),
                'i' | 'a' | 'I' | 'A' => {
                    vi_command = false;
                    line.cursor = match c { 'a' => line.next(), 'A' => line.text.len(), 'I' => 0, _ => line.cursor };
                    screen.draw(prompt, &line, true);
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
                    screen.draw(prompt, &line, true);
                    continue;
                }
                _ => continue,
            }
        } else { (key, c) };
        match (key, c) {
            (_, '\r' | '\n') | (0x0d, _) => {
                screen.end_line("");
                line.text.push('\n');
                return Some(Input::Line(line.text));
            }
            (_, '\x03') => {
                if sh.traps.get("INT").is_some_and(String::is_empty) {
                    continue;
                }
                screen.end_line("^C");
                return Some(Input::Interrupt);
            }
            (_, '\x04' | '\x1a') if line.text.is_empty() => {
                screen.end_line("");
                return Some(Input::Eof);
            }
            (0x25, _) | (_, '\x02') => {
                for _ in 0..count {
                    line.cursor = line.previous();
                }
            }
            (0x27, _) | (_, '\x06') => {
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
            (_, '\x15') => {
                remember(&mut undo, &line);
                line.remove(0, line.cursor);
            }
            (_, '\x0b') => {
                remember(&mut undo, &line);
                line.text.truncate(line.cursor);
            }
            (_, '\x17') => {
                remember(&mut undo, &line);
                let clusters = || line.text[..line.cursor].grapheme_indices(true).rev();
                let start = clusters()
                    .skip_while(|(_, g)| g.starts_with(char::is_whitespace))
                    .find(|(_, g)| g.starts_with(char::is_whitespace))
                    .map_or(0, |(i, g)| i + g.len());
                line.remove(start, line.cursor);
            }
            (_, '\x0c') => {
                console.write("\x1b[2J\x1b[H");
                screen.draw(prompt, &line, false);
                continue;
            }
            (_, '\x1f') => {
                if let Some(previous) = undo.pop() {
                    line = previous;
                }
            }
            (_, '\x16') => {
                literal = true;
                continue;
            }
            (0x26 | 0x28, _) | (_, '\x10' | '\x0e') => {
                let entries = history.get_or_insert_with(super::history::entries);
                let up = key == 0x26 || c == '\x10';
                if entries.is_empty() {
                    continue;
                }
                let from = index.unwrap_or(entries.len());
                if index.is_none() {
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
                draft = line.clone();
                search = Some((String::new(), usize::MAX));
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
                if let Some((start, insert, candidates)) =
                    super::completion::complete(sh, io, &line.text, line.cursor, command_line)
                {
                    remember(&mut undo, &line);
                    line.text.replace_range(start..line.cursor, &insert);
                    line.cursor = start + insert.len();
                    line.align_cursor();
                    if !candidates.is_empty() {
                        screen.end_line("");
                        console.write(&candidates.join("  "));
                        console.write("\r\n");
                        screen.draw(prompt, &line, false);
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
                if at_end && count == 1 && screen.append(c) {
                    continue;
                }
            }
            _ => continue,
        }
        if vi_command && line.cursor == line.text.len() { line.cursor = line.previous(); }
        screen.draw(prompt, &line, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
