// Without it, Windows opens a console window next to the app.
#![cfg_attr(windows, windows_subsystem = "windows")]

use redmine_time::config::{ConfigStore, prefs};
use redmine_time::lucca::{login::HELPER_FLAG, login_window};

/// Points the app at another preferences node, so that a trial run leaves the real settings alone.
const PREFERENCES_NODE_VARIABLE: &str = "REDMINE_TIME_PREFERENCES_NODE";

fn main() {
    // gpui-kit resolves a font that cannot exist to learn GPUI's fallback, and GPUI warns about it at every launch.
    let filter = "warn,gpui::text_system=error";
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter)).init();
    let args: Vec<String> = std::env::args().collect();
    if let [_, flag, url, title] = args.as_slice()
        && flag == HELPER_FLAG
    {
        login_window::run(url, title);
    }
    let store = match std::env::var(PREFERENCES_NODE_VARIABLE) {
        Ok(node) => ConfigStore::new(
            prefs::java_user_node(&node),
            Box::new(|name| std::env::var(name).ok()),
        ),
        Err(_) => ConfigStore::system(),
    };
    redmine_time::ui::run(store);
}
