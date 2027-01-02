//! What the buttons of the inspector do to the text.
//!
//! A note is Markdown and nothing else, so "make this a title" is a change in
//! the characters of a line. The functions that decide which characters are
//! plain text in, plain text out; `apply` is the only one that knows there is
//! a buffer.
//!
//! Every button is a switch: pressing it on what already is that way takes it
//! back. That is what people expect of bold, and it saves the "remove
//! heading" and "remove list" buttons.

use gtk4::prelude::*;

/// What a line can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Body,
    Heading(u8),
    Quote,
    Bullet,
    Number,
    Task,
}

/// Something to do where the cursor is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// Turn the lines of the selection into this.
    Line(Kind),
    /// Put the selection between two of these, or take them away.
    Mark(&'static str),
    Indent,
    Outdent,
    /// A block with an empty line on each side. The part between `start` and
    /// `end`, in characters, is left selected to be written over.
    Block {
        text: String,
        start: usize,
        end: usize,
    },
    /// The selected text inside a block of code, or an empty one.
    Code,
    /// Text in the line being written, after what is selected.
    Inline(String),
    /// A link to this note, read as the selected text if there is any.
    LinkTo(String),
    /// This text in the place of the old one, if that is still there.
    Over {
        from: i32,
        old: String,
        text: String,
    },
    /// `[[selection]]`, a link to another note of the vault.
    NoteLink,
}

/// One step of a nested list. Four columns is the one that works under a
/// numbered item as well as under a bullet.
const STEP: &str = "    ";

/// Split a line in its indent, what it is, and its text.
fn split(line: &str) -> (&str, Kind, &str) {
    let text = line.trim_start_matches([' ', '\t']);
    let indent = &line[..line.len() - text.len()];
    let hashes = text.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&hashes) {
        if let Some(rest) = text[hashes..].strip_prefix(' ') {
            return (indent, Kind::Heading(hashes as u8), rest);
        }
        if text.len() == hashes {
            return (indent, Kind::Heading(hashes as u8), "");
        }
    }
    if let Some(rest) = text.strip_prefix('>') {
        return (indent, Kind::Quote, rest.strip_prefix(' ').unwrap_or(rest));
    }
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = text.strip_prefix(bullet) {
            for boxed in ["[ ] ", "[x] ", "[X] "] {
                if let Some(rest) = rest.strip_prefix(boxed) {
                    return (indent, Kind::Task, rest);
                }
            }
            return (indent, Kind::Bullet, rest);
        }
    }
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits) {
        for dot in [". ", ") "] {
            if let Some(rest) = text[digits..].strip_prefix(dot) {
                return (indent, Kind::Number, rest);
            }
        }
    }
    (indent, Kind::Body, text)
}

fn is_list(kind: Kind) -> bool {
    matches!(kind, Kind::Bullet | Kind::Number | Kind::Task)
}

/// Turn whole lines into `kind`, or into plain text if they all are already.
/// Empty lines between others stay empty; a single empty line gets the mark,
/// because pressing "List" before writing is a way to start one.
pub fn restyle(lines: &str, kind: Kind) -> String {
    let all: Vec<&str> = lines.split('\n').collect();
    let alone = all.len() == 1;
    let written = |line: &&str| alone || !line.trim().is_empty();
    let already = all
        .iter()
        .filter(|l| written(l))
        .all(|l| split(l).1 == kind);
    let kind = if already { Kind::Body } else { kind };
    let mut number = 0;
    let done: Vec<String> = all
        .iter()
        .map(|line| {
            if !written(line) {
                return line.to_string();
            }
            let (indent, was, text) = split(line);
            // Only a list goes inside a list. The same indent in front of
            // plain text would make it a block of code.
            let indent = if is_list(kind) && is_list(was) {
                indent
            } else {
                ""
            };
            let mark = match kind {
                Kind::Body => String::new(),
                Kind::Heading(level) => format!("{} ", "#".repeat(level as usize)),
                Kind::Quote => "> ".to_string(),
                Kind::Bullet => "- ".to_string(),
                Kind::Task => "- [ ] ".to_string(),
                Kind::Number => {
                    number += 1;
                    format!("{number}. ")
                }
            };
            format!("{indent}{mark}{text}")
        })
        .collect();
    done.join("\n")
}

/// Move the items of a list one level in or out. Lines that are not in a list
/// have no level, and stay.
pub fn shift(lines: &str, inwards: bool) -> String {
    let done: Vec<String> = lines
        .split('\n')
        .map(|line| {
            let (indent, kind, _) = split(line);
            if !is_list(kind) {
                return line.to_string();
            }
            if inwards {
                return format!("{STEP}{line}");
            }
            let cut = if indent.starts_with('\t') {
                1
            } else {
                indent
                    .bytes()
                    .take(STEP.len())
                    .take_while(|b| *b == b' ')
                    .count()
            };
            line[cut..].to_string()
        })
        .collect();
    done.join("\n")
}

