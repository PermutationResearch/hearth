//! Deterministic diagnostics and bounded graph projections over specification nodes.
use super::{Issue, Node, Snapshot};
use crate::{Error, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

fn links(node: &Node) -> impl Iterator<Item = &str> {
    node.parent
        .iter()
        .chain(node.depends_on.iter())
        .map(String::as_str)
}

pub(super) fn validate(nodes: &[Node]) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut index = BTreeMap::new();
    for node in nodes {
        if index.insert(node.id.as_str(), node).is_some() {
            issues.push(Issue {
                code: "duplicate_id".into(),
                path: node.path.clone(),
                message: format!("duplicate spec ID {}", node.id),
            });
        }
    }
    for node in nodes {
        for target in links(node) {
            if !index.contains_key(target) {
                issues.push(Issue {
                    code: "missing_link".into(),
                    path: node.path.clone(),
                    message: format!("{} references missing spec {target}", node.id),
                });
            }
        }
    }
    // Reachability back to each node identifies every member of a cycle. The
    // 64-node cap makes the simple iterative traversal bounded and predictable.
    for node in nodes {
        let mut pending: Vec<_> = links(node).collect();
        let mut visited = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if id == node.id {
                issues.push(Issue {
                    code: "cycle".into(),
                    path: node.path.clone(),
                    message: format!("{} participates in a parent/dependency cycle", node.id),
                });
                break;
            }
            if visited.insert(id)
                && let Some(next) = index.get(id)
            {
                pending.extend(links(next));
            }
        }
    }
    issues
}

pub(super) fn query(snapshot: &Snapshot, id: Option<&str>, depth: usize) -> Result<Value> {
    let mut selected = BTreeSet::new();
    if let Some(id) = id {
        if snapshot.nodes.iter().filter(|n| n.id == id).count() != 1 {
            return Err(Error::Invalid(format!(
                "spec ID {id} is missing or duplicated"
            )));
        }
        let mut pending = VecDeque::from([(id, 0)]);
        while let Some((id, level)) = pending.pop_front() {
            if !selected.insert(id) || level == depth {
                continue;
            }
            for node in &snapshot.nodes {
                if node.id == id {
                    pending.extend(links(node).map(|link| (link, level + 1)));
                }
                if links(node).any(|link| link == id) {
                    pending.push_back((&node.id, level + 1));
                }
            }
        }
    } else {
        selected.extend(snapshot.nodes.iter().map(|n| n.id.as_str()));
    }
    let nodes: Vec<_> = snapshot
        .nodes
        .iter()
        .filter(|n| selected.contains(n.id.as_str()))
        .map(|n| json!({"id":n.id,"type":n.kind,"title":n.title,"status":n.status,"path":n.path}))
        .collect();
    let mut edges = Vec::new();
    for node in &snapshot.nodes {
        if !selected.contains(node.id.as_str()) {
            continue;
        }
        if let Some(parent) = &node.parent
            && selected.contains(parent.as_str())
        {
            edges.push(json!({"from":node.id,"to":parent,"type":"parent"}));
        }
        for dependency in &node.depends_on {
            if selected.contains(dependency.as_str()) {
                edges.push(json!({"from":node.id,"to":dependency,"type":"depends_on"}));
            }
        }
    }
    Ok(json!({"nodes":nodes,"edges":edges,"issues":snapshot.issues,"depth":depth}))
}
