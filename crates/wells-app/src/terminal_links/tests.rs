use super::*;
use crate::terminal::{LinkKind, RenderedLine, TermCellPos, TerminalGrid};

fn osc8(uri: &str, text: &str) -> String {
    format!("\x1b]8;;{uri}\x1b\\{text}\x1b]8;;\x1b\\")
}

fn hit(grid: &TerminalGrid, line: usize, col: usize) -> Option<LinkHit> {
    let lines = grid.rendered_lines();
    link_hit_at(
        &lines,
        usize::from(grid.size().0),
        TermCellPos { line, col },
    )
}

fn line_index(grid: &TerminalGrid, needle: &str) -> usize {
    grid.rendered_lines()
        .iter()
        .position(|l| crate::terminal::line_plain_text(l).contains(needle))
        .expect("line present")
}

fn seg(line: usize, start_col: usize, end_col: usize) -> LinkSegment {
    LinkSegment {
        line,
        start_col,
        end_col,
    }
}

#[test]
fn scanner_splits_osc8_open_and_close_with_st_and_bel() {
    let mut scanner = Osc8Scanner::default();
    let events = scanner.scan(b"a\x1b]8;id=1;https://x.io\x07PR\x1b]8;;\x1b\\b");
    assert_eq!(
        events,
        vec![
            Osc8Event::Text(b"a".to_vec()),
            Osc8Event::Open("https://x.io".into()),
            Osc8Event::Text(b"PR".to_vec()),
            Osc8Event::Close,
            Osc8Event::Text(b"b".to_vec()),
        ]
    );
}

