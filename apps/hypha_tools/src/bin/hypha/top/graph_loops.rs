//! Loop detection: strongly connected components of the node graph, and the grading of
//! every node-to-node link.

use super::set;
use super::{Loop, LoopLevel, NodeFacts, NodeLink, TopicEnds};
use std::collections::BTreeMap;

/// Every node-to-node link, graded by the loop it is in.
pub(super) fn grade_links(
    node_count: usize,
    topics: &BTreeMap<String, TopicEnds>,
) -> Vec<NodeLink> {
    let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); node_count];
    for ends in topics.values() {
        for from in &ends.publishers {
            if let Some(list) = adjacency.get_mut(*from) {
                list.extend_from_slice(&ends.subscribers);
            }
        }
    }
    let loops = LoopSets::of(&adjacency);
    let mut links = Vec::new();
    for (topic, ends) in topics {
        for from in &ends.publishers {
            for to in &ends.subscribers {
                let level =
                    if loops.same_loop(*from, *to) { LoopLevel::Feedback } else { LoopLevel::None };
                links.push(NodeLink { from: *from, to: *to, topic: topic.clone(), level });
            }
        }
    }
    links
}

/// The strongly connected components of a directed graph, and which of them are loops.
pub(super) struct LoopSets {
    /// The component of every vertex.
    pub component: Vec<usize>,
    /// Per component: more than one vertex, or one vertex with an edge to itself.
    pub is_loop: Vec<bool>,
}

impl LoopSets {
    pub(crate) fn of(adjacency: &[Vec<usize>]) -> Self {
        let (component, component_count) = strongly_connected(adjacency);
        let mut size: Vec<usize> = vec![0; component_count];
        for id in &component {
            if let Some(slot) = size.get_mut(*id) {
                *slot = slot.saturating_add(1);
            }
        }
        let mut is_loop: Vec<bool> = size.iter().map(|count| *count > 1).collect();
        for (vertex, list) in adjacency.iter().enumerate() {
            if list.contains(&vertex)
                && let Some(id) = component.get(vertex)
            {
                set(&mut is_loop, *id, true);
            }
        }
        Self { component, is_loop }
    }

    /// True when `a` and `b` lie in one loop.
    pub(crate) fn same_loop(&self, a: usize, b: usize) -> bool {
        let (Some(first), Some(second)) = (self.component.get(a), self.component.get(b)) else {
            return false;
        };
        first == second && self.is_loop.get(*first) == Some(&true)
    }
}

/// A vertex no component holds yet.
const UNASSIGNED: usize = usize::MAX;

/// Kosaraju's algorithm with explicit stacks: the component id of every vertex, and the
/// number of components.
fn strongly_connected(adjacency: &[Vec<usize>]) -> (Vec<usize>, usize) {
    let count = adjacency.len();
    let mut visited = vec![false; count];
    let mut finished: Vec<usize> = Vec::with_capacity(count);
    // (vertex, index of the next successor to visit)
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for root in 0..count {
        if visited.get(root) == Some(&true) {
            continue;
        }
        set(&mut visited, root, true);
        stack.push((root, 0));
        while let Some(&(vertex, next)) = stack.last() {
            let successor = adjacency.get(vertex).and_then(|list| list.get(next)).copied();
            let Some(target) = successor else {
                finished.push(vertex);
                stack.pop();
                continue;
            };
            if let Some(top) = stack.last_mut() {
                top.1 = next.saturating_add(1);
            }
            if visited.get(target) == Some(&false) {
                set(&mut visited, target, true);
                stack.push((target, 0));
            }
        }
    }

    let mut reversed: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (from, list) in adjacency.iter().enumerate() {
        for to in list {
            if let Some(sources) = reversed.get_mut(*to) {
                sources.push(from);
            }
        }
    }

    let mut component = vec![UNASSIGNED; count];
    let mut next_id: usize = 0;
    let mut pending: Vec<usize> = Vec::new();
    for root in finished.iter().rev() {
        if component.get(*root) != Some(&UNASSIGNED) {
            continue;
        }
        set(&mut component, *root, next_id);
        pending.push(*root);
        while let Some(vertex) = pending.pop() {
            let sources = reversed.get(vertex).map_or(&[][..], Vec::as_slice);
            for source in sources {
                if component.get(*source) == Some(&UNASSIGNED) {
                    set(&mut component, *source, next_id);
                    pending.push(*source);
                }
            }
        }
        next_id = next_id.saturating_add(1);
    }
    (component, next_id)
}

/// Every loop between nodes, graded by its worst link.
pub(super) fn collect_loops(nodes: &[NodeFacts<'_>], links: &[NodeLink]) -> Vec<Loop> {
    let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for link in links {
        if let Some(list) = adjacency.get_mut(link.from) {
            list.push(link.to);
        }
    }
    let sets = LoopSets::of(&adjacency);
    let mut loops = Vec::new();
    for (component, is_loop) in sets.is_loop.iter().enumerate() {
        if !is_loop {
            continue;
        }
        let mut members: Vec<String> = Vec::new();
        for (vertex, id) in sets.component.iter().enumerate() {
            if *id == component
                && let Some(node) = nodes.get(vertex)
            {
                members.push(node.name.to_string());
            }
        }
        members.sort();
        let mut level = LoopLevel::Feedback;
        for link in links {
            let inside = sets.component.get(link.from) == Some(&component)
                && sets.component.get(link.to) == Some(&component);
            if inside {
                level = level.max(link.level);
            }
        }
        loops.push(Loop { nodes: members, level });
    }
    loops.sort_by(|a, b| b.level.cmp(&a.level).then_with(|| a.nodes.cmp(&b.nodes)));
    loops
}
