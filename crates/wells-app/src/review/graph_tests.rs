use super::{
    CellKind, Edge, Graph, Hunk, InProgress, LogCommit, RefKind, detect_in_progress, hunk_start,
    layout_graph, merge_stats, parse_decorations, parse_numstat_z, parse_tags, parse_track,
    relative_time, search_commits, split_remote_ref, split_rows, step_match, unified_rows,
};
use crate::review::{Change, ChangeKind};

fn layout(nodes: &[(&str, &[&str])]) -> Graph {
    let owned: Vec<(String, Vec<String>)> = nodes
        .iter()
        .map(|(sha, parents)| {
            let parents = parents.iter().map(|p| (*p).to_owned()).collect();
            ((*sha).to_owned(), parents)
        })
        .collect();
    layout_graph(owned.iter().map(|(s, p)| (s.as_str(), p.as_slice())), false)
}

fn straight(lane: usize, color: usize) -> Edge {
    Edge {
        from: lane,
        to: lane,
        color,
        dashed: false,
    }
}

fn assert_connected(graph: &Graph) {
    for pair in graph.rows.windows(2) {
        let below: Vec<usize> = pair[0].lower.iter().map(|e| e.to).collect();
        let above: Vec<usize> = pair[1].upper.iter().map(|e| e.from).collect();
        let mut below_sorted = below.clone();
        below_sorted.sort_unstable();
        below_sorted.dedup();
        assert_eq!(below_sorted, above, "rows must join without gaps");
    }
}

#[test]
fn a_linear_history_stays_in_one_lane_with_one_color() {
    let graph = layout(&[("c", &["b"]), ("b", &["a"]), ("a", &[])]);
    assert_eq!(graph.width, 1);
    assert!(graph.rows.iter().all(|r| r.lane == 0 && r.color == 0));
    assert!(graph.rows[0].upper.is_empty());
    assert_eq!(graph.rows[0].lower, [straight(0, 0)]);
    assert!(
        graph.rows[2].lower.is_empty(),
        "a root commit ends its lane"
    );
    assert_connected(&graph);
}

#[test]
fn a_merge_opens_a_lane_that_curves_back_into_the_fork_point() {
    let graph = layout(&[("m", &["b", "x"]), ("x", &["a"]), ("b", &["a"]), ("a", &[])]);
    let merge = &graph.rows[0];
    assert!(merge.merge && merge.lane == 0);
    assert!(merge.lower.contains(&Edge {
        from: 0,
        to: 1,
        color: 1,
        dashed: false
    }));
    assert_eq!((graph.rows[1].lane, graph.rows[1].color), (1, 1));
    assert_eq!((graph.rows[2].lane, graph.rows[2].color), (0, 0));
    let fork = &graph.rows[3];
    assert_eq!(fork.lane, 0);
    assert!(fork.upper.iter().any(|e| e.from == 1 && e.to == 0));
    assert_eq!(graph.width, 2);
    assert_connected(&graph);
}

#[test]
fn an_octopus_merge_opens_one_lane_per_extra_parent() {
    let graph = layout(&[
        ("o", &["a", "b", "c"]),
        ("c", &["r"]),
        ("b", &["r"]),
        ("a", &["r"]),
        ("r", &[]),
    ]);
    let octopus = &graph.rows[0];
    let targets: Vec<usize> = octopus.lower.iter().map(|e| e.to).collect();
    assert_eq!(targets, [0, 1, 2]);
    assert!(octopus.lower.iter().all(|e| e.from == 0));
    assert_eq!(graph.width, 3);
    assert_eq!(graph.rows[4].upper.len(), 3, "all three lanes converge");
    assert_connected(&graph);
}

#[test]
fn a_merge_parent_already_on_a_lane_crosses_into_it() {
    let graph = layout(&[("t", &["a"]), ("m", &["b", "a"]), ("b", &["a"]), ("a", &[])]);
    let merge = &graph.rows[1];
    assert_eq!(merge.lane, 1);
    assert!(merge.lower.iter().any(|e| e.from == 1 && e.to == 0));
    assert!(merge.lower.iter().any(|e| e.from == 0 && e.to == 0));
    assert_connected(&graph);
}

#[test]
fn many_branches_have_no_lane_limit_and_keep_stable_colors() {
    let tips: Vec<String> = (0..40).map(|i| format!("t{i}")).collect();
    let root = ["r".to_owned()];
    let mut nodes: Vec<(&str, &[String])> = tips.iter().map(|t| (t.as_str(), &root[..])).collect();
    nodes.push(("r", &[]));
    let graph = layout_graph(nodes.clone(), false);
    assert_eq!(graph.width, 40);
    assert_eq!(graph.rows[39].lane, 39);
    assert_eq!(graph.rows[40].upper.len(), 40);
    let again = layout_graph(nodes, false);
    assert_eq!(graph, again, "layout is deterministic");
    let colors: Vec<usize> = graph.rows.iter().map(|r| r.color).collect();
    assert_eq!(colors[..3], [0, 1, 2]);
    assert_connected(&graph);
}

