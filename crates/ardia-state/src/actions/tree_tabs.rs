use super::*;
use crate::tab_tree::{TreeDrop, TreeIndex, TreeLevel, eligible};
use crate::tabs::TreeMeta;

impl Tx<'_> {
    fn require_tree(&self, tab: &TabId) -> Result<TreeIndex, ActionError> {
        if !self.s.settings.tree_tabs {
            return Err(ActionError::Invalid("Tree Tabs is turned off"));
        }
        self.s
            .tab_tree(tab)
            .ok_or(ActionError::Invalid("this tab is outside the tree"))
    }

    pub(super) fn toggle_tab_branch(&mut self, tab: &TabId) -> Result<(), ActionError> {
        let tree = self.require_tree(tab)?;
        let branch = tree.branch(tab).unwrap();
        if branch.len() == 1 {
            return Ok(());
        }
        let root = self.s.tabs[tab].clone();
        let collapse = !root.tree.collapsed;
        if collapse
            && let Some(active) = self.s.windows[&root.window_id]
                .active_tab_ids
                .get(&root.profile_id)
            && branch[1..].iter().any(|row| &row.id == active)
        {
            self.switch_to(tab);
            if self.s.windows[&root.window_id]
                .active_tab_ids
                .get(&root.profile_id)
                != Some(tab)
            {
                return Ok(());
            }
        }
        self.tab_mut(tab).unwrap().tree.collapsed = collapse;
        Ok(())
    }

    pub(super) fn collapse_other_tab_trees(
        &mut self,
        window: &WindowId,
        profile: &ProfileId,
    ) -> Result<(), ActionError> {
        let window = self.require_window(window)?;
        if !self.s.settings.tree_tabs || &window.profile_id != profile {
            return Ok(());
        }
        let tree = TreeIndex::new(self.s, &window.id, profile);
        let active_root = window.active_tab().and_then(|tab| tree.root(tab));
        for row in tree.rows.iter().filter(|row| {
            row.depth == 0
                && row.descendants > 0
                && active_root.is_none_or(|root| root.id != row.id)
        }) {
            if !self.s.tabs[&row.id].tree.collapsed {
                self.tab_mut(&row.id).unwrap().tree.collapsed = true;
            }
        }
        Ok(())
    }

    pub(super) fn reveal_tree_tab(&mut self, tab: &TabId) {
        if !self.s.settings.tree_tabs {
            return;
        }
        let Some(origin) = self.s.tabs.get(tab).cloned() else {
            return;
        };
        let mut child = tab.clone();
        let mut seen = HashSet::new();
        while let Some(parent) = self
            .s
            .tabs
            .get(&child)
            .and_then(|t| t.tree.parent_id.clone())
        {
            let Some(target) =
                self.s.tabs.get(&parent).filter(|t| {
                    t.window_id == origin.window_id && t.profile_id == origin.profile_id
                })
            else {
                break;
            };
            if !seen.insert(parent.clone()) {
                break;
            }
            if target.tree.collapsed {
                self.tab_mut(&parent).unwrap().tree.collapsed = false;
            }
            child = parent;
        }
    }

    pub(super) fn change_tree_level(
        &mut self,
        tab: &TabId,
        level: TreeLevel,
    ) -> Result<(), ActionError> {
        let tree = self.require_tree(tab)?;
        let row = tree.row(tab).unwrap();
        let drop = match level {
            TreeLevel::Detach => TreeDrop::SegmentEnd,
            TreeLevel::Promote => {
                let Some(parent) = &row.parent else {
                    return Ok(());
                };
                TreeDrop::After(parent.clone())
            }
            TreeLevel::Indent => {
                let Some(previous) = tree.rows.iter().rev().find(|other| {
                    other.position < row.position
                        && other.segment == row.segment
                        && other.parent == row.parent
                        && other.depth == row.depth
                }) else {
                    return Ok(());
                };
                TreeDrop::Inside(previous.id.clone())
            }
        };
        self.move_tree(tab, drop)
    }

    pub(super) fn move_tree(&mut self, tab: &TabId, drop: TreeDrop) -> Result<(), ActionError> {
        let tree = self.require_tree(tab)?;
        let branch = tree.branch(tab).unwrap();
        let source = &branch[0];
        let rows = match &drop {
            TreeDrop::Before(target) | TreeDrop::After(target) | TreeDrop::Inside(target) => tree
                .branch(target)
                .filter(|rows| rows[0].segment == source.segment)
                .ok_or(ActionError::Invalid(
                    "tree drops must stay in the same segment",
                ))?,
            TreeDrop::SegmentEnd => &[],
        };
        let moving: HashSet<_> = branch.iter().map(|row| &row.id).collect();
        if rows.first().is_some_and(|row| moving.contains(&row.id)) {
            return Err(ActionError::Invalid("a branch cannot be dropped on itself"));
        }
        let window = self.s.tabs[tab].window_id.clone();
        let original = self.s.windows[&window].tab_ids.clone();
        let (position, parent, open) = match drop {
            TreeDrop::Before(_) => (rows[0].position, rows[0].parent.clone(), false),
            TreeDrop::After(_) => (
                rows.last().unwrap().position + 1,
                rows[0].parent.clone(),
                false,
            ),
            TreeDrop::Inside(target) => (rows.last().unwrap().position + 1, Some(target), true),
            TreeDrop::SegmentEnd => {
                let tail = tree
                    .rows
                    .iter()
                    .rfind(|row| row.segment == source.segment)
                    .unwrap();
                (tail.position + 1, None, false)
            }
        };
        let mut order = original.clone();
        order.retain(|id| !moving.contains(id));
        let at = position
            - branch
                .iter()
                .take_while(|row| row.position < position)
                .count();
        order.splice(at..at, branch.iter().map(|row| row.id.clone()));
        if order != original {
            self.window_mut(&window).unwrap().tab_ids = order.clone();
            self.reorder_window(&window);
            if self.s.windows[&window].tab_ids != order {
                return Err(ActionError::Invalid(
                    "native tab placement conflicts with the tree drop",
                ));
            }
        }
        if self.s.tabs[tab].tree.parent_id != parent {
            self.tab_mut(tab).unwrap().tree.parent_id = parent.clone();
        }
        if open
            && let Some(parent) = parent
            && self.s.tabs[&parent].tree.collapsed
        {
            self.tab_mut(&parent).unwrap().tree.collapsed = false;
        }
        Ok(())
    }

    pub(super) fn normalize_tab_trees(&mut self, prev: &BrowserState, tracked: bool) {
        let containers_changed = !Arc::ptr_eq(&self.s.groups, &prev.groups)
            || !Arc::ptr_eq(&self.s.splits, &prev.splits);
        let enabled = self.s.settings.tree_tabs && !prev.settings.tree_tabs;
        let changed = tracked.then(|| {
            self.out
                .changes
                .tabs
                .iter()
                .filter(|id| tab_structure_changed(prev.tabs.get(*id), self.s.tabs.get(*id)))
                .filter_map(|id| self.s.tabs.get(id).map(|t| t.window_id.clone()))
                .collect::<HashSet<_>>()
        });
        let windows: Vec<_> = self
            .s
            .windows
            .values()
            .filter(|w| {
                enabled
                    || containers_changed
                    || changed.as_ref().is_none_or(|ids| ids.contains(&w.id))
                    || prev.windows.get(&w.id).is_none_or(|before| {
                        !Arc::ptr_eq(before, w)
                            && (before.tab_ids != w.tab_ids || before.kind != w.kind)
                    })
            })
            .cloned()
            .collect();
        for window in &windows {
            let mut updates = Vec::new();
            let mut profiles: IndexMap<&ProfileId, Vec<(usize, &Tab)>> = IndexMap::new();
            for (position, id) in window.tab_ids.iter().enumerate() {
                let Some(tab) = self.s.tabs.get(id) else {
                    continue;
                };
                if window.kind.shows_sidebar() && tab.window_id == window.id {
                    profiles
                        .entry(&tab.profile_id)
                        .or_default()
                        .push((position, tab));
                }
                if tab.tree != TreeMeta::default()
                    && (!window.kind.shows_sidebar() || !eligible(self.s, tab))
                {
                    updates.push((id.clone(), TreeMeta::default()));
                }
            }
            for tabs in profiles
                .into_values()
                .filter(|tabs| tabs.iter().any(|(_, t)| t.tree != TreeMeta::default()))
            {
                let mut promoted = HashMap::new();
                let tree = TreeIndex::from_positions(self.s, tabs, |tab| {
                    let previous = prev.tabs.get(&tab.id);
                    if previous.is_some_and(|old| {
                        old.window_id != tab.window_id || old.profile_id != tab.profile_id
                    }) {
                        return None;
                    }
                    let parent = tab.tree.parent_id.as_ref()?;
                    if previous.is_none_or(|old| old.tree.parent_id.as_ref() != Some(parent)) {
                        return Some(parent.clone());
                    }
                    surviving_parent(self.s, prev, tab, parent, &mut promoted)
                });
                for row in tree.rows {
                    let tab = &self.s.tabs[&row.id];
                    let meta = TreeMeta {
                        parent_id: row.parent,
                        collapsed: tab.tree.collapsed
                            && row.descendants != 0
                            && prev.tabs.get(&tab.id).is_none_or(|old| {
                                old.window_id == tab.window_id && old.profile_id == tab.profile_id
                            }),
                    };
                    if tab.tree != meta {
                        updates.push((row.id, meta));
                    }
                }
            }
            for (id, tree) in updates {
                self.tab_mut(&id).unwrap().tree = tree;
            }
        }
        if self.s.settings.tree_tabs {
            let windows: HashSet<_> = windows.iter().map(|w| &w.id).collect();
            let active: Vec<_> = self
                .s
                .windows
                .values()
                .filter(|w| {
                    windows.contains(&w.id)
                        || prev
                            .windows
                            .get(&w.id)
                            .is_none_or(|before| before.active_tab() != w.active_tab())
                })
                .filter_map(|w| w.active_tab().cloned())
                .collect();
            for id in active {
                self.reveal_tree_tab(&id);
            }
        }
    }
}

