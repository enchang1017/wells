use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineLink {
    pub start_col: usize,
    pub end_col: usize,
    pub uri: Arc<str>,
    pub text: String,
}

#[derive(Debug, Clone)]
struct OpenLink {
    uri: Arc<str>,
    row: i64,
    col: usize,
}

#[derive(Debug, Default)]
pub struct HyperlinkOverlay {
    rows: Vec<Vec<LineLink>>,
    open: Option<OpenLink>,
}

impl HyperlinkOverlay {
    pub fn clear(&mut self) {
        self.rows.iter_mut().for_each(Vec::clear);
        self.open = None;
    }

    pub fn resize(&mut self, rows: usize) {
        self.rows.resize_with(rows, Vec::new);
    }

    pub fn row_links(&self, row: usize) -> &[LineLink] {
        self.rows.get(row).map_or(&[], Vec::as_slice)
    }

    pub fn open(&mut self, uri: Arc<str>, screen: &vt100::Screen) {
        self.close(screen);
        let (rows, cols) = screen.size();
        self.resize(usize::from(rows));
        let (row, col) = screen.cursor_position();
        let (row, col) = if col >= cols {
            (i64::from(row) + 1, 0)
        } else {
            (i64::from(row), usize::from(col))
        };
        self.open = Some(OpenLink { uri, row, col });
    }

    pub fn close(&mut self, screen: &vt100::Screen) {
        let Some(open) = self.open.take() else {
            return;
        };
        let (rows, cols) = screen.size();
        self.resize(usize::from(rows));
        let (end_row, end_col) = screen.cursor_position();
        let last_row = i64::from(end_row).min(i64::from(rows) - 1);
        let first_row = open.row.max(0);
        for row in first_row..=last_row {
            let start = if row == open.row { open.col } else { 0 };
            let end = if row == i64::from(end_row) {
                usize::from(end_col)
            } else {
                usize::from(cols)
            };
            let row = usize::try_from(row).unwrap_or_default();
            self.mark(screen, row, start, end.min(usize::from(cols)), &open.uri);
        }
    }

    pub fn scrolled(&mut self, count: usize) -> Vec<Vec<LineLink>> {
        if let Some(open) = self.open.as_mut() {
            open.row -= i64::try_from(count).unwrap_or(i64::MAX);
        }
        let taken = count.min(self.rows.len());
        let mut removed: Vec<Vec<LineLink>> = self.rows.drain(..taken).collect();
        self.rows.extend((0..taken).map(|_| Vec::new()));
        removed.resize_with(count, Vec::new);
        removed
    }

    fn mark(
        &mut self,
        screen: &vt100::Screen,
        row: usize,
        start: usize,
        end: usize,
        uri: &Arc<str>,
    ) {
        if start >= end {
            return;
        }
        let text = cells_text(screen, row, start, end);
        if text.trim().is_empty() {
            return;
        }
        let Some(links) = self.rows.get_mut(row) else {
            return;
        };
        links.retain(|link| link.end_col <= start || link.start_col >= end);
        links.push(LineLink {
            start_col: start,
            end_col: end,
            uri: Arc::clone(uri),
            text,
        });
        links.sort_by_key(|link| link.start_col);
    }
}

fn cells_text(screen: &vt100::Screen, row: usize, start: usize, end: usize) -> String {
    let mut text = String::new();
    let Ok(row) = u16::try_from(row) else {
        return text;
    };
    for col in start..end {
        let Some(cell) = u16::try_from(col)
            .ok()
            .and_then(|col| screen.cell(row, col))
        else {
            break;
        };
        if cell.is_wide_continuation() {
            continue;
        }
        if cell.has_contents() {
            text.push_str(&cell.contents());
        } else {
            text.push(' ');
        }
    }
    text
}