#[test]
fn a_long_history_lays_out_fast_and_reuses_freed_lanes() {
    let count = 20_000;
    let shas: Vec<String> = (0..count).map(|i| format!("{i:040x}")).collect();
    let parents: Vec<Vec<String>> = (0..count)
        .map(|i| match i {
            i if i + 1 == count => Vec::new(),
            i if i % 50 == 0 && i + 7 < count => vec![shas[i + 1].clone(), shas[i + 7].clone()],
            i => vec![shas[i + 1].clone()],
        })
        .collect();
    let started = std::time::Instant::now();
    let graph = layout_graph(
        shas.iter()
            .zip(&parents)
            .map(|(s, p)| (s.as_str(), p.as_slice())),
        false,
    );
    assert!(started.elapsed().as_secs_f32() < 2.0);
    assert_eq!(graph.rows.len(), count);
    assert!(graph.width <= 3, "freed lanes are reused: {}", graph.width);
    assert_connected(&graph);
}

#[test]
fn the_wip_row_is_dashed_down_to_head() {
    let owned = [
        ("wip".to_owned(), vec!["h".to_owned()]),
        ("o".to_owned(), vec!["h".to_owned()]),
        ("h".to_owned(), Vec::new()),
    ];
    let graph = layout_graph(owned.iter().map(|(s, p)| (s.as_str(), p.as_slice())), true);
    assert!(graph.rows[0].lower.iter().all(|e| e.dashed));
    assert_eq!(graph.rows[2].lane, 0, "HEAD keeps the WIP lane");
    assert!(graph.rows[1].lower.iter().any(|e| e.dashed && e.from == 0));
    assert!(graph.rows[1].lower.iter().any(|e| !e.dashed && e.from == 1));
}

#[test]
fn decorations_become_ordered_ref_pills() {
    let pills = parse_decorations(
        "tag: refs/tags/v1.0, refs/remotes/origin/main, HEAD -> refs/heads/main, refs/heads/dev, refs/remotes/origin/HEAD, refs/stash",
    );
    let shown: Vec<(RefKind, &str, bool)> = pills
        .iter()
        .map(|p| (p.kind, p.name.as_str(), p.current))
        .collect();
    assert_eq!(
        shown,
        [
            (RefKind::Local, "main", true),
            (RefKind::Local, "dev", false),
            (RefKind::Remote, "origin/main", false),
            (RefKind::Tag, "v1.0", false),
        ]
    );
    let detached = parse_decorations("HEAD, tag: refs/tags/v2");
    assert_eq!(
        (detached[0].kind, detached[0].current),
        (RefKind::Head, true)
    );
    assert!(parse_decorations("").is_empty());
    let tags = parse_tags("v1\u{1f}aaa\u{1f}\nv2\u{1f}ttt\u{1f}ccc\n\u{1f}x\u{1f}\n");
    assert_eq!(tags.len(), 2);
    assert_eq!((tags[1].name.as_str(), tags[1].sha.as_str()), ("v2", "ccc"));
    let remotes = ["origin".to_owned(), "origin/fork".to_owned()];
    assert_eq!(
        split_remote_ref("origin/fork/feat", &remotes),
        Some(("origin/fork", "feat"))
    );
    assert_eq!(
        split_remote_ref("origin/a/b", &remotes),
        Some(("origin", "a/b"))
    );
    assert_eq!(split_remote_ref("upstream/x", &remotes), None);
    assert_eq!(parse_track("ahead 2, behind 13"), (2, 13));
    assert_eq!(parse_track("behind 1"), (0, 1));
    assert_eq!(parse_track("gone"), (0, 0));
}

#[test]
fn stopped_operations_are_detected_from_git_dir_files() {
    let detect = |files: &[&str]| detect_in_progress(|name| files.contains(&name));
    assert_eq!(detect(&[]), None);
    assert_eq!(detect(&["MERGE_HEAD"]), Some(InProgress::Merge));
    assert_eq!(detect(&["rebase-merge"]), Some(InProgress::Rebase));
    assert_eq!(detect(&["rebase-apply"]), Some(InProgress::Rebase));
    assert_eq!(detect(&["rebase-apply", "rebase-apply/applying"]), None);
    assert_eq!(
        detect(&["rebase-merge", "CHERRY_PICK_HEAD"]),
        Some(InProgress::Rebase)
    );
    assert_eq!(detect(&["CHERRY_PICK_HEAD"]), Some(InProgress::CherryPick));
    assert_eq!(detect(&["REVERT_HEAD"]), Some(InProgress::Revert));
    assert!(!InProgress::Merge.can_skip() && InProgress::Rebase.can_skip());
    assert_eq!(
        InProgress::CherryPick.args(super::SequenceVerb::Skip),
        ["cherry-pick", "--skip"]
    );
}