#[test]
fn scanner_reassembles_sequences_fed_one_byte_at_a_time() {
    let input = format!("x{}y", osc8("https://example.com/a", "link"));
    let mut scanner = Osc8Scanner::default();
    let events: Vec<Osc8Event> = input.bytes().flat_map(|b| scanner.scan(&[b])).collect();
    let opens: Vec<&Osc8Event> = events
        .iter()
        .filter(|e| matches!(e, Osc8Event::Open(_) | Osc8Event::Close))
        .collect();
    assert_eq!(
        opens,
        vec![
            &Osc8Event::Open("https://example.com/a".into()),
            &Osc8Event::Close
        ]
    );
    let text: Vec<u8> = events
        .iter()
        .filter_map(|e| match e {
            Osc8Event::Text(t) => Some(t.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(text, b"xlinky".to_vec());
}

#[test]
fn scanner_passes_other_escape_sequences_through_untouched() {
    let mut scanner = Osc8Scanner::default();
    let input = b"\x1b]0;title\x07\x1b[31mred\x1b]7501;state\x1b\\";
    let events = scanner.scan(input);
    assert_eq!(events, vec![Osc8Event::Text(input.to_vec())]);
}

#[test]
fn scanner_gives_up_on_overlong_unterminated_hyperlinks() {
    let mut scanner = Osc8Scanner::default();
    let mut input = b"\x1b]8;;https://x.io/".to_vec();
    input.extend(std::iter::repeat_n(b'a', 5000));
    let events = scanner.scan(&input);
    assert!(events.iter().all(|e| matches!(e, Osc8Event::Text(_))));
    let total: usize = events
        .iter()
        .map(|e| match e {
            Osc8Event::Text(t) => t.len(),
            _ => 0,
        })
        .sum();
    assert_eq!(total, input.len());
}

#[test]
fn osc8_link_text_differs_from_target_and_is_preferred() {
    let mut grid = TerminalGrid::new(40, 5);
    grid.feed(
        format!(
            "see {} now\r\n",
            osc8("https://github.com/o/r/pull/12", "PR #12")
        )
        .as_bytes(),
    );
    let found = hit(&grid, 0, 6).expect("hyperlink hit");
    assert_eq!(found.link.text, "https://github.com/o/r/pull/12");
    assert_eq!(found.link.kind, LinkKind::Url);
    assert_eq!(found.segments, vec![seg(0, 4, 10)]);
    assert!(hit(&grid, 0, 2).is_none());
    assert!(hit(&grid, 0, 11).is_none());
}

#[test]
fn osc8_link_spanning_a_soft_wrap_returns_every_segment() {
    let mut grid = TerminalGrid::new(10, 5);
    grid.feed(format!("abcdef{}\r\n", osc8("https://a.io/x", "0123456789")).as_bytes());
    let expected = vec![seg(0, 6, 10), seg(1, 0, 6)];
    assert_eq!(hit(&grid, 0, 7).expect("first row").segments, expected);
    let second = hit(&grid, 1, 3).expect("second row");
    assert_eq!(second.segments, expected);
    assert_eq!(second.link.text, "https://a.io/x");
}

#[test]
fn osc8_links_follow_their_rows_into_scrollback() {
    let mut grid = TerminalGrid::new(30, 3);
    grid.feed(format!("{}\r\n", osc8("https://a.io/top", "top link")).as_bytes());
    grid.feed(b"one\r\ntwo\r\nthree\r\nfour\r\n");
    let idx = line_index(&grid, "top link");
    assert!(
        idx < grid.rendered_lines().len() - 3,
        "line should be in history"
    );
    assert_eq!(
        hit(&grid, idx, 2).expect("history hit").link.text,
        "https://a.io/top"
    );
}

#[test]
fn osc8_span_is_dropped_once_its_cells_are_overwritten() {
    let mut grid = TerminalGrid::new(30, 3);
    grid.feed(osc8("https://a.io/x", "clickme").as_bytes());
    grid.feed(b"\r\x1b[2Kplain text");
    assert!(hit(&grid, 0, 2).is_none());
}

#[test]
fn osc8_file_uri_resolves_to_a_decoded_path() {
    let mut grid = TerminalGrid::new(40, 3);
    grid.feed(osc8("file://host/Users/me/My%20Doc.md", "doc").as_bytes());
    let found = hit(&grid, 0, 1).expect("file hit");
    assert_eq!(
        found.link.kind,
        LinkKind::FilePath {
            path: "/Users/me/My Doc.md".to_owned(),
            line: None,
            col: None,
        }
    );
}

#[test]
fn osc8_unsupported_scheme_is_not_clickable() {
    assert!(link_from_uri("javascript:alert(1)", 0, 1).is_none());
    assert!(link_from_uri("vscode://x", 0, 1).is_none());
    assert!(link_from_uri("MAILTO:a@b.c", 0, 1).is_some());
    let mut grid = TerminalGrid::new(40, 3);
    grid.feed(osc8("javascript:alert(1)", "evil").as_bytes());
    assert!(hit(&grid, 0, 1).is_none());
}

#[test]
fn soft_wrapped_plain_url_is_joined_from_either_row() {
    let mut grid = TerminalGrid::new(20, 5);
    let url = "https://example.com/very/long/path?q=1";
    grid.feed(format!("go {url} ok\r\n").as_bytes());
    let lines = grid.rendered_lines();
    assert!(lines[0].wrapped && lines[1].wrapped);
    for (line, col) in [(0, 5), (1, 0), (2, 0)] {
        let found = hit(&grid, line, col).unwrap_or_else(|| panic!("hit at {line}:{col}"));
        assert_eq!(found.link.text, url);
        assert_eq!(
            found.segments,
            vec![seg(0, 3, 20), seg(1, 0, 20), seg(2, 0, 1)]
        );
    }
    assert!(hit(&grid, 2, 3).is_none());
}

#[test]
fn hard_wrapped_url_at_the_right_edge_joins_the_indented_continuation() {
    let mut grid = TerminalGrid::new(20, 5);
    grid.feed(b"see https://abc.io/p\r\n  ath/to/x\r\n");
    let found = hit(&grid, 1, 4).expect("continuation hit");
    assert_eq!(found.link.text, "https://abc.io/path/to/x");
    assert_eq!(found.segments, vec![seg(0, 4, 20), seg(1, 2, 10)]);
    assert!(hit(&grid, 1, 0).is_none());
}

#[test]
fn claude_style_hard_wrapped_url_one_column_short_of_the_edge_is_joined() {
    let mut grid = TerminalGrid::new(30, 6);
    grid.feed(b"* Docs: https://example.com/a\r\n  bcdefghijklmnopqrstuvwxyz12\r\n  345/end for details\r\n");
    let url = "https://example.com/abcdefghijklmnopqrstuvwxyz12345/end";
    let expected = vec![seg(0, 8, 29), seg(1, 2, 29), seg(2, 2, 9)];
    for (line, col) in [(0, 10), (1, 2), (1, 28), (2, 5)] {
        let found = hit(&grid, line, col).unwrap_or_else(|| panic!("hit at {line}:{col}"));
        assert_eq!(found.link.text, url);
        assert_eq!(found.segments, expected);
    }
    assert!(hit(&grid, 2, 12).is_none());
}

#[test]
fn hard_wrapped_url_without_indent_spanning_three_full_rows_is_joined() {
    let mut grid = TerminalGrid::new(16, 6);
    grid.feed(b"https://ab.io/cd\r\nefghijklmnopqrst\r\nuvw done\r\n");
    let found = hit(&grid, 2, 1).expect("last fragment");
    assert_eq!(found.link.text, "https://ab.io/cdefghijklmnopqrstuvw");
    assert_eq!(
        found.segments,
        vec![seg(0, 0, 16), seg(1, 0, 16), seg(2, 0, 3)]
    );
}

#[test]
fn url_ending_well_before_the_edge_is_not_glued_to_the_next_row() {
    let mut grid = TerminalGrid::new(30, 4);
    grid.feed(b"* see https://a.io/x\r\n  continues here\r\n");
    let found = hit(&grid, 0, 8).expect("url");
    assert_eq!(found.link.text, "https://a.io/x");
    assert_eq!(found.segments, vec![seg(0, 6, 20)]);
    assert!(hit(&grid, 1, 4).is_none());
}

#[test]
fn hard_wrap_does_not_glue_file_paths_or_short_rows() {
    let mut grid = TerminalGrid::new(20, 5);
    grid.feed(b"xx src/main.rs:12 ab\r\ncdef\r\nhttps://a.io/x\r\nmore\r\n");
    let file = hit(&grid, 0, 5).expect("file hit");
    assert_eq!(file.link.text, "src/main.rs:12");
    assert_eq!(file.segments, vec![seg(0, 3, 17)]);
    assert_eq!(hit(&grid, 2, 3).expect("url").link.text, "https://a.io/x");

    let mut crossing = TerminalGrid::new(20, 4);
    crossing.feed(b"abcdef src/main.rs:1\r\n2 tail\r\n");
    let fallback = hit(&crossing, 0, 9).expect("single-row fallback");
    assert_eq!(fallback.link.text, "src/main.rs:1");
    assert_eq!(fallback.segments, vec![seg(0, 7, 20)]);
}

#[test]
fn urls_glued_to_text_or_box_borders_are_still_found() {
    let mut grid = TerminalGrid::new(60, 3);
    grid.feed("│https://a.io/x│ 見https://b.io/y".as_bytes());
    let boxed = hit(&grid, 0, 3).expect("boxed");
    assert_eq!(boxed.link.text, "https://a.io/x");
    assert_eq!(boxed.segments, vec![seg(0, 1, 15)]);
    assert_eq!(
        hit(&grid, 0, 20).expect("cjk glued").link.text,
        "https://b.io/y"
    );
}

#[test]
fn cjk_columns_map_to_the_right_link_cells() {
    let mut grid = TerminalGrid::new(40, 3);
    grid.feed("連結：https://a.io/中 end".as_bytes());
    let found = hit(&grid, 0, 6).expect("hit after wide chars");
    assert_eq!(found.link.text, "https://a.io/中");
    assert_eq!(found.segments, vec![seg(0, 6, 21)]);
    assert!(hit(&grid, 0, 5).is_none());
    assert!(hit(&grid, 0, 22).is_none());
}

#[test]
fn links_in_scrollback_keep_their_line_index() {
    let mut grid = TerminalGrid::new(30, 3);
    grid.feed(b"https://a.io/old\r\n");
    for i in 0..10 {
        grid.feed(format!("filler {i}\r\n").as_bytes());
    }
    let idx = line_index(&grid, "https://a.io/old");
    assert_eq!(
        hit(&grid, idx, 0).expect("old link").segments,
        vec![seg(idx, 0, 16)]
    );
}

#[test]
fn columns_text_respects_wide_glyphs() {
    let mut grid = TerminalGrid::new(20, 2);
    grid.feed("ab中cd".as_bytes());
    let line: RenderedLine = grid.rendered_lines().remove(0);
    assert_eq!(columns_text(&line, 2, 4), "中");
    assert_eq!(columns_text(&line, 4, 6), "cd");
}

#[test]
fn link_hit_covers_reports_each_segment() {
    let mut grid = TerminalGrid::new(10, 4);
    grid.feed(b"https://abc.io/xyz\r\n");
    let found = hit(&grid, 1, 2).expect("hit");
    assert!(found.covers(TermCellPos { line: 0, col: 0 }));
    assert!(found.covers(TermCellPos { line: 1, col: 7 }));
    assert!(!found.covers(TermCellPos { line: 1, col: 8 }));
}
