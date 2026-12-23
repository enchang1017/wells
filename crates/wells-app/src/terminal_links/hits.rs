use super::LineLink;
use crate::terminal::{
    DetectedLink, LinkKind, RenderedLine, TermCellPos, char_display_width, detect_links_in_line,
    line_plain_text,
};

const MAX_JOIN_LINES: usize = 32;
const HARD_WRAP_SLACK: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkSegment {
    pub line: usize,
    pub start_col: usize,
    pub end_col: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkHit {
    pub link: DetectedLink,
    pub segments: Vec<LinkSegment>,
}

impl LinkHit {
    pub fn covers(&self, pos: TermCellPos) -> bool {
        self.segments
            .iter()
            .any(|s| s.line == pos.line && pos.col >= s.start_col && pos.col < s.end_col)
    }
}

pub fn link_hit_at(lines: &[RenderedLine], cols: usize, pos: TermCellPos) -> Option<LinkHit> {
    lines.get(pos.line)?;
    hyperlink_hit(lines, pos).or_else(|| plain_link_hit(lines, cols, pos))
}

pub fn columns_text(line: &RenderedLine, start: usize, end: usize) -> String {
    let mut col = 0;
    let mut out = String::new();
    for ch in line_plain_text(line).chars() {
        if col >= end {
            break;
        }
        if col >= start {
            out.push(ch);
        }
        col += char_display_width(ch);
    }
    out
}

fn line_width(line: &RenderedLine) -> usize {
    line_plain_text(line).chars().map(char_display_width).sum()
}

fn trimmed_width(line: &RenderedLine) -> usize {
    line_plain_text(line)
        .trim_end()
        .chars()
        .map(char_display_width)
        .sum()
}

fn indent_width(line: &RenderedLine) -> usize {
    line_plain_text(line)
        .chars()
        .take_while(|c| *c == ' ')
        .count()
}

fn valid_links(line: &RenderedLine) -> impl Iterator<Item = &LineLink> {
    line.links
        .iter()
        .filter(|link| columns_text(line, link.start_col, link.end_col) == link.text)
}

fn segment(line: usize, link: &LineLink) -> LinkSegment {
    LinkSegment {
        line,
        start_col: link.start_col,
        end_col: link.end_col,
    }
}

fn reaches_end(line: &RenderedLine, link: &LineLink) -> bool {
    link.end_col >= trimmed_width(line)
}

fn starts_line(line: &RenderedLine, link: &LineLink) -> bool {
    link.start_col <= indent_width(line)
}

fn hyperlink_hit(lines: &[RenderedLine], pos: TermCellPos) -> Option<LinkHit> {
    let line = &lines[pos.line];
    let hit = valid_links(line).find(|l| pos.col >= l.start_col && pos.col < l.end_col)?;
    let link = link_from_uri(&hit.uri, hit.start_col, hit.end_col)?;
    let mut segments = vec![segment(pos.line, hit)];
    let mut current = (pos.line, hit);
    while current.0 > 0
        && segments.len() < MAX_JOIN_LINES
        && starts_line(&lines[current.0], current.1)
    {
        let prev = &lines[current.0 - 1];
        let Some(found) = valid_links(prev)
            .last()
            .filter(|l| l.uri == hit.uri && reaches_end(prev, l))
        else {
            break;
        };
        current = (current.0 - 1, found);
        segments.insert(0, segment(current.0, found));
    }
    let mut current = (pos.line, hit);
    while current.0 + 1 < lines.len()
        && segments.len() < MAX_JOIN_LINES
        && reaches_end(&lines[current.0], current.1)
    {
        let next = &lines[current.0 + 1];
        let Some(found) = valid_links(next)
            .next()
            .filter(|l| l.uri == hit.uri && starts_line(next, l))
        else {
            break;
        };
        current = (current.0 + 1, found);
        segments.push(segment(current.0, found));
    }
    Some(LinkHit { link, segments })
}

pub fn link_from_uri(uri: &str, start_col: usize, end_col: usize) -> Option<DetectedLink> {
    let lower = uri.to_ascii_lowercase();
    let kind = if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
    {
        LinkKind::Url
    } else if lower.starts_with("file://") {
        let path = file_uri_path(&uri["file://".len()..])?;
        return Some(DetectedLink {
            text: path.clone(),
            start_col,
            end_col,
            kind: LinkKind::FilePath {
                path,
                line: None,
                col: None,
            },
        });
    } else {
        return None;
    };
    Some(DetectedLink {
        text: uri.to_owned(),
        start_col,
        end_col,
        kind,
    })
}

fn file_uri_path(rest: &str) -> Option<String> {
    let path = &rest[rest.find('/')?..];
    let decoded = percent_decode(path)?;
    (!decoded.is_empty()).then_some(decoded)
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = input.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Join {
    Soft,
    Hard,
}

#[derive(Debug, Clone, Copy)]
struct Piece {
    line: usize,
    start_col: usize,
    width: usize,
    logical_start: usize,
    hard_before: bool,
}

fn join_after(lines: &[RenderedLine], cols: usize, idx: usize) -> Option<Join> {
    let next = lines.get(idx + 1)?;
    if lines[idx].wrapped {
        return Some(Join::Soft);
    }
    let filled = trimmed_width(&lines[idx]) + HARD_WRAP_SLACK >= cols;
    (cols > HARD_WRAP_SLACK && filled && trimmed_width(next) > indent_width(next))
        .then_some(Join::Hard)
}

fn build_pieces(lines: &[RenderedLine], cols: usize, at: usize) -> Vec<Piece> {
    let mut first = at;
    while first > 0 && at - first < MAX_JOIN_LINES && join_after(lines, cols, first - 1).is_some() {
        first -= 1;
    }
    let mut pieces = Vec::new();
    let mut logical = 0;
    let mut idx = first;
    let mut join_before: Option<Join> = None;
    loop {
        let start_col = if join_before == Some(Join::Hard) {
            indent_width(&lines[idx])
        } else {
            0
        };
        let join = join_after(lines, cols, idx).filter(|_| idx - first < 2 * MAX_JOIN_LINES);
        let end = match join {
            Some(Join::Soft) => cols.max(line_width(&lines[idx])),
            Some(Join::Hard) => trimmed_width(&lines[idx]),
            None => line_width(&lines[idx]),
        };
        let width = end.saturating_sub(start_col);
        pieces.push(Piece {
            line: idx,
            start_col,
            width,
            logical_start: logical,
            hard_before: join_before == Some(Join::Hard),
        });
        logical += width;
        match join {
            Some(next) => {
                join_before = Some(next);
                idx += 1;
            }
            None => break,
        }
    }
    pieces
}

fn piece_text(lines: &[RenderedLine], piece: &Piece) -> String {
    let mut text = columns_text(
        &lines[piece.line],
        piece.start_col,
        piece.start_col + piece.width,
    );
    let have: usize = text.chars().map(char_display_width).sum();
    text.extend(std::iter::repeat_n(' ', piece.width.saturating_sub(have)));
    text
}

fn plain_link_hit(lines: &[RenderedLine], cols: usize, pos: TermCellPos) -> Option<LinkHit> {
    let pieces = build_pieces(lines, cols, pos.line);
    let here = pieces.iter().find(|p| p.line == pos.line)?;
    if pos.col < here.start_col {
        return None;
    }
    let logical_col = here.logical_start + (pos.col - here.start_col);
    let joined: String = pieces.iter().map(|p| piece_text(lines, p)).collect();
    let found = detect_links_in_line(&joined)
        .into_iter()
        .find(|l| logical_col >= l.start_col && logical_col < l.end_col)?;
    let segments = map_segments(&pieces, found.start_col, found.end_col);
    let crosses_hard = segments.len() > 1
        && pieces
            .iter()
            .any(|p| p.hard_before && segments.iter().skip(1).any(|s| s.line == p.line));
    if crosses_hard && found.kind != LinkKind::Url {
        return single_line_hit(lines, pos);
    }
    let own = segments.iter().find(|s| s.line == pos.line)?;
    Some(LinkHit {
        link: DetectedLink {
            start_col: own.start_col,
            end_col: own.end_col,
            ..found
        },
        segments,
    })
}

fn map_segments(pieces: &[Piece], start: usize, end: usize) -> Vec<LinkSegment> {
    pieces
        .iter()
        .filter_map(|p| {
            let from = start.max(p.logical_start);
            let to = end.min(p.logical_start + p.width);
            (from < to).then(|| LinkSegment {
                line: p.line,
                start_col: p.start_col + (from - p.logical_start),
                end_col: p.start_col + (to - p.logical_start),
            })
        })
        .collect()
}

fn single_line_hit(lines: &[RenderedLine], pos: TermCellPos) -> Option<LinkHit> {
    let link = crate::terminal::link_at_column(&lines[pos.line], pos.col)?;
    let segments = vec![LinkSegment {
        line: pos.line,
        start_col: link.start_col,
        end_col: link.end_col,
    }];
    Some(LinkHit { link, segments })
}
