//! Split topology, recovery and ownership decisions. No UI or transport handles.
use crate::sessions::{InvalidListing, valid_path};
use serde::{Deserialize, Serialize};

pub fn order(path: &str) -> Vec<bool> {
    path.bytes()
        .step_by(4)
        .map(|x| matches!(x, b'R' | b'D'))
        .collect()
}
pub fn focus(mut flags: impl Iterator<Item = bool>) -> usize {
    flags.position(|v| v).unwrap_or(0)
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum Node<T> {
    Leaf(T),
    Split {
        vertical: bool,
        fraction: f32,
        left: Box<Node<T>>,
        right: Box<Node<T>>,
    },
}
impl<T: Clone + PartialEq> Node<T> {
    pub fn leaves(&self) -> Vec<T> {
        match self {
            Self::Leaf(v) => vec![v.clone()],
            Self::Split { left, right, .. } => {
                let mut list = left.leaves();
                list.extend(right.leaves());
                list
            }
        }
    }
    pub fn split(&mut self, at: &T, other: &T, vertical: bool) {
        self.split_at(at, other, vertical, false, 0.5);
    }
    pub fn split_at(&mut self, at: &T, other: &T, vertical: bool, before: bool, share: f32) {
        match self {
            Self::Leaf(v) if v == at => {
                let (first, second) = if before {
                    (other.clone(), v.clone())
                } else {
                    (v.clone(), other.clone())
                };
                *self = Self::Split {
                    vertical,
                    fraction: if before { share } else { 1. - share },
                    left: Box::new(Self::Leaf(first)),
                    right: Box::new(Self::Leaf(second)),
                }
            }
            Self::Leaf(_) => {}
            Self::Split { left, right, .. } => {
                left.split_at(at, other, vertical, before, share);
                right.split_at(at, other, vertical, before, share)
            }
        }
    }
    pub fn swap(&mut self, a: &T, b: &T) {
        match self {
            Self::Leaf(v) if v == a => *v = b.clone(),
            Self::Leaf(v) if v == b => *v = a.clone(),
            Self::Leaf(_) => {}
            Self::Split { left, right, .. } => {
                left.swap(a, b);
                right.swap(a, b)
            }
        }
    }
    pub fn remove(&mut self, at: &T) -> bool {
        match self {
            Self::Leaf(v) => v == at,
            Self::Split { left, right, .. } => {
                if left.remove(at) {
                    *self = (**right).clone()
                } else if right.remove(at) {
                    *self = (**left).clone()
                }
                false
            }
        }
    }
    pub fn equalize(&mut self) {
        if let Self::Split {
            left,
            right,
            fraction,
            vertical,
        } = self
        {
            left.equalize();
            right.equalize();
            let n = left.units(*vertical);
            *fraction = n / (n + right.units(*vertical));
        }
    }
    fn units(&self, axis: bool) -> f32 {
        match self {
            Self::Leaf(_) => 1.,
            Self::Split {
                left,
                right,
                vertical,
                ..
            } if *vertical == axis => left.units(axis) + right.units(axis),
            Self::Split { left, right, .. } => left.units(axis).max(right.units(axis)),
        }
    }
    pub fn set_ratio(&mut self, path: &[bool], value: f32) {
        if let Self::Split {
            fraction,
            left,
            right,
            ..
        } = self
        {
            if path.is_empty() {
                *fraction = value.clamp(0.10, 0.90)
            } else if path[0] {
                right.set_ratio(&path[1..], value)
            } else {
                left.set_ratio(&path[1..], value)
            }
        }
    }
}

pub fn ratio(fraction: f32) -> usize {
    (fraction * 1000.).round().clamp(1., 999.) as usize
}

pub fn collect<T: Clone>(node: &Node<T>, path: &str, out: &mut Vec<(T, String)>) {
    match node {
        Node::Leaf(v) => out.push((v.clone(), path.to_owned())),
        Node::Split {
            vertical,
            fraction,
            left,
            right,
        } => {
            let n = ratio(*fraction);
            let (a, b) = if *vertical { ('L', 'R') } else { ('U', 'D') };
            collect(left, &format!("{path}{a}{n:03}"), out);
            collect(right, &format!("{path}{b}{n:03}"), out);
        }
    }
}
/// In display order, L precedes R and U precedes D. Missing siblings collapse
/// without changing any surviving split's axis or first-child thousandths.
#[derive(Debug, PartialEq, Serialize)]
pub enum SplitPlan {
    Leaf(usize),
    Split(bool, u16, Box<SplitPlan>, Box<SplitPlan>),
}
impl SplitPlan {
    pub fn build(paths: &[&str], index: usize, depth: usize) -> Result<Self, InvalidListing> {
        if paths.is_empty() || (depth == 0 && paths.iter().any(|p| !valid_path(p))) {
            return Err(InvalidListing);
        }
        if paths.len() == 1 {
            return Ok(Self::Leaf(index));
        }
        let first = paths[0].get(depth..depth + 4).ok_or(InvalidListing)?;
        let horizontal = first.starts_with(['L', 'R']);
        let n = first[1..].parse().map_err(|_| InvalidListing)?;
        let mut mid = 0;
        for (i, path) in paths.iter().enumerate() {
            let part = path.get(depth..depth + 4).ok_or(InvalidListing)?;
            if part[1..] != first[1..] || part.starts_with(['L', 'R']) != horizontal {
                return Err(InvalidListing);
            }
            if part.starts_with(['L', 'U']) {
                if i != mid {
                    return Err(InvalidListing);
                }
                mid += 1;
            }
        }
        if mid == 0 || mid == paths.len() {
            return Self::build(paths, index, depth + 4);
        }
        Ok(Self::Split(
            horizontal,
            n,
            Box::new(Self::build(&paths[..mid], index, depth + 4)?),
            Box::new(Self::build(&paths[mid..], index + mid, depth + 4)?),
        ))
    }
}

#[test]
fn directional_split_only_changes_the_target_leaf() {
    let mut root = Node::Leaf(1);
    root.split_at(&1, &2, true, false, 0.4);
    root.split_at(&2, &3, false, true, 0.35);
    let mut paths = Vec::new();
    collect(&root, "", &mut paths);
    assert_eq!(
        paths,
        [
            (1, "L600".into()),
            (3, "R600U350".into()),
            (2, "R600D350".into())
        ]
    );
    root.remove(&3);
    assert_eq!(root.leaves(), [1, 2]);
}

#[test]
fn restore_mixed_axes_without_rebalancing() {
    use SplitPlan::*;
    assert_eq!(
        SplitPlan::build(&["L373", "R373U621", "R373D621"], 0, 0).unwrap(),
        Split(
            true,
            373,
            Box::new(Leaf(0)),
            Box::new(Split(false, 621, Box::new(Leaf(1)), Box::new(Leaf(2))))
        )
    );
    for paths in [
        ["R500", "L500"],
        ["U100", "D500"],
        ["L500", "U500"],
        ["L500", "L500"],
        ["U000", "D000"],
    ] {
        assert!(SplitPlan::build(&paths, 0, 0).is_err());
    }
}

impl SplitPlan {
    pub fn mount<T: Clone>(&self, panes: &[T]) -> Node<T> {
        match self {
            Self::Leaf(i) => Node::Leaf(panes[*i].clone()),
            Self::Split(vertical, n, a, b) => Node::Split {
                vertical: *vertical,
                fraction: *n as f32 / 1000.,
                left: Box::new(a.mount(panes)),
                right: Box::new(b.mount(panes)),
            },
        }
    }
}

/// Scope by first-hop account. Prefer a live handle over a duplicate listing.
/// Keep visible members for whole-group restore, but hide fully open groups.
#[derive(Deserialize)]
pub struct Candidate(
    pub String,
    pub String,
    pub String,
    pub String,
    pub bool,
    pub bool,
);
#[derive(Serialize, Debug, PartialEq)]
pub struct Group {
    pub members: Vec<usize>,
    pub focus: usize,
}
pub fn groups(rows: &[Candidate]) -> Vec<Group> {
    use std::collections::HashMap;
    let mut unique: HashMap<_, (usize, usize)> = HashMap::new();
    let mut buckets = HashMap::new();
    let mut result: Vec<Group> = vec![];
    for (i, Candidate(scope, id, group, _, _, open)) in rows.iter().enumerate() {
        if let Some(&(b, m)) = unique.get(&(scope, id)) {
            if *open {
                result[b].members[m] = i;
            }
            continue;
        }
        let b = if group.is_empty() {
            result.len()
        } else {
            *buckets.entry((scope, group)).or_insert(result.len())
        };
        if b == result.len() {
            result.push(Group {
                members: vec![],
                focus: 0,
            });
        }
        unique.insert((scope, id), (b, result[b].members.len()));
        result[b].members.push(i);
    }
    result.retain(|g| g.members.iter().any(|i| !rows[*i].5));
    for g in &mut result {
        g.members.sort_by_cached_key(|i| order(&rows[*i].3));
        g.focus = focus(g.members.iter().map(|i| rows[*i].4));
    }
    result
}

/// JNI exchanges only paths and leaf indices, on layout changes, never frames.
#[cfg(any(feature = "ffi", test))]
pub(crate) fn request(json: &str) -> Option<Vec<u8>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Edit {
        Groups(Vec<Candidate>),
        Restore(Vec<String>),
        Split(Vec<String>, usize, bool),
        Close(Vec<String>, usize),
        Resize(Vec<String>, Vec<bool>, f32),
    }
    let edit = serde_json::from_str::<Edit>(json).ok()?;
    let paths = match &edit {
        Edit::Groups(rows) => return serde_json::to_vec(&groups(rows)).ok(),
        Edit::Restore(v) | Edit::Split(v, ..) | Edit::Close(v, ..) | Edit::Resize(v, ..) => v,
    };
    let n = paths.len();
    let mut node = if n == 1 && paths[0].is_empty() {
        Node::Leaf(0)
    } else {
        SplitPlan::build(&paths.iter().map(String::as_str).collect::<Vec<_>>(), 0, 0)
            .ok()?
            .mount(&(0..n).collect::<Vec<_>>())
    };
    match edit {
        Edit::Split(ref v, i, axis) if i < n && v[i].len() < 128 => node.split(&i, &n, axis),
        Edit::Close(_, i) if i < n && n > 1 => {
            node.remove(&i);
        }
        Edit::Resize(_, ref path, fraction) => node.set_ratio(path, fraction),
        Edit::Restore(_) => (),
        _ => return None,
    }
    let mut entries = vec![];
    collect(&node, "", &mut entries);
    serde_json::to_vec(&(node, entries)).ok()
}

