#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub color: usize,
    pub dashed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GraphRow {
    pub lane: usize,
    pub color: usize,
    pub merge: bool,
    pub upper: Vec<Edge>,
    pub lower: Vec<Edge>,
}

impl GraphRow {
    #[must_use]
    pub fn width(&self) -> usize {
        self.upper
            .iter()
            .chain(&self.lower)
            .map(|e| e.from.max(e.to) + 1)
            .fold(self.lane + 1, usize::max)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Graph {
    pub rows: Vec<GraphRow>,
    pub width: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Lane {
    target: String,
    color: usize,
    dashed: bool,
}

#[derive(Default)]
struct Layout {
    lanes: Vec<Option<Lane>>,
    next_color: usize,
    width: usize,
}

impl Layout {
    fn new_color(&mut self) -> usize {
        let color = self.next_color;
        self.next_color += 1;
        color
    }

    fn free_slot(&mut self) -> usize {
        if let Some(free) = self.lanes.iter().position(Option::is_none) {
            return free;
        }
        self.lanes.push(None);
        self.lanes.len() - 1
    }

    fn targets(&self, sha: &str) -> Vec<usize> {
        self.lanes
            .iter()
            .enumerate()
            .filter(|(_, lane)| lane.as_ref().is_some_and(|l| l.target == sha))
            .map(|(index, _)| index)
            .collect()
    }

    fn upper_edges(&self, sha: &str, node: usize) -> Vec<Edge> {
        self.lanes
            .iter()
            .enumerate()
            .filter_map(|(index, lane)| {
                let lane = lane.as_ref()?;
                let to = if lane.target == sha { node } else { index };
                Some(Edge {
                    from: index,
                    to,
                    color: lane.color,
                    dashed: lane.dashed,
                })
            })
            .collect()
    }

    fn place(&mut self, sha: &str) -> (usize, usize, Vec<usize>) {
        let matching = self.targets(sha);
        if let Some(&first) = matching.first() {
            let color = self.lanes[first].as_ref().map_or(0, |l| l.color);
            return (first, color, matching);
        }
        let slot = self.free_slot();
        (slot, self.new_color(), matching)
    }

    fn row(&mut self, sha: &str, parents: &[String], dashed: bool) -> GraphRow {
        let (node, color, matching) = self.place(sha);
        let upper = self.upper_edges(sha, node);
        for index in matching {
            self.lanes[index] = None;
        }
        let mut joins: Vec<(Edge, bool)> = Vec::new();
        if let Some(first) = parents.first() {
            self.lanes[node] = Some(Lane {
                target: first.clone(),
                color,
                dashed,
            });
        }
        for parent in parents.iter().skip(1) {
            joins.push(self.join_parent(node, parent));
        }
        let lower = self.lower_edges(node, &joins);
        self.width = self.width.max(self.lanes.len());
        while self.lanes.last().is_some_and(Option::is_none) {
            self.lanes.pop();
        }
        GraphRow {
            lane: node,
            color,
            merge: parents.len() > 1,
            upper,
            lower,
        }
    }

    fn join_parent(&mut self, node: usize, parent: &str) -> (Edge, bool) {
        if let Some(existing) = self.targets(parent).into_iter().find(|i| *i != node) {
            let color = self.lanes[existing].as_ref().map_or(0, |l| l.color);
            let edge = Edge {
                from: node,
                to: existing,
                color,
                dashed: false,
            };
            return (edge, false);
        }
        let slot = self.free_slot();
        let color = self.new_color();
        self.lanes[slot] = Some(Lane {
            target: parent.to_owned(),
            color,
            dashed: false,
        });
        let edge = Edge {
            from: node,
            to: slot,
            color,
            dashed: false,
        };
        (edge, true)
    }

    fn lower_edges(&self, node: usize, joins: &[(Edge, bool)]) -> Vec<Edge> {
        let fresh: Vec<usize> = joins
            .iter()
            .filter(|(_, fresh)| *fresh)
            .map(|(j, _)| j.to)
            .collect();
        let mut edges: Vec<Edge> = self
            .lanes
            .iter()
            .enumerate()
            .filter_map(|(index, lane)| {
                let lane = lane.as_ref()?;
                let from = if index == node || fresh.contains(&index) {
                    node
                } else {
                    index
                };
                Some(Edge {
                    from,
                    to: index,
                    color: lane.color,
                    dashed: lane.dashed,
                })
            })
            .collect();
        edges.extend(joins.iter().filter(|(_, fresh)| !fresh).map(|(j, _)| *j));
        edges
    }
}

/// Assigns lanes to commits listed newest first (topological order). `nodes` yields each
/// commit's id and parents; when `wip` is set the first node is the uncommitted work and the
/// lane down to its parent is dashed. There is no lane limit.
#[must_use]
pub fn layout_graph<'a, I>(nodes: I, wip: bool) -> Graph
where
    I: IntoIterator<Item = (&'a str, &'a [String])>,
{
    let mut layout = Layout::default();
    let rows = nodes
        .into_iter()
        .enumerate()
        .map(|(index, (sha, parents))| layout.row(sha, parents, wip && index == 0))
        .collect::<Vec<_>>();
    let width = rows
        .iter()
        .map(GraphRow::width)
        .fold(layout.width, usize::max);
    Graph { rows, width }
}
