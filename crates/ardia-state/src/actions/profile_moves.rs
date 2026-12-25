use super::*;

type Arrivals = HashMap<(WindowId, u8), TabId>;

impl Tx<'_> {
    pub(super) fn move_tabs_to_profile(
        &mut self,
        tabs: &[TabId],
        profile: &ProfileId,
        before: Option<&TabId>,
        background: bool,
    ) -> Result<(), ActionError> {
        if !self.s.profiles.contains_key(profile) || profile.is_incognito() {
            return Err(ActionError::Invalid("no such profile"));
        }
        self.show_parked_pins_for(tabs, profile);
        let mut last = None;
        let mut arrivals = Arrivals::new();
        for id in tabs {
            if self.move_tab_into_profile(id, profile, before, &mut arrivals) {
                last = Some(id.clone());
            }
        }
        if let Some(last) = &last {
            self.out.tab = Some(last.clone());
            if !background {
                self.switch_to(&self.visible_profile_arrival(last));
            }
        }
        Ok(())
    }

    fn show_parked_pins_for(&mut self, tabs: &[TabId], profile: &ProfileId) {
        let mut windows: Vec<WindowId> = Vec::new();
        for id in tabs {
            let Some(tab) = self.s.tabs.get(id) else {
                continue;
            };
            let regular = self
                .s
                .windows
                .get(&tab.window_id)
                .is_some_and(|w| w.kind == WindowKind::Main);
            if regular && !tab.profile_id.is_incognito() && !windows.contains(&tab.window_id) {
                windows.push(tab.window_id.clone());
            }
        }
        for window in &windows {
            self.adopt_parked_pins(window, profile);
        }
    }

    fn move_tab_into_profile(
        &mut self,
        id: &TabId,
        profile: &ProfileId,
        before: Option<&TabId>,
        arrivals: &mut Arrivals,
    ) -> bool {
        let Some(tab) = self.s.tabs.get(id).cloned() else {
            return false;
        };
        if tab.profile_id == *profile || tab.profile_id.is_incognito() {
            return false;
        }
        let Some(window) = self.s.windows.get(&tab.window_id).cloned() else {
            return false;
        };
        if window.kind == WindowKind::Incognito {
            return false;
        }
        self.remove_tabs(std::slice::from_ref(id), false);
        let Some(w) = self.s.windows.get(&window.id).cloned() else {
            return false;
        };
        let section = (window.id.clone(), section_rank(&tab, &HashSet::new()));
        let index = before
            .filter(|b| *b != id)
            .and_then(|b| w.tab_ids.iter().position(|t| t == b))
            .or_else(|| {
                arrivals
                    .get(&section)
                    .filter(|a| *a != id)
                    .and_then(|a| w.tab_ids.iter().position(|t| t == a))
                    .map(|i| i + 1)
            })
            .unwrap_or_else(|| {
                let at = self.arrival_index(&w, profile);
                if self.s.settings.tree_tabs && section.1 == 2 {
                    crate::tab_tree::TreeIndex::new(self.s, &window.id, profile).root_insertion(at)
                } else {
                    at
                }
            });
        let mut moved = (*tab).clone();
        moved.move_to_profile(profile.clone());
        moved.page = if tab.page.has_page() && !tab.url.is_empty() {
            TabPage::loaded_at(&tab.url)
        } else if tab.page.has_page() || matches!(tab.page.kind, PageKind::Frozen { .. }) {
            TabPage::IDLE
        } else {
            TabPage {
                kind: tab.page.kind.clone(),
                wake: None,
                nav: None,
                nav_seq: 0,
                made_by: None,
            }
        };
        moved.last_active_at = self.now;
        moved.live = Default::default();
        Arc::make_mut(&mut self.s.tabs).insert(id.clone(), Arc::new(moved));
        self.note_tab(id, Topics::TABS, false);
        if let Some(win) = self.window_mut(&window.id) {
            let at = index.min(win.tab_ids.len());
            win.tab_ids.insert(at, id.clone());
            win.active_tab_ids
                .entry(profile.clone())
                .or_insert_with(|| id.clone());
        }
        self.reorder_window(&window.id);
        arrivals.insert(section, id.clone());
        true
    }

    pub(super) fn move_group_to_profile(
        &mut self,
        group: &GroupId,
        profile: &ProfileId,
        background: bool,
        place: Option<&GroupPlace>,
    ) -> Result<(), ActionError> {
        let g = self
            .s
            .groups
            .get(group)
            .cloned()
            .ok_or_else(|| ActionError::NoGroup(group.to_string()))?;
        if !self.s.profiles.contains_key(profile)
            || profile.is_incognito()
            || g.profile_id.is_incognito()
        {
            return Err(ActionError::Invalid("no such profile"));
        }
        if g.profile_id == *profile {
            return match place {
                Some(place) => self.place_group(group, place),
                None => Ok(()),
            };
        }
        let window = g.window_id.clone();
        let mut tree: Vec<Arc<TabGroup>> = vec![Arc::clone(&g)];
        tree.extend(
            groups::descendants(&self.s.groups, group.as_str())
                .iter()
                .filter_map(|id| self.s.groups.get(id).cloned()),
        );
        let members: HashSet<&TabId> = g.tab_ids.iter().collect();
        let source_order: Vec<TabId> = self
            .s
            .windows
            .get(&window)
            .into_iter()
            .flat_map(|w| &w.tab_ids)
            .filter(|id| members.contains(id))
            .cloned()
            .collect();
        let kept_splits: Vec<Arc<SplitView>> = self
            .s
            .splits
            .values()
            .filter(|v| v.tab_ids().iter().all(|t| members.contains(t)))
            .cloned()
            .collect();
        let mut arrivals = Arrivals::new();
        for id in &source_order {
            self.move_tab_into_profile(id, profile, None, &mut arrivals);
        }
        let arrived = |s: &BrowserState, id: &TabId| {
            s.tabs
                .get(id)
                .is_some_and(|t| t.window_id == window && &t.profile_id == profile)
        };
        let fresh: HashMap<GroupId, GroupId> = tree
            .iter()
            .map(|member| (member.id.clone(), self.ids.group()))
            .collect();
        let mut next = (*self.s.groups).clone();
        let mut root = None;
        for member in &tree {
            let tab_ids: Vec<TabId> = member
                .tab_ids
                .iter()
                .filter(|t| arrived(self.s, t))
                .cloned()
                .collect();
            if tab_ids.is_empty() {
                continue;
            }
            let id = fresh[&member.id].clone();
            let parent_id = if member.id == g.id {
                None
            } else {
                member
                    .parent_id
                    .as_ref()
                    .and_then(|p| fresh.get(p))
                    .filter(|p| next.contains_key(*p))
                    .cloned()
            };
            let mut moved = (**member).clone();
            moved.id = id.clone();
            moved.window_id = window.clone();
            moved.profile_id = profile.clone();
            moved.tab_ids = tab_ids;
            moved.pin_key = None;
            moved.parent_id = parent_id;
            push_unique(&mut self.out.changes.groups, &id);
            if member.id == g.id {
                root = Some(id.clone());
            }
            next.insert(id, Arc::new(moved));
        }
        self.set_groups(groups::nest_groups(&next));
        if let Some(w) = self.s.windows.get(&window).cloned() {
            let placed: HashSet<&TabId> =
                w.tab_ids.iter().filter(|t| members.contains(t)).collect();
            let mut queue = source_order.iter().filter(|t| placed.contains(t));
            let tab_ids: Vec<TabId> = w
                .tab_ids
                .iter()
                .map(|t| {
                    if placed.contains(t) {
                        queue.next().cloned().unwrap_or_else(|| t.clone())
                    } else {
                        t.clone()
                    }
                })
                .collect();
            if let Some(win) = self.window_mut(&window) {
                win.tab_ids = tab_ids;
            }
            self.reorder_window(&window);
        }
        self.restore_splits(&kept_splits, &window);
        if let Some(root) = &root {
            if let Some(place) = place {
                self.place_group(root, place)?;
            }
            self.out.group = Some(root.clone());
        }
        let last = source_order
            .iter()
            .rev()
            .find(|t| {
                self.s
                    .tabs
                    .get(*t)
                    .is_some_and(|tab| &tab.profile_id == profile)
            })
            .cloned();
        if let Some(last) = last.filter(|_| !background) {
            self.switch_to(&self.visible_profile_arrival(&last));
        }
        Ok(())
    }

    fn place_group(&mut self, group: &GroupId, place: &GroupPlace) -> Result<(), ActionError> {
        self.move_group(
            group,
            place.before.as_ref(),
            place.pinned,
            place.parent.as_ref(),
        )
    }

    fn restore_splits(&mut self, kept: &[Arc<SplitView>], window: &WindowId) {
        let mut taken: HashSet<TabId> = self.s.splits.values().flat_map(|v| v.tab_ids()).collect();
        for view in kept {
            let ids = view.tab_ids();
            let profile = ids
                .first()
                .and_then(|t| self.s.tabs.get(t))
                .map(|t| t.profile_id.clone());
            let fits = ids.iter().all(|t| {
                !taken.contains(t)
                    && self.s.tabs.get(t).is_some_and(|tab| {
                        &tab.window_id == window && Some(&tab.profile_id) == profile.as_ref()
                    })
            });
            if !fits {
                continue;
            }
            let id = if self.s.splits.contains_key(&view.id) {
                self.ids.split()
            } else {
                view.id.clone()
            };
            let mut back = (**view).clone();
            back.id = id.clone();
            back.window_id = window.clone();
            taken.extend(ids);
            self.splits_mut().insert(id, Arc::new(back));
        }
    }
}