#[test]
fn relative_dates_read_naturally() {
    let now = 1_800_000_000;
    let cases = [
        (now + 5, "in the future"),
        (now, "just now"),
        (now - 59, "just now"),
        (now - 60, "1 minute ago"),
        (now - 3599, "59 minutes ago"),
        (now - 7200, "2 hours ago"),
        (now - 86_400, "yesterday"),
        (now - 3 * 86_400, "3 days ago"),
        (now - 14 * 86_400, "2 weeks ago"),
        (now - 65 * 86_400, "2 months ago"),
        (now - 800 * 86_400, "2 years ago"),
    ];
    for (then, expected) in cases {
        assert_eq!(relative_time(now, then), expected, "{then}");
    }
}

fn commit(sha: &str, author: &str, subject: &str) -> LogCommit {
    LogCommit {
        sha: sha.to_owned(),
        parents: Vec::new(),
        author: author.to_owned(),
        time: 0,
        refs: String::new(),
        subject: subject.to_owned(),
    }
}

#[test]
fn search_matches_message_author_and_sha_prefix_and_wraps() {
    let commits = [
        commit("abc1234", "Ann", "Fix the Parser"),
        commit("def5678", "Bob", "docs"),
        commit("0123abc", "Cy", "parser tests"),
    ];
    assert_eq!(search_commits(&commits, "PARSER"), [0, 2]);
    assert_eq!(search_commits(&commits, "bob"), [1]);
    assert_eq!(
        search_commits(&commits, "abc"),
        [0],
        "sha matches by prefix"
    );
    assert!(search_commits(&commits, "  ").is_empty());
    let found = [0, 2];
    assert_eq!(step_match(&found, None, true), Some(0));
    assert_eq!(step_match(&found, Some(0), true), Some(2));
    assert_eq!(step_match(&found, Some(2), true), Some(0));
    assert_eq!(step_match(&found, Some(0), false), Some(2));
    assert_eq!(step_match(&found, Some(1), false), Some(0));
    assert_eq!(step_match(&[], None, true), None);
}

#[test]
fn hunks_number_lines_and_pair_them_side_by_side() {
    assert_eq!(hunk_start("@@ -12,3 +14,5 @@ fn main"), (12, 14));
    assert_eq!(hunk_start("@@ -1 +1 @@"), (1, 1));
    let hunk = Hunk {
        header: "@@ -10,4 +10,4 @@".to_owned(),
        lines: [
            " keep",
            "-old a",
            "-old b",
            "+new a",
            " tail\r",
            "+added",
            "\\ No newline",
        ]
        .map(str::to_owned)
        .to_vec(),
        added: 2,
        removed: 2,
    };
    let unified = unified_rows(&hunk);
    assert_eq!((unified[0].old, unified[0].new), (Some(10), Some(10)));
    assert_eq!((unified[3].old, unified[3].new), (None, Some(11)));
    assert_eq!(unified[4].text, "tail");
    assert_eq!(unified[6].kind, CellKind::Note);
    let split = split_rows(&hunk);
    assert_eq!(split.len(), 5);
    let pair = &split[1];
    assert_eq!(pair.left.as_ref().map(|c| c.text.as_str()), Some("old a"));
    assert_eq!(pair.right.as_ref().map(|c| c.number), Some(Some(11)));
    assert!(
        split[2].right.is_none(),
        "an unmatched removal leaves the right empty"
    );
    assert!(split[4].left.is_none() && split[4].right.is_some());
}

#[test]
fn numstat_counts_join_the_changed_files() {
    let stats = parse_numstat_z(b"3\t1\ta.rs\0-\t-\timg.png\0\n5\t0\tnew.rs\0");
    assert_eq!(stats.len(), 3);
    assert_eq!(stats[1], ("img.png".to_owned(), None, None));
    let files = merge_stats(
        vec![
            Change::new(ChangeKind::Modified, "a.rs"),
            Change::new(ChangeKind::Added, "new.rs"),
            Change::new(ChangeKind::Deleted, "gone.rs"),
        ],
        &stats,
    );
    assert_eq!((files[0].added, files[0].removed), (Some(3), Some(1)));
    assert_eq!(files[1].added, Some(5));
    assert_eq!(files[2].added, None);
}
