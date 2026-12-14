pub mod absence_mapping;
pub mod absences;
pub mod assets;
pub mod bulk_edit;
mod celebration;
pub mod config_dialog;
pub mod date_picker;
pub mod entry_form;
pub mod help;
pub mod kit;
mod loading;
pub mod main_view;
mod search;
pub mod theme;
pub mod user_switcher;
pub mod widgets;

use std::sync::{Arc, Mutex};

use gpui::{
    App, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, actions, prelude::*, px,
    size,
};

use crate::config::ConfigStore;
use crate::http::UreqTransport;
use crate::lucca::LuccaClient;
use crate::lucca::session::SessionStore;
use crate::redmine::RedmineClient;
use gpui_kit::component::Root;
use main_view::MainView;
use theme::UiLanguage;

actions!(app, [FocusNext, FocusPrevious, Quit]);

/// Opens the main window, 1100×900, and quits when it closes.
pub fn run(store: ConfigStore) {
    let application = gpui_platform::application().with_assets(assets::AppAssets);
    application.run(move |cx: &mut App| {
        let config = store.load();
        init(
            config.dark_theme,
            config.theme.as_deref(),
            config.language,
            cx,
        );
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let store = Arc::new(store);
        let title = i18n_title(config.language);
        let bounds = Bounds::centered(None, size(px(1100.), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(480.), px(560.))),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let client = Arc::new(RedmineClient::new(&config.redmine_uri, &config.api_key));
        let (lucca, sessions) = lucca_setup();
        cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| {
                let mut view = MainView::new(store, client, lucca, sessions, window, cx);
                view.start_update_checks(Arc::new(UreqTransport::new(false)), cx);
                view
            });
            cx.new(|cx| Root::new(view, window, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

/// `REDMINE_TIME_LUCCA_URL` points the app at another Lucca, such as `examples/fake_lucca.rs`, during development. Its
/// session then stays in memory: the keychain entry belongs to the real Lucca.
fn lucca_setup() -> (Arc<LuccaClient>, Arc<SessionStore>) {
    match std::env::var("REDMINE_TIME_LUCCA_URL") {
        Ok(url) if !url.is_empty() => (
            Arc::new(LuccaClient::with_transport(
                &url,
                Arc::new(UreqTransport::new(false)),
            )),
            Arc::new(SessionStore::in_memory()),
        ),
        _ => (
            Arc::new(LuccaClient::new()),
            Arc::new(SessionStore::keychain()),
        ),
    }
}

fn i18n_title(language: crate::domain::Language) -> String {
    crate::i18n::text(language, "window_title")
}

/// `key` with ⌘ on macOS and Ctrl elsewhere: `KeyBinding::new` parses without an OS, so it refuses `secondary-`,
/// and wants a `'static` string, hence the leak, once per key.
pub(crate) fn secondary(key: &str) -> &'static str {
    static LEAKED: Mutex<Vec<(String, &'static str)>> = Mutex::new(Vec::new());
    let mut leaked = LEAKED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, shortcut)) = leaked.iter().find(|(known, _)| known == key) {
        return shortcut;
    }
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let shortcut: &'static str = Box::leak(format!("{modifier}-{key}").into_boxed_str());
    leaked.push((key.to_string(), shortcut));
    shortcut
}

/// The app-wide setup the window needs: kit, palette, language and key bindings.
pub fn init(dark: bool, theme: Option<&str>, language: crate::domain::Language, cx: &mut App) {
    kit::init(cx);
    kit::set_theme(dark, theme, cx);
    cx.set_global(UiLanguage(language));
    bind_keys(cx);
}

#[cfg(test)]
pub(crate) fn open_in_window<V: Render + 'static>(
    cx: &mut gpui::TestAppContext,
    build: impl FnOnce(&mut gpui::Window, &mut gpui::Context<V>) -> V + 'static,
) -> (gpui::Entity<V>, &mut gpui::VisualTestContext) {
    cx.update(|cx| init(false, None, crate::domain::Language::French, cx));
    let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let view_slot = slot.clone();
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| build(window, cx));
        *view_slot.borrow_mut() = Some(view.clone());
        Root::new(view, window, cx)
    });
    // Test windows start inactive, and gpui reports no focus changes to an inactive window.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let view = slot.borrow_mut().take().unwrap();
    (view, cx)
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrevious, None),
        KeyBinding::new(secondary("q"), Quit, None),
    ]);
    entry_form::bind_keys(cx);
    absences::bind_keys(cx);
    config_dialog::bind_keys(cx);
    help::bind_keys(cx);
    main_view::bind_keys(cx);
}

#[cfg(test)]
mod tests {
    use super::secondary;

    #[test]
    fn a_shortcut_asked_for_again_reuses_its_string() {
        assert!(std::ptr::eq(secondary("s"), secondary("s")));
        assert_ne!(secondary("s"), secondary("q"));
    }
}
