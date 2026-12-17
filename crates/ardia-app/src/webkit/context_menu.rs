pub use ardia_webkit::context_menu::*;
use std::path::PathBuf;

pub fn test_file_for(
    scratch: bool,
    data_dir: Option<&std::path::Path>,
    test: Option<&str>,
) -> Option<PathBuf> {
    let test_instance = scratch && !crate::control_peer::signed_for_distribution();
    let wanted = test
        .filter(|_| test_instance)
        .and_then(|text| crate::control_peer::test_value(text, TEST_KEY))?;
    crate::control_peer::truthy(&wanted).then(|| data_dir.map(|dir| dir.join(TEST_FILE)))?
}

impl crate::coordinator::AppCoordinator {
    pub(crate) fn on_webkit_menu(&self, listed: &ardia_state::tabs::Tab, command: MenuCommand) {
        use ardia_state::actions::Action;
        use ardia_state::windows::ToastKind;
        use ardia_ui::host::{HostCommand, UiHost};
        if !matches!(command, MenuCommand::VideoFrameSaveFailed(_)) {
            ardia_telemetry::counts::count("webkit_context_menu_items_used");
        }
        let window = listed.window_id.clone();
        let tab = listed.id.clone();
        let link = matches!(command, MenuCommand::Open { .. });
        let (url, mode) = match command {
            MenuCommand::Open { url, place } => (url, place),
            MenuCommand::Search { text, engine, mode } => {
                let state = self.store().snapshot();
                let named = if engine.is_empty() {
                    Some(state.default_search_engine())
                } else {
                    state.search_engines().into_iter().find(|e| e.id == engine)
                };
                let Some(named) = named else {
                    log::debug!("a WebKit menu search named an engine that's gone");
                    return;
                };
                (named.search_url(&text), mode)
            }
            MenuCommand::Share(share) => {
                self.share_from_tab_menu(&tab, &share);
                return;
            }
            MenuCommand::Back => {
                self.send(HostCommand::GoBack(tab));
                return;
            }
            MenuCommand::Forward => {
                self.send(HostCommand::GoForward(tab));
                return;
            }
            MenuCommand::Reload => {
                self.send(HostCommand::Reload(tab, false));
                return;
            }
            MenuCommand::SavePage => {
                self.run_webkit_menu_page_command(&tab, ardia_ui::PageCommand::SavePage);
                return;
            }
            MenuCommand::ViewSource => {
                self.run_webkit_menu_page_command(&tab, ardia_ui::PageCommand::ViewSource);
                return;
            }
            MenuCommand::Inspect => {
                let _ = crate::app_commands::show_web_inspector(
                    &tab,
                    super::page_file::InspectorPanel::Inspect,
                );
                return;
            }
            MenuCommand::VideoFrameSaveFailed(failure) => {
                let toast = ardia_ui::popovers::toast::toast(
                    failure.message(),
                    ToastKind::Error,
                    None,
                    ardia_state::store::now_ms(),
                );
                self.dispatch_quietly(Action::PushToast { window, toast });
                self.mark_dirty();
                return;
            }
        };
        if link
            && matches!(mode, OpenMode::Background | OpenMode::Foreground)
            && self.store().read(|s| s.settings.tree_tabs)
            && !ardia_ui::omnibox::is_bookmarklet(&url)
        {
            let _ = self.dispatch_action(Action::NewTab {
                window,
                tab: ardia_state::NewTab {
                    url: Some(url),
                    profile: Some(listed.profile_id.clone()),
                    opener: Some(tab),
                    background: mode == OpenMode::Background,
                    tree_intent: ardia_state::TreeIntent::FromPage,
                    ..Default::default()
                },
            });
            self.mark_dirty();
            return;
        }
        if mode == OpenMode::Split
            && !self
                .store()
                .snapshot()
                .active_tab(window.as_str())
                .is_some_and(|active| active.id == tab)
        {
            self.dispatch_quietly(Action::ActivateTab { tab });
        }
        if let Some(me) = self.weak().upgrade() {
            let host: std::sync::Arc<dyn UiHost> = me;
            use ardia_ui::pages::bookmarks::open::OpenMode as Destination;
            ardia_ui::pages::bookmarks::open::open_url(
                &host,
                &window,
                &url,
                match mode {
                    OpenMode::Current => Destination::Current,
                    OpenMode::Background => Destination::Background,
                    OpenMode::Foreground => Destination::Foreground,
                    OpenMode::Window => Destination::Window,
                    OpenMode::Incognito => Destination::Incognito,
                    OpenMode::Split => Destination::Split,
                },
            );
        }
        self.mark_dirty();
    }