fn tab_structure_changed(old: Option<&Arc<Tab>>, new: Option<&Arc<Tab>>) -> bool {
    match (old, new) {
        (Some(old), Some(new)) => {
            old.profile_id != new.profile_id
                || old.window_id != new.window_id
                || old.pin != new.pin
                || old.live.peek != new.live.peek
                || old.live_item.is_some() != new.live_item.is_some()
                || old.tree != new.tree
        }
        _ => old.is_some() || new.is_some(),
    }
}

fn surviving_parent(
    next: &BrowserState,
    prev: &BrowserState,
    child: &Tab,
    parent: &TabId,
    promoted: &mut HashMap<TabId, Option<TabId>>,
) -> Option<TabId> {
    let mut path = Vec::new();
    let mut cursor = parent.clone();
    let outcome = loop {
        if let Some(result) = promoted.get(&cursor) {
            break result.clone();
        }
        if next.tabs.get(&cursor).is_some_and(|p| {
            p.window_id == child.window_id && p.profile_id == child.profile_id && eligible(next, p)
        }) {
            break Some(cursor);
        }
        let Some(old) = prev
            .tabs
            .get(&cursor)
            .filter(|p| p.window_id == child.window_id && p.profile_id == child.profile_id)
        else {
            break None;
        };
        path.push(cursor.clone());
        promoted.insert(cursor, None);
        let Some(ancestor) = &old.tree.parent_id else {
            break None;
        };
        cursor = ancestor.clone();
    };
    for id in path {
        promoted.insert(id, outcome.clone());
    }
    outcome
}