/// Whether a run of `run` equal characters holds `mark`. `*` and `**` share
/// their character: a run of two is bold and not italic, one of three is both.
fn holds(run: usize, mark: &str) -> bool {
    match mark {
        "*" => run == 1 || run == 3,
        _ => run >= mark.len(),
    }
}

/// Whether `text` starts and ends with `mark`.
fn wrapped(text: &str, mark: &str) -> bool {
    let c = mark.chars().next().unwrap_or('*');
    let head = text.chars().take_while(|x| *x == c).count();
    let tail = text.chars().rev().take_while(|x| *x == c).count();
    text.len() > 2 * mark.len() && holds(head, mark) && holds(tail, mark)
}

/// The result of pressing a mark button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    /// Characters to take from each side of the selection, which are the
    /// marks that were around it.
    pub eat: usize,
    pub text: String,
    /// What to leave selected, in characters of `text`.
    pub start: usize,
    pub end: usize,
}

/// Put `mark` around `selected`, or take it away if it is there, inside the
/// selection or just outside. `before` and `after` are the rest of the line.
pub fn mark(before: &str, selected: &str, after: &str, mark: &str) -> Marked {
    let c = mark.chars().next().unwrap_or('*');
    let count = |s: &str| s.chars().count();
    let left = before.chars().rev().take_while(|x| *x == c).count();
    let right = after.chars().take_while(|x| *x == c).count();
    if holds(left, mark) && holds(right, mark) {
        return Marked {
            eat: mark.len(),
            text: selected.to_string(),
            start: 0,
            end: count(selected),
        };
    }
    if selected.trim().is_empty() {
        let at = mark.len();
        return Marked {
            eat: 0,
            text: format!("{mark}{selected}{mark}"),
            start: at,
            end: at + count(selected),
        };
    }
    // Emphasis does not cross from one paragraph to the next, so each line
    // gets its own; and it does not work against a space either, so the
    // spaces at the ends stay out.
    let parts: Vec<(&str, &str, &str)> = selected
        .split('\n')
        .enumerate()
        .map(|(i, line)| {
            // The first line may start halfway: what looks like the mark of
            // a list there is text.
            let whole = i > 0 || before.trim().is_empty();
            let text = if whole { split(line).2 } else { line };
            let head = line.len() - text.trim_start().len();
            let core = text.trim();
            (&line[..head], core, &line[head + core.len()..])
        })
        .collect();
    let off = parts
        .iter()
        .filter(|p| !p.1.is_empty())
        .all(|p| wrapped(p.1, mark));
    let done: Vec<String> = parts
        .iter()
        .map(|(head, core, tail)| {
            if core.is_empty() {
                format!("{head}{tail}")
            } else if off {
                let inside = &core[mark.len()..core.len() - mark.len()];
                format!("{head}{inside}{tail}")
            } else if wrapped(core, mark) {
                format!("{head}{core}{tail}")
            } else {
                format!("{head}{mark}{core}{mark}{tail}")
            }
        })
        .collect();
    let text = done.join("\n");
    let (start, end) = (0, count(&text));
    Marked {
        eat: 0,
        text,
        start,
        end,
    }
}

/// An empty table, with the first heading ready to be written over.
pub fn table(heading: &str) -> Edit {
    let w = heading.chars().count().max(3);
    let (rule, gap) = ("-".repeat(w), " ".repeat(w));
    Edit::Block {
        text: format!(
            "| {heading} | {heading} |\n| {rule} | {rule} |\n| {gap} | {gap} |\n| {gap} | {gap} |"
        ),
        start: 2,
        end: 2 + heading.chars().count(),
    }
}

/// A block of code with the cursor inside.
fn empty_code() -> Edit {
    Edit::Block {
        text: "```\n\n```".to_string(),
        start: 4,
        end: 4,
    }
}

/// `selected` in a block of code, given what is before and after it in its
/// lines. Returns the text and where the code is in it, in characters.
pub fn fence(before: &str, selected: &str, after: &str) -> (String, usize, usize) {
    let count = |s: &str| s.chars().count();
    let code = selected.trim_matches('\n');
    // Code with fences inside needs a longer one around it.
    let (mut most, mut run) = (0, 0);
    for c in code.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        most = most.max(run);
    }
    let sign = "`".repeat((most + 1).max(3));
    let lead = selected.len() - selected.trim_start_matches('\n').len();
    let trail = selected.len() - selected.trim_end_matches('\n').len();
    let mut head = "\n".repeat(lead);
    if lead == 0 && !before.trim().is_empty() {
        head.push_str("\n\n");
    }
    let mut tail = "\n".repeat(trail);
    if trail == 0 && !after.trim().is_empty() {
        tail.push_str("\n\n");
    }
    let start = count(&head) + sign.len() + 1;
    (
        format!("{head}{sign}\n{code}\n{sign}{tail}"),
        start,
        start + count(code),
    )
}

