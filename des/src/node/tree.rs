use std::{collections::VecDeque, fmt::Debug, iter::once, mem};

use super::HandlerId;

#[derive(Debug)]
pub struct AggregationTree<T> {
    root: AggregationTreeNode<T>,
}

#[derive(Default)]
struct AggregationTreeNode<T> {
    direct: Option<T>,
    children: Vec<(String, Box<AggregationTreeNode<T>>)>, // sort by string key
}

impl<T> AggregationTree<T> {
    pub fn insert(&mut self, id: HandlerId, leaf: T) {
        self.root.insert(id.str.as_ref(), leaf);
    }

    pub fn find(&self, id: &HandlerId) -> Option<&T> {
        self.root.find(id.str.as_ref())
    }

    pub fn own(&mut self) -> AggregationTree<T> {
        let mut swap = AggregationTree::<T>::default();
        mem::swap(&mut swap, self);
        swap
    }

    pub fn iter(&self) -> Iter<'_, T> {
        Iter {
            pending: VecDeque::from_iter(once(&self.root)),
        }
    }

    pub fn iter_mut(&mut self) -> IterMut<'_, T> {
        IterMut {
            pending: VecDeque::from_iter(once(&mut self.root)),
        }
    }
}

impl<T> AggregationTreeNode<T> {
    fn insert(&mut self, rem: &str, attachment: T) {
        if rem.is_empty() {
            assert!(self.direct.is_none(), "Attachment already exist");
            self.direct = Some(attachment);
        } else {
            // Assume the children have no matching prefixes
            // Matches will only be size 0 or 1
            // >1 would indicate that entries have a shared prefix

            if let Some((k, container)) = self.children.iter_mut().find(|(k, _)| rem.starts_with(k))
            {
                // Insert in already existing subtree
                container.insert(rem.trim_start_matches(&*k), attachment);
            } else if let Some((k, child)) =
                self.children.iter_mut().find(|(k, _)| k.starts_with(rem))
            {
                // Rewrite tree
                let mut parent = Box::new(AggregationTreeNode {
                    direct: Some(attachment),
                    children: Vec::new(),
                });

                mem::swap(child, &mut parent);

                // Old (to-be-child) value is now extracted
                // identifiers are reversed
                let (parent, child) = (child, parent);
                parent
                    .children
                    .push((k.trim_start_matches(rem).to_string(), child));
                *k = rem.to_string();
            } else {
                // No shared prefix

                self.children.push((
                    rem.to_string(),
                    Box::new(AggregationTreeNode {
                        direct: Some(attachment),
                        children: Vec::new(),
                    }),
                ));
            }
        }
    }

    fn find<'a>(&'a self, rem: &str) -> Option<&'a T> {
        if rem.is_empty() || self.children.is_empty() {
            return self.direct.as_ref();
        }

        // BrwCheck is stupid again
        let ind = self
            .children
            .iter()
            .find(|(k, _)| rem.starts_with(k))
            .and_then(|(k, v)| v.find(rem.trim_start_matches(&*k)))
            .is_some();

        if ind {
            Some(
                self.children
                    .iter()
                    .find(|(k, _)| rem.starts_with(k))
                    .and_then(|(k, v)| v.find(rem.trim_start_matches(&*k)))
                    .expect("illegal state"),
            )
        } else {
            let mut matches = self
                .children
                .iter()
                .filter(|(k, _)| k.starts_with(rem))
                .collect::<Vec<_>>();
            if matches.len() == 1 {
                matches.remove(0).1.direct.as_ref()
            } else {
                None
            }
        }
    }
}

impl<T> Default for AggregationTree<T> {
    fn default() -> Self {
        Self {
            root: AggregationTreeNode {
                direct: None,
                children: Vec::new(),
            },
        }
    }
}

impl<T: Debug> Debug for AggregationTreeNode<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TreeNode")
            .field("attach", &self.direct)
            .field("children", &self.children)
            .finish()
    }
}

// # Iter

pub struct Iter<'a, T> {
    pending: VecDeque<&'a AggregationTreeNode<T>>,
}

impl<'a, T> Iterator for Iter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(node) = self.pending.pop_front() {
            self.pending.extend(node.children.iter().map(|(_, v)| &**v));
            if let Some(direct) = node.direct.as_ref() {
                return Some(direct);
            }
        }
        None
    }
}

pub struct IterMut<'a, T> {
    pending: VecDeque<&'a mut AggregationTreeNode<T>>,
}

impl<'a, T> Iterator for IterMut<'a, T> {
    type Item = &'a mut T;

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(node) = self.pending.pop_front() {
            self.pending
                .extend(node.children.iter_mut().map(|(_, v)| &mut **v));
            if let Some(direct) = node.direct.as_mut() {
                return Some(direct);
            }
        }
        None
    }
}

// # Into Iter

pub struct IntoIter<T> {
    pending: VecDeque<(String, AggregationTreeNode<T>)>,
}

impl<T> Iterator for IntoIter<T> {
    type Item = (String, T);

    fn next(&mut self) -> Option<Self::Item> {
        while let Some((key, node)) = self.pending.pop_front() {
            self.pending.extend(
                node.children
                    .into_iter()
                    .map(|(next, v)| (key.clone() + &next, *v)),
            );
            if let Some(direct) = node.direct {
                return Some((key, direct));
            }
        }
        None
    }
}

impl<T> IntoIterator for AggregationTree<T> {
    type IntoIter = IntoIter<T>;
    type Item = (String, T);

    fn into_iter(self) -> Self::IntoIter {
        IntoIter {
            pending: VecDeque::from_iter(once((String::new(), self.root))),
        }
    }
}

// # From Iter

impl<T> FromIterator<(String, T)> for AggregationTree<T> {
    fn from_iter<I: IntoIterator<Item = (String, T)>>(iter: I) -> Self {
        let mut tree = AggregationTree::default();
        tree.extend(iter);
        tree
    }
}

impl<T> Extend<(String, T)> for AggregationTree<T> {
    fn extend<I: IntoIterator<Item = (String, T)>>(&mut self, iter: I) {
        for (id, leaf) in iter {
            self.root.insert(&id, leaf);
        }
    }
}