impl Tx<'_> {
    fn shared_top_app_copy(&self, tab: &Tab, profile: &ProfileId) -> Option<TabId> {
        if !crate::pin_share::is_top_app(tab)
            || !crate::pin_share::top_apps_shared(self.s, &tab.profile_id, profile)
        {
            return None;
        }
        self.s
            .windows
            .get(&tab.window_id)?
            .tab_ids
            .iter()
            .find_map(|id| {
                self.s
                    .tabs
                    .get(id)
                    .filter(|t| {
                        &t.profile_id == profile
                            && crate::pin_share::is_top_app(t)
                            && t.pin_key() == tab.pin_key()
                    })
                    .map(|t| t.id.clone())
            })
    }

    fn parked_top_app_copy(&self, tab: &Tab, profile: &ProfileId) -> bool {
        crate::pin_share::is_top_app(tab)
            && crate::pin_share::top_apps_shared(self.s, &tab.profile_id, profile)
            && self.s.persisted.parked_pins.get(profile).is_some_and(|p| {
                p.tabs
                    .iter()
                    .any(|t| t.group_id.is_none() && t.id == tab.pin_key())
            })
    }

    fn droppable(&self, tab: &Tab) -> bool {
        !tab.profile_id.is_incognito()
            && self
                .s
                .windows
                .get(&tab.window_id)
                .is_some_and(|w| w.kind == WindowKind::Main)
    }

    pub(super) fn drop_tabs_in_profile(
        &mut self,
        tabs: &[TabId],
        profile: &ProfileId,
        before: Option<&TabId>,
        lane: &ProfileLane,
    ) -> Result<(), ActionError> {
        if !self.s.profiles.contains_key(profile) || profile.is_incognito() {
            return Err(ActionError::Invalid("no such profile"));
        }
        self.show_parked_pins_for(tabs, profile);
        let mut arriving: Vec<TabId> = Vec::new();
        let mut placed: Vec<TabId> = Vec::new();
        for id in tabs {
            let Some(tab) = self.s.tabs.get(id).cloned() else {
                continue;
            };
            if !self.droppable(&tab) {
                continue;
            }
            if tab.profile_id == *profile {
                push_unique(&mut placed, id);
            } else if let Some(copy) = self.shared_top_app_copy(&tab, profile) {
                push_unique(&mut placed, &copy);
            } else if !self.parked_top_app_copy(&tab, profile) {
                push_unique(&mut arriving, id);
                push_unique(&mut placed, id);
            }
        }
        let mut arrivals = Arrivals::new();
        for id in &arriving {
            self.move_tab_into_profile(id, profile, before, &mut arrivals);
        }
        let mut windows: Vec<WindowId> = Vec::new();
        for id in &placed {
            let Some(tab) = self.s.tabs.get(id).cloned() else {
                continue;
            };
            if &tab.profile_id != profile {
                continue;
            }
            if !windows.contains(&tab.window_id) {
                windows.push(tab.window_id.clone());
            }
            match lane {
                ProfileLane::Row => {
                    if !tab.pin.as_ref().is_some_and(TabPin::is_row) {
                        self.set_pin(id, Some(TabPin::Row))?;
                    }
                }
                ProfileLane::Tile => {
                    if !tab.pin.as_ref().is_some_and(TabPin::is_tile) {
                        self.set_pin(id, Some(TabPin::TILE))?;
                    }
                }
                ProfileLane::List(group) => {
                    if tab.pin.is_some() {
                        self.set_pin(id, None)?;
                    }
                    let joins = group
                        .as_ref()
                        .and_then(|g| self.s.groups.get(g))
                        .filter(|g| &g.profile_id == profile && g.window_id == tab.window_id)
                        .map(|g| g.id.clone());
                    if self.s.group_of(id.as_str()).map(|g| g.id.clone()) != joins {
                        let left =
                            groups::leave_groups(&self.s.groups, &HashSet::from([id.clone()]));
                        self.set_groups(left);
                        if let Some(g) = joins.as_ref().and_then(|g| self.group_mut(g)) {
                            g.tab_ids.push(id.clone());
                        }
                    }
                }
            }
        }
        let in_profile: Vec<TabId> = placed
            .iter()
            .filter(|t| {
                self.s
                    .tabs
                    .get(*t)
                    .is_some_and(|t| &t.profile_id == profile)
            })
            .cloned()
            .collect();
        for window in &windows {
            let moved: Vec<TabId> = in_profile
                .iter()
                .filter(|t| self.s.tabs.get(*t).is_some_and(|t| &t.window_id == window))
                .cloned()
                .collect();
            match before {
                Some(before) if moved.contains(before) => {}
                _ if moved.is_empty() => {}
                Some(before) if window == &windows[0] => {
                    self.move_tabs(&moved, window, Some(before))?
                }
                _ => self.move_tabs(&moved, window, None)?,
            }
            self.reorder_window(window);
        }
        if let Some(last) = in_profile.last() {
            self.out.tab = Some(last.clone());
            self.activate_in_place(&self.visible_profile_arrival(last));
        }
        Ok(())
    }

    fn visible_profile_arrival(&self, id: &TabId) -> TabId {
        if self.s.settings.tree_tabs
            && let Some(tree) = self.s.tab_tree(id)
            && let Some(mut row) = tree.row(id)
        {
            while !row.visible {
                let Some(parent) = row.parent.as_ref().and_then(|id| tree.row(id)) else {
                    break;
                };
                row = parent;
            }
            return row.id.clone();
        }
        id.clone()
    }
}