#[test]
fn edit_and_recover() {
    let run = |json| {
        serde_json::from_slice::<serde_json::Value>(&request(json).unwrap()).unwrap()[1].clone()
    };
    assert_eq!(
        run(r#"{"split":[[""],0,false]}"#),
        serde_json::json!([[0, "U500"], [1, "D500"]])
    );
    assert_eq!(
        run(r#"{"split":[["L300","R300"],0,false]}"#),
        serde_json::json!([[0, "L300U500"], [2, "L300D500"], [1, "R300"]])
    );
    assert_eq!(
        run(r#"{"resize":[["L300U500","L300D500","R300"],[false],0.4]}"#),
        serde_json::json!([[0, "L300U400"], [1, "L300D400"], [2, "R300"]])
    );
    assert_eq!(
        run(r#"{"close":[["L300U400","L300D400","R300"],1]}"#),
        serde_json::json!([[0, "L300"], [2, "R300"]])
    );
    let r = |host: &str, id: &str, path: &str, open| {
        Candidate(
            host.into(),
            id.into(),
            "group".into(),
            path.into(),
            path == "R400",
            open,
        )
    };
    assert_eq!(
        groups(&[
            r("a", "2", "R400", false),
            r("a", "1", "L400", false),
            r("a", "1", "L400", true),
            r("b", "2", "R400", true)
        ]),
        vec![Group {
            members: vec![2, 0],
            focus: 1
        }]
    );
}