    fn run_webkit_menu_page_command(
        &self,
        tab: &ardia_state::TabId,
        command: ardia_ui::PageCommand,
    ) {
        if let Err(problem) = self.run_page_command(tab, command) {
            log::debug!("a WebKit menu page command didn't run: {problem}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn the_shared_hostile_inputs_give_a_plain_png_name_and_decode_only_png_data_urls() {
        for value in crate::control_ops::tests::shared_hostile_values() {
            let Some(text) = value.as_str() else {
                continue;
            };
            for media in [text.to_owned(), format!("https://v.example/{text}")] {
                let name = frame_file_name(&media);
                let stem = name.strip_suffix(".png").expect("a png name");
                assert!(!stem.is_empty(), "{media:?}");
                assert!(!stem.starts_with('.'), "{name:?}");
                assert!(stem.chars().count() <= 80, "{name:?}");
                assert!(
                    !stem
                        .chars()
                        .any(|c| c == '/' || c == '\\' || c == ':' || c.is_control()),
                    "{name:?}"
                );
            }
            if png_of_data_url(text).is_some() {
                assert!(text.starts_with("data:image/png;base64,"), "{text:?}");
            }
        }
        assert_eq!(
            frame_file_name("https://v.example/a/My%20Clip.mp4"),
            "My Clip.png"
        );
        assert_eq!(
            frame_file_name("blob:https://v.example/1234"),
            "Video Frame.png"
        );
        assert_eq!(
            png_of_data_url("data:image/png;base64,AAEC"),
            Some(vec![0, 1, 2])
        );
        assert_eq!(png_of_data_url("data:image/png;base64,"), None);
    }

    #[test]
    fn save_video_frame_reports_unavailable_capture_and_never_opens_save_sheet() {
        use ardia_state::windows::ToastKind;

        let _scope = crate::control_scope::ControlScope::isolated();
        let _telemetry = crate::telemetry::test_client::start_isolated(true);
        let consent = ardia_telemetry::consent_now();
        let taken = || ardia_telemetry::counts::take(consent.as_ref());
        let count_of = |counts: &serde_json::Map<String, Value>, name: &str| {
            counts.get(name).and_then(Value::as_u64).unwrap_or(0)
        };
        let (app, window) = menu_app("bb8-frame-fail");
        let listed = app
            .store()
            .snapshot()
            .active_tab(window.as_str())
            .expect("a tab")
            .as_ref()
            .clone();
        taken();

        for bad in [
            None,
            Some(""),
            Some("data:,"),
            Some("data:image/png;base64,"),
            Some("data:image/jpeg;base64,AAEC"),
            Some("data:image/png;base64,not*base64"),
        ] {
            let mut opened = false;
            let captured = finish_video_frame_capture(
                bad,
                |_| opened = true,
                || {
                    app.on_webkit_menu(
                        &listed,
                        MenuCommand::VideoFrameSaveFailed(VideoFrameFailure::Unavailable),
                    );
                },
            );
            assert!(!captured, "{bad:?}");
            assert!(!opened, "{bad:?} must not open the save sheet");
            let counts = taken();
            assert_eq!(
                count_of(&counts, "webkit_video_frame_save_failures"),
                1,
                "{bad:?}"
            );
            assert_eq!(count_of(&counts, "webkit_video_frames_saved"), 0, "{bad:?}");
            assert_eq!(
                count_of(&counts, "webkit_context_menu_items_used"),
                0,
                "{bad:?} must not double-count menu item usage"
            );
            let state = app.store().snapshot();
            let toast = state.windows[&window]
                .chrome
                .toasts
                .back()
                .expect("a failure toast");
            assert_eq!(toast.kind, ToastKind::Error, "{bad:?}");
            assert_eq!(toast.message, VIDEO_FRAME_UNAVAILABLE, "{bad:?}");
        }

        let toasts_before = app.store().snapshot().windows[&window].chrome.toasts.len();
        let mut received = None;
        let mut notified = false;
        assert!(finish_video_frame_capture(
            Some("data:image/png;base64,AAEC"),
            |bytes| received = Some(bytes),
            || notified = true,
        ));
        assert_eq!(received, Some(vec![0, 1, 2]));
        assert!(!notified);
        let counts = taken();
        assert_eq!(count_of(&counts, "webkit_video_frame_save_failures"), 0);
        assert_eq!(
            app.store().snapshot().windows[&window].chrome.toasts.len(),
            toasts_before
        );
    }

    #[test]
    fn video_frame_save_outcome_tracks_cancel_write_and_failure() {
        use ardia_state::windows::ToastKind;

        let _scope = crate::control_scope::ControlScope::isolated();
        let _telemetry = crate::telemetry::test_client::start_isolated(true);
        let consent = ardia_telemetry::consent_now();
        let taken = || ardia_telemetry::counts::take(consent.as_ref());
        let count_of = |counts: &serde_json::Map<String, Value>, name: &str| {
            counts.get(name).and_then(Value::as_u64).unwrap_or(0)
        };
        let (app, window) = menu_app("bb8-frame-save");
        let listed = app
            .store()
            .snapshot()
            .active_tab(window.as_str())
            .expect("a tab")
            .as_ref()
            .clone();
        taken();

        let mut wrote = false;
        let mut marked = None;
        let mut failed = false;
        let canceled = finish_video_frame_save::<std::path::PathBuf, std::io::Error>(
            None,
            |_| {
                wrote = true;
                Ok(())
            },
            |path| marked = Some(path.clone()),
            |_| failed = true,
        );
        assert_eq!(canceled, SaveFrameOutcome::Canceled);
        assert!(!wrote);
        assert!(marked.is_none());
        assert!(!failed);
        let counts = taken();
        assert_eq!(count_of(&counts, "webkit_video_frames_saved"), 0);
        assert_eq!(count_of(&counts, "webkit_video_frame_save_failures"), 0);

        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("Clip.png");
        let png = vec![0x89, b'P', b'N', b'G'];
        let saved = finish_video_frame_save(
            Some(dest.clone()),
            |path| std::fs::write(path, &png),
            |path| marked = Some(path.clone()),
            |_| failed = true,
        );
        assert_eq!(saved, SaveFrameOutcome::Saved);
        assert_eq!(marked.as_ref(), Some(&dest));
        assert!(!failed);
        assert_eq!(std::fs::read(&dest).expect("written png"), png);
        let counts = taken();
        assert_eq!(count_of(&counts, "webkit_video_frames_saved"), 1);
        assert_eq!(count_of(&counts, "webkit_video_frame_save_failures"), 0);

        let missing_dir = dir.path().join("missing").join("Clip.png");
        marked = None;
        let write_failed = finish_video_frame_save(
            Some(missing_dir),
            |path| std::fs::write(path, &png),
            |path| marked = Some(path.clone()),
            |_| {
                failed = true;
                app.on_webkit_menu(
                    &listed,
                    MenuCommand::VideoFrameSaveFailed(VideoFrameFailure::WriteFailed),
                );
            },
        );
        assert_eq!(write_failed, SaveFrameOutcome::Failed);
        assert!(marked.is_none());
        assert!(failed);
        let counts = taken();
        assert_eq!(count_of(&counts, "webkit_video_frames_saved"), 0);
        assert_eq!(count_of(&counts, "webkit_video_frame_save_failures"), 1);
        assert_eq!(count_of(&counts, "webkit_context_menu_items_used"), 0);
        let state = app.store().snapshot();
        let toast = state.windows[&window]
            .chrome
            .toasts
            .back()
            .expect("a write failure toast");
        assert_eq!(toast.kind, ToastKind::Error);
        assert_eq!(toast.message, VIDEO_FRAME_WRITE_FAILED);
    }

    fn menu_app(
        label: &str,
    ) -> (
        std::sync::Arc<crate::coordinator::AppCoordinator>,
        ardia_state::WindowId,
    ) {
        use std::sync::Arc;

        use ardia_engine::{BrowserEngine, MockBrowserEngine};
        use ardia_state::actions::Action;
        use ardia_state::ids::IdGen;
        use ardia_state::persistence::session::{LoadOptions, SessionData};
        use ardia_state::windows::WindowKind;

        let store = Arc::new(ardia_state::BrowserStore::in_memory(
            ardia_state::BrowserState::from_session(
                SessionData::fresh(LoadOptions::default()),
                1_795_000_000_000,
            ),
            IdGen::with_launch(label),
        ));
        let engine: Arc<dyn BrowserEngine> = Arc::new(MockBrowserEngine::started());
        let app = crate::coordinator::AppCoordinator::new(
            store,
            engine,
            crate::coordinator::CoordinatorConfig::default(),
        );
        app.dispatch_action(Action::OpenWindow {
            kind: WindowKind::Main,
            profile: None,
            url: Some("https://start.example/".into()),
            frame: None,
        })
        .expect("a window");
        let window = app
            .store()
            .snapshot()
            .window_order
            .first()
            .cloned()
            .expect("the window is listed");
        (app, window)
    }

    #[test]
    fn split_view_opens_beside_the_pane_that_was_right_clicked() {
        use ardia_state::actions::{Action, NewTab};
        use ardia_state::splits::SplitSide;

        let _scope = crate::control_scope::ControlScope::isolated();
        let _quiet = crate::telemetry::test_client::quiet_unless_counting();
        let search = MenuCommand::Search {
            text: "rust".into(),
            engine: String::new(),
            mode: OpenMode::Split,
        };
        let link = MenuCommand::Open {
            url: "https://linked.example/".into(),
            place: OpenMode::Split,
        };
        for (label, command) in [("bb8-split", link), ("bb8-split-search", search)] {
            let (app, window) = menu_app(label);
            let opened = match &command {
                MenuCommand::Search { text, .. } => app
                    .store()
                    .snapshot()
                    .default_search_engine()
                    .search_url(text),
                MenuCommand::Open { url, .. } => url.clone(),
                _ => unreachable!(),
            };
            let left = app
                .dispatch_action(Action::NewTab {
                    window: window.clone(),
                    tab: NewTab {
                        url: Some("https://left.example/".into()),
                        ..NewTab::default()
                    },
                })
                .expect("tab")
                .tab
                .expect("made");
            app.dispatch_action(Action::ActivateTab { tab: left.clone() })
                .expect("shown");
            app.dispatch_action(Action::OpenSplitPane {
                window: window.clone(),
                side: SplitSide::Right,
                url: Some("https://right.example/".into()),
            })
            .expect("split");
            let state = app.store().snapshot();
            let right = state
                .active_tab(window.as_str())
                .expect("right pane")
                .id
                .clone();
            assert_ne!(right, left, "the new right pane is the one shown");

            let listed = state.tab(left.as_str()).expect("left").as_ref().clone();
            app.on_webkit_menu(&listed, command);
            let state = app.store().snapshot();
            let split = state.split_of(left.as_str()).expect("still split");
            let order: Vec<String> = split
                .tab_ids()
                .iter()
                .map(|id| {
                    state
                        .tab(id.as_str())
                        .map(|t| t.url.clone())
                        .unwrap_or_default()
                })
                .collect();
            assert_eq!(
                order,
                [
                    "https://left.example/".to_owned(),
                    opened,
                    "https://right.example/".to_owned()
                ],
                "{label} opens right beside the pane whose page was right-clicked"
            );
        }
    }

    #[test]
    fn search_uses_the_engine_its_menu_item_named() {
        let _scope = crate::control_scope::ControlScope::isolated();
        let _quiet = crate::telemetry::test_client::quiet_unless_counting();
        let (app, window) = menu_app("bb8-search");
        let state = app.store().snapshot();
        let default = state.default_search_engine();
        let other = state
            .search_engines()
            .into_iter()
            .find(|e| e.id != default.id)
            .expect("a second built-in engine");
        let listed = state
            .active_tab(window.as_str())
            .expect("a tab")
            .as_ref()
            .clone();
        app.on_webkit_menu(
            &listed,
            MenuCommand::Search {
                text: "rust".into(),
                engine: other.id.clone(),
                mode: OpenMode::Foreground,
            },
        );
        let state = app.store().snapshot();
        let opened: Vec<String> = state.windows[&window]
            .tab_ids
            .iter()
            .filter_map(|id| state.tab(id.as_str()).map(|t| t.url.clone()))
            .collect();
        assert!(
            opened.contains(&other.search_url("rust")),
            "{opened:?} has {}",
            other.search_url("rust")
        );
        assert!(!opened.contains(&default.search_url("rust")));
    }

    #[test]
    fn a_search_whose_engine_is_gone_opens_nothing() {
        let _scope = crate::control_scope::ControlScope::isolated();
        let _quiet = crate::telemetry::test_client::quiet_unless_counting();
        let (app, window) = menu_app("bb8-search-gone");
        let state = app.store().snapshot();
        let tabs_before = state.windows[&window].tab_ids.len();
        let listed = state
            .active_tab(window.as_str())
            .expect("a tab")
            .as_ref()
            .clone();
        app.on_webkit_menu(
            &listed,
            MenuCommand::Search {
                text: "rust".into(),
                engine: "removed-engine".into(),
                mode: OpenMode::Foreground,
            },
        );
        assert_eq!(
            app.store().snapshot().windows[&window].tab_ids.len(),
            tabs_before,
            "no other provider gets the query"
        );
    }
}
