//! Line diff shared by the editor and the preview panel.
//!
//! Both replace the whole text of a `GtkTextBuffer` with a new version of the
//! same document: the editor on a reload from disk, the preview on every
//! refresh while typing. A plain `set_text` deletes the buffer, and that moves
//! every mark to the start, including the one GTK anchors the view to, so the
//! view jumps to the top of the document (#265, and #216 before it in the
//! editor). Replacing only the lines that changed leaves the marks and the
//! line heights of every other line alone, and GTK keeps the view where it is.

/// Largest comparison table `changed_line_ranges` builds, in cells.
///
/// The table covers the block from the first to the last changed line. It
/// has one cell for each pair of lines in that block (old × new), and a cell
/// takes 4 bytes. 4,000,000 cells is about 16 MB, reached when the block holds
/// about 2,000 lines, also when only two lines that far apart changed. Past
/// this size the whole block is replaced as one range. The cost is that marks
/// inside the block (the cursor, a click in progress, the line at the top of
/// the view) move to its start, as they did before this change.
const MAX_LINE_DIFF_CELLS: usize = 4_000_000;

/// Largest amount of text, in bytes, that the change handlers may copy
/// while replacing the changed ranges of one text.
///
/// Each replaced range runs the buffer's change handlers twice (delete and
/// insert), and each run copies the whole text. Many ranges in a long file
/// add up: 950 changed paragraphs in a 130 KB file froze the window for
/// 1.2 s. Above this budget the ranges are merged into one block, which is
/// what a whole-text replace did. 10 MB is about 75 ranges in a 130 KB file;
/// 60 ranges there took 0.14 s.
pub const MAX_COPY_BYTES: usize = 10_000_000;

/// Ranges of lines that differ between `a` and `b`, in order: each is
/// (start, end) in `a` and (start, end) in `b`, end excluded.
///
/// The callers replace only these ranges, so every line outside them stays
/// in the buffer untouched. The lines both texts keep are found with the
/// longest common subsequence of lines, the same idea `diff` uses.
pub fn changed_line_ranges(a: &[&str], b: &[&str]) -> Vec<(usize, usize, usize, usize)> {
    // Step 1: cut the lines both texts share at the start and at the end. Most
    // edits touch a small part of the file, so this leaves a small middle
    // block for the table below.
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suf = a[pre..]
        .iter()
        .rev()
        .zip(b[pre..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let (n, m) = (a.len(), b.len());
    if n * m > MAX_LINE_DIFF_CELLS {
        return vec![(pre, pre + n, pre, pre + m)];
    }
    // Step 2: fill the table. lcs[i * (m + 1) + j] is the number of lines
    // that a[i..] and b[j..] have in common, in the same order. It is filled
    // from the end, so each cell can use the cells after it. The table is one
    // flat vector with a row of m + 1 cells for each line of `a`.
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i * (m + 1) + j] = if a[i] == b[j] {
                lcs[(i + 1) * (m + 1) + j + 1] + 1
            } else {
                lcs[(i + 1) * (m + 1) + j].max(lcs[i * (m + 1) + j + 1])
            };
        }
    }
    // Step 3: walk both texts from the start, following the table. Equal
    // lines are kept. Any other line is part of a changed range: `open` holds
    // where the current range started, and the range is closed at the next
    // kept line. At a difference the walk skips the line, old or new, whose
    // skipping keeps the most common lines ahead.
    let mut ranges = Vec::new();
    let mut open: Option<(usize, usize)> = None;
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            if let Some((ai, bj)) = open.take() {
                ranges.push((pre + ai, pre + i, pre + bj, pre + j));
            }
            i += 1;
            j += 1;
        } else {
            open.get_or_insert((i, j));
            // Skip a new line (an insertion) when that keeps at least as many
            // common lines ahead as skipping an old line (a deletion).
            if j < m && (i == n || lcs[i * (m + 1) + j + 1] >= lcs[(i + 1) * (m + 1) + j]) {
                j += 1;
            } else {
                i += 1;
            }
        }
    }
    // A range still open at the end runs to the end of the middle block.
    if let Some((ai, bj)) = open {
        ranges.push((pre + ai, pre + n, pre + bj, pre + m));
    }
    ranges
}

/// Character offset where each line of `lines` starts, plus the end of the
/// text. The buffer still holds that text, so these are buffer offsets.
///
/// Buffer line numbers cannot be used instead: GTK also ends a line at a lone
/// '\r' and at U+2029, so they can differ from the index in a list of lines
/// split on '\n'.
pub fn line_start_offsets(lines: &[&str]) -> Vec<i32> {
    let mut starts = Vec::with_capacity(lines.len() + 1);
    starts.push(0);
    for line in lines {
        starts.push(starts[starts.len() - 1] + line.chars().count() as i32);
    }
    starts
}
