use crate::tabs::Tab;
use crate::{BrowserState, GroupId, ProfileId, TabId, WindowId};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeDrop {
    Before(TabId),
    After(TabId),
    Inside(TabId),
    BeforeFolder(GroupId),
    AfterFolder(GroupId),
    InsideFolder(GroupId),
    SegmentEnd,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeLevel {
    Detach,
    Promote,
    Indent,
}

#[derive(Clone, Debug)]
pub struct TreeRow {
    pub id: TabId,
    pub depth: usize,
    pub descendants: usize,
    pub visible: bool,
    pub parent: Option<TabId>,
    pub folder: Option<GroupId>,
    pub segment: usize,
    pub position: usize,
    root: usize,
}

impl TreeRow {
    pub fn can_drop_on(&self, target: &Self) -> bool {
        self.segment == target.segment || self.folder != target.folder
    }
}

#[derive(Debug, Default)]
pub struct TreeIndex {
    pub rows: Vec<TreeRow>,
    indexes: HashMap<TabId, usize>,
    folders: HashSet<GroupId>,
}

impl TreeIndex {
    pub fn new(state: &BrowserState, window: &WindowId, profile: &ProfileId) -> Self {
        let Some(window) = state.windows.get(window).filter(|w| w.kind.shows_sidebar()) else {
            return Self::default();
        };
        let mut tree = Self::from_positions(
            state,
            window
                .tab_ids
                .iter()
                .enumerate()
                .filter_map(|(position, id)| {
                    let tab = state.tabs.get(id)?;
                    (&tab.profile_id == profile && tab.window_id == window.id)
                        .then_some((position, tab.as_ref()))
                }),
            |tab| tab.tree.parent_id.clone(),
        );
        tree.folders = state
            .groups
            .values()
            .filter(|g| !g.pinned && g.window_id == window.id && &g.profile_id == profile)
            .map(|g| g.id.clone())
            .collect();
        tree
    }

    pub(crate) fn from_positions<'a>(
        state: &BrowserState,
        tabs: impl IntoIterator<Item = (usize, &'a Tab)>,
        mut parent_of: impl FnMut(&Tab) -> Option<TabId>,
    ) -> Self {
        let mut tree = Self::default();
        let mut stack: Vec<usize> = Vec::new();
        let mut segment = 0;
        let mut folder = None;
        for (position, tab) in tabs {
            let id = &tab.id;
            if !eligible(state, tab) {
                tree.finish_branches(&mut stack, 0);
                segment += 1;
                continue;
            }
            let current_folder = state.group_of(id.as_str()).map(|group| group.id.clone());
            if folder != current_folder {
                tree.finish_branches(&mut stack, 0);
                segment += 1;
                folder = current_folder;
            }
            let parent = parent_of(tab)
                .and_then(|id| tree.indexes.get(&id).copied())
                .filter(|&i| stack.get(tree.rows[i].depth) == Some(&i));
            let depth = parent.map_or(0, |i| tree.rows[i].depth + 1);
            tree.finish_branches(&mut stack, depth);
            let index = tree.rows.len();
            let visible = parent.is_none_or(|i| {
                let row = &tree.rows[i];
                row.visible && !state.tabs[&row.id].tree.collapsed
            });
            tree.rows.push(TreeRow {
                id: id.clone(),
                depth,
                descendants: 0,
                visible,
                parent: parent.map(|i| tree.rows[i].id.clone()),
                folder: folder.clone(),
                segment,
                position,
                root: stack.first().copied().unwrap_or(index),
            });
            tree.indexes.insert(id.clone(), index);
            stack.push(index);
        }
        tree.finish_branches(&mut stack, 0);
        tree
    }

    fn finish_branches(&mut self, stack: &mut Vec<usize>, depth: usize) {
        for index in stack.drain(depth..) {
            self.rows[index].descendants = self.rows.len() - index - 1;
        }
    }

    pub fn row(&self, id: &TabId) -> Option<&TreeRow> {
        self.indexes.get(id).map(|&index| &self.rows[index])
    }

    pub fn has_folder(&self, id: &GroupId) -> bool {
        self.folders.contains(id)
    }

    pub(crate) fn root(&self, id: &TabId) -> Option<&TreeRow> {
        self.row(id).map(|row| &self.rows[row.root])
    }

    pub fn branch(&self, id: &TabId) -> Option<&[TreeRow]> {
        let index = *self.indexes.get(id)?;
        Some(&self.rows[index..=index + self.rows[index].descendants])
    }

    pub(crate) fn root_insertion(&self, position: usize) -> usize {
        let next = self.rows.partition_point(|row| row.position < position);
        let Some(row) = self.rows.get(next).filter(|row| row.depth > 0) else {
            return position;
        };
        self.rows[row.root + self.rows[row.root].descendants].position + 1
    }
}

pub(crate) fn eligible(state: &BrowserState, tab: &Tab) -> bool {
    !tab.live.peek
        && tab.live_item.is_none()
        && !tab.is_pinned()
        && state
            .group_of(tab.id.as_str())
            .is_none_or(|group| !group.pinned)
        && state.split_of(tab.id.as_str()).is_none()
}

impl BrowserState {
    pub fn with_tab_branches(&self, tabs: &[TabId]) -> Vec<TabId> {
        if !self.settings.tree_tabs {
            return tabs.to_vec();
        }
        let mut scopes = HashMap::new();
        let mut seen = HashSet::new();
        let mut members = Vec::new();
        for id in tabs {
            if !seen.insert(id.clone()) {
                continue;
            }
            members.push(id.clone());
            if let Some(tab) = self.tabs.get(id) {
                let tree = scopes
                    .entry((&tab.window_id, &tab.profile_id))
                    .or_insert_with(|| TreeIndex::new(self, &tab.window_id, &tab.profile_id));
                if let Some(branch) = tree.branch(id) {
                    members.extend(
                        branch[1..]
                            .iter()
                            .map(|row| row.id.clone())
                            .filter(|id| seen.insert(id.clone())),
                    );
                }
            }
        }
        members
    }

    pub fn single_tab_close(&self, tab: TabId, last_closes_window: bool) -> crate::Action {
        let tabs = self.tab_close_targets(vec![tab.clone()]);
        if tabs.len() > 1 {
            crate::Action::CloseBranchTabs {
                root: tab,
                tabs,
                last_closes_window,
                original_tree: Vec::new(),
            }
        } else {
            crate::Action::CloseTabs {
                tabs,
                last_closes_window,
            }
        }
    }

    pub fn tab_close_targets(&self, tabs: Vec<TabId>) -> Vec<TabId> {
        if !self.settings.tree_tabs
            || !tabs
                .iter()
                .any(|id| self.tabs.get(id).is_some_and(|tab| tab.tree.collapsed))
        {
            return tabs;
        }

        let mut trees = HashMap::new();
        let mut seen = HashSet::new();
        let mut closing = Vec::with_capacity(tabs.len());
        for id in tabs {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(tab) = self.tabs.get(&id).filter(|tab| tab.tree.collapsed) {
                let tree = trees
                    .entry((&tab.window_id, &tab.profile_id))
                    .or_insert_with(|| TreeIndex::new(self, &tab.window_id, &tab.profile_id));
                if let Some(branch) = tree.branch(&id) {
                    closing.push(id);
                    closing.extend(
                        branch[1..]
                            .iter()
                            .filter(|row| seen.insert(row.id.clone()))
                            .map(|row| row.id.clone()),
                    );
                    continue;
                }
            }
            closing.push(id);
        }
        closing
    }

    pub fn tree_branch_tabs(&self, tab: &TabId, descendants_only: bool) -> Option<Vec<TabId>> {
        if !self.settings.tree_tabs {
            return None;
        }
        let tree = self.tab_tree(tab)?;
        let branch = tree.branch(tab)?.get(1..).filter(|rows| !rows.is_empty())?;
        Some(
            (!descendants_only)
                .then(|| tab.clone())
                .into_iter()
                .chain(branch.iter().map(|row| row.id.clone()))
                .collect(),
        )
    }

    pub fn tab_tree(&self, tab: &TabId) -> Option<TreeIndex> {
        let tab = self.tabs.get(tab)?;
        let tree = TreeIndex::new(self, &tab.window_id, &tab.profile_id);
        tree.row(&tab.id)?;
        Some(tree)
    }
}