/// A line across the page, with the cursor after it.
pub fn rule() -> Edit {
    Edit::Block {
        text: "---\n\n".to_string(),
        start: 5,
        end: 5,
    }
}

/// Do it, as one step of the undo history.
pub fn apply(buffer: &impl IsA<gtk4::TextBuffer>, edit: &Edit) {
    let buffer = buffer.upcast_ref::<gtk4::TextBuffer>();
    let (start, end) = buffer.selection_bounds().unwrap_or_else(|| {
        let at = buffer.iter_at_offset(buffer.cursor_position());
        (at, at)
    });
    let read = |a: &gtk4::TextIter, b: &gtk4::TextIter| buffer.text(a, b, true).to_string();
    // The ends of the lines the selection is in.
    let (mut line_start, mut line_end) = (start, end);
    line_start.set_line_offset(0);
    if !line_end.ends_line() {
        line_end.forward_to_line_end();
    }
    let replace = |from: i32, to: i32, text: &str, select: (i32, i32)| {
        // The new text goes in before the old one goes out, so that what is
        // selected is never nothing in between: GTK would give up the primary
        // clipboard and ask for it again, and the late news of having lost it
        // takes the new selection away.
        buffer.begin_user_action();
        buffer.insert(&mut buffer.iter_at_offset(to), text);
        buffer.select_range(
            &buffer.iter_at_offset(to + select.1),
            &buffer.iter_at_offset(to + select.0),
        );
        let (mut a, mut b) = (buffer.iter_at_offset(from), buffer.iter_at_offset(to));
        buffer.delete(&mut a, &mut b);
        buffer.end_user_action();
    };
    let len = |s: &str| s.chars().count() as i32;
    match edit {
        Edit::Line(_) | Edit::Indent | Edit::Outdent => {
            let old = read(&line_start, &line_end);
            let new = match edit {
                Edit::Line(kind) => restyle(&old, *kind),
                other => shift(&old, *other == Edit::Indent),
            };
            if new == old {
                return;
            }
            // With nothing selected the cursor stays where it was in the
            // words; with a selection, the lines stay selected for the next
            // button.
            let select = if start == end {
                let after = len(&old) - start.line_offset();
                let at = (len(&new) - after).max(0);
                (at, at)
            } else {
                (0, len(&new))
            };
            replace(line_start.offset(), line_end.offset(), &new, select);
        }
        Edit::Mark(with) => {
            let done = mark(
                &read(&line_start, &start),
                &read(&start, &end),
                &read(&end, &line_end),
                with,
            );
            let eat = done.eat as i32;
            replace(
                start.offset() - eat,
                end.offset() + eat,
                &done.text,
                (done.start as i32, done.end as i32),
            );
        }
        Edit::Block {
            text,
            start: from,
            end: to,
        } => {
            // After the line being written, never in the middle of it.
            let here = read(&line_start, &line_end);
            let (mut head, mut a) = (String::new(), line_end.offset());
            if here.trim().is_empty() {
                a = line_start.offset();
                let mut above = line_start;
                if above.backward_line() {
                    let mut above_end = above;
                    if !above_end.ends_line() {
                        above_end.forward_to_line_end();
                    }
                    if !read(&above, &above_end).trim().is_empty() {
                        head.push('\n');
                    }
                }
            } else {
                head.push_str("\n\n");
            }
            let mut below = line_end;
            let tail = if below.forward_line() {
                let mut below_end = below;
                if !below_end.ends_line() {
                    below_end.forward_to_line_end();
                }
                if read(&below, &below_end).trim().is_empty() {
                    ""
                } else {
                    "\n"
                }
            } else {
                "\n"
            };
            let shift = len(&head);
            replace(
                a,
                line_end.offset(),
                &format!("{head}{text}{tail}"),
                (shift + *from as i32, shift + *to as i32),
            );
        }
        Edit::Code => {
            let old = read(&start, &end);
            if old.trim().is_empty() {
                apply(buffer, &empty_code());
                return;
            }
            let (text, from, to) = fence(&read(&line_start, &start), &old, &read(&end, &line_end));
            replace(
                start.offset(),
                end.offset(),
                &text,
                (from as i32, to as i32),
            );
        }
        Edit::Inline(text) => {
            let at = len(text);
            replace(end.offset(), end.offset(), text, (at, at));
        }
        Edit::LinkTo(note) => {
            let old = read(&start, &end);
            let text = if old.trim().is_empty() || old.contains(['\n', ']', '|']) {
                format!("[[{note}]]")
            } else if old.trim().eq_ignore_ascii_case(note) {
                format!("[[{}]]", old.trim())
            } else {
                format!("[[{note}|{old}]]")
            };
            // What does not fit in a link stays, and the link goes after it.
            let from = if old.contains(['\n', ']', '|']) {
                end.offset()
            } else {
                start.offset()
            };
            let at = len(&text);
            replace(from, end.offset(), &text, (at, at));
        }
        Edit::Over { from, old, text } => {
            let to = from + len(old);
            // The note may have been read again from the disk meanwhile.
            if read(&buffer.iter_at_offset(*from), &buffer.iter_at_offset(to)) != *old {
                return;
            }
            let at = len(text);
            replace(*from, to, text, (at, at));
        }
        Edit::NoteLink => {
            let old = read(&start, &end);
            // Inside, so that the notes with a name like that are offered.
            let at = len(&old) + 2;
            replace(
                start.offset(),
                end.offset(),
                &format!("[[{old}]]"),
                (at, at),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_changes_kind_and_comes_back() {
        assert_eq!(restyle("hola", Kind::Heading(1)), "# hola");
        assert_eq!(restyle("# hola", Kind::Heading(2)), "## hola");
        assert_eq!(restyle("## hola", Kind::Heading(2)), "hola");
        assert_eq!(restyle("> hola", Kind::Bullet), "- hola");
        assert_eq!(restyle("- [x] hola", Kind::Bullet), "- hola");
        assert_eq!(restyle("12. hola", Kind::Body), "hola");
        assert_eq!(restyle("", Kind::Task), "- [ ] ");
        assert_eq!(restyle("#etiqueta", Kind::Quote), "> #etiqueta");
    }

    #[test]
    fn several_lines_change_together() {
        assert_eq!(restyle("a\n\nb", Kind::Number), "1. a\n\n2. b");
        // One that is not yet is enough for all of them to become it.
        assert_eq!(restyle("- a\nb", Kind::Bullet), "- a\n- b");
        assert_eq!(restyle("- a\n    - b", Kind::Task), "- [ ] a\n    - [ ] b");
        // Out of the list there is no indent to keep: it would be code.
        assert_eq!(restyle("- a\n    - b", Kind::Bullet), "a\nb");
    }

    #[test]
    fn only_lists_have_levels() {
        assert_eq!(shift("- a\ntexto", true), "    - a\ntexto");
        assert_eq!(shift("    - a", false), "- a");
        assert_eq!(shift("  - a", false), "- a");
        assert_eq!(shift("\t- a", false), "- a");
        assert_eq!(shift("- a", false), "- a");
    }

    fn marked(before: &str, selected: &str, after: &str, with: &str) -> String {
        let m = mark(before, selected, after, with);
        let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
        let keep = before.chars().count() - m.eat;
        let rest: String = after.chars().skip(m.eat).collect();
        format!("{}{}{}", cut(before, keep), m.text, rest)
    }

    #[test]
    fn a_mark_is_put_and_taken() {
        assert_eq!(marked("un ", "día", " más", "**"), "un **día** más");
        assert_eq!(marked("un **", "día", "** más", "**"), "un día más");
        assert_eq!(marked("un ", "**día**", " más", "**"), "un día más");
        assert_eq!(marked("", "día ", "más", "*"), "*día* más");
        assert_eq!(marked("", "", "", "~~"), "~~~~");
        assert_eq!(marked("~~", "", "~~", "~~"), "");
    }

    #[test]
    fn what_is_selected_goes_inside_the_code() {
        let code = |b: &str, s: &str, a: &str| {
            let (text, from, to) = fence(b, s, a);
            let inside: String = text.chars().skip(from).take(to - from).collect();
            assert_eq!(inside, s.trim_matches('\n'));
            text
        };
        assert_eq!(code("", "ñ = 1\nb", ""), "```\nñ = 1\nb\n```");
        assert_eq!(code("", "a\n", ""), "```\na\n```\n");
        assert_eq!(code("usa ", "ls", " así"), "\n\n```\nls\n```\n\n");
        assert_eq!(code("", "```\nx\n```", ""), "````\n```\nx\n```\n````");
    }

    #[test]
    fn bold_and_italic_do_not_take_each_other() {
        assert_eq!(marked("**", "a", "**", "*"), "***a***");
        assert_eq!(marked("***", "a", "***", "*"), "**a**");
        assert_eq!(marked("***", "a", "***", "**"), "*a*");
        assert_eq!(marked("*", "a", "*", "**"), "***a***");
    }

    #[test]
    fn a_mark_does_not_cross_lines_nor_eat_the_list() {
        assert_eq!(marked("", "- a\n\n- b", "", "**"), "- **a**\n\n- **b**");
        assert_eq!(marked("", "- **a**\n- **b**", "", "**"), "- a\n- b");
        assert_eq!(marked("", "- **a**\n- b", "", "**"), "- **a**\n- **b**");
    }
}
