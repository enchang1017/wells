use super::hunks::Hunk;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    Context,
    Added,
    Removed,
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffCell {
    pub number: Option<usize>,
    pub text: String,
    pub kind: CellKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedRow {
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub text: String,
    pub kind: CellKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SplitRow {
    pub left: Option<DiffCell>,
    pub right: Option<DiffCell>,
}

fn range_start(part: &str) -> Option<usize> {
    part.get(1..)?.split(',').next()?.parse().ok()
}

/// The first old and new line numbers of a hunk header (`@@ -12,3 +14,5 @@`).
#[must_use]
pub fn hunk_start(header: &str) -> (usize, usize) {
    let mut parts = header.split_whitespace().skip(1);
    let old = parts.next().and_then(range_start).unwrap_or(1);
    let new = parts.next().and_then(range_start).unwrap_or(1);
    (old, new)
}

fn clean(line: &str) -> String {
    line.get(1..)
        .unwrap_or_default()
        .trim_end_matches('\r')
        .replace('\t', "    ")
}

fn kind_of(line: &str) -> CellKind {
    match line.as_bytes().first() {
        Some(b'+') => CellKind::Added,
        Some(b'-') => CellKind::Removed,
        Some(b'\\') => CellKind::Note,
        _ => CellKind::Context,
    }
}

/// Numbered rows for the unified view.
#[must_use]
pub fn unified_rows(hunk: &Hunk) -> Vec<UnifiedRow> {
    let (mut old, mut new) = hunk_start(&hunk.header);
    hunk.lines
        .iter()
        .map(|line| {
            let kind = kind_of(line);
            let (o, n) = match kind {
                CellKind::Added => (None, Some(new)),
                CellKind::Removed => (Some(old), None),
                CellKind::Note => (None, None),
                CellKind::Context => (Some(old), Some(new)),
            };
            old += usize::from(o.is_some());
            new += usize::from(n.is_some());
            UnifiedRow {
                old: o,
                new: n,
                text: clean(line),
                kind,
            }
        })
        .collect()
}

fn flush(rows: &mut Vec<SplitRow>, removed: &mut Vec<DiffCell>, added: &mut Vec<DiffCell>) {
    let count = removed.len().max(added.len());
    let mut left = removed.drain(..);
    let mut right = added.drain(..);
    for _ in 0..count {
        rows.push(SplitRow {
            left: left.next(),
            right: right.next(),
        });
    }
}

/// Rows for the side-by-side view: removals on the left paired with the additions that
/// replace them on the right, context on both sides.
#[must_use]
pub fn split_rows(hunk: &Hunk) -> Vec<SplitRow> {
    let mut rows = Vec::new();
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    for row in unified_rows(hunk) {
        let cell = |number| DiffCell {
            number,
            text: row.text.clone(),
            kind: row.kind,
        };
        match row.kind {
            CellKind::Removed => removed.push(cell(row.old)),
            CellKind::Added => added.push(cell(row.new)),
            CellKind::Note => {}
            CellKind::Context => {
                flush(&mut rows, &mut removed, &mut added);
                rows.push(SplitRow {
                    left: Some(cell(row.old)),
                    right: Some(cell(row.new)),
                });
            }
        }
    }
    flush(&mut rows, &mut removed, &mut added);
    rows
}
