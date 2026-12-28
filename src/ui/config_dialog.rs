//! The settings dialog: Redmine connection, theme, language, daily hours and non-working days.

use std::sync::Arc;

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, SharedString,
    Subscription, Window, actions, div, prelude::*, px,
};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::separator::Separator;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};

use super::kit::{bundled_themes, text_input, theme_is_dark};

use super::theme::{RADIUS_MD, Typography as _, theme, tr, trf};
use super::widgets::{
    ButtonKind, button, dialog_actions, dialog_title, field_label, labelled_field,
};
use crate::config::{Config, ConfigStore, daily_hours_choices};
use crate::domain::Language;
use crate::domain::calendar::IsoDay;

const MAX_NON_WORKING_DAYS: usize = 4;
const CONTEXT: &str = "ConfigDialog";

actions!(config_dialog, [Dismiss]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Dismiss, Some(CONTEXT))]);
}

const WEEKDAYS: [(IsoDay, &str); 5] = [
    (1, "monday"),
    (2, "tuesday"),
    (3, "wednesday"),
    (4, "thursday"),
    (5, "friday"),
];

pub enum ConfigDialogEvent {
    Dismissed,
    CheckForUpdates,
    Saved {
        config: Config,
        redmine_changed: bool,
    },
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UpdateCheckStatus {
    Idle,
    Checking,
    Available(String),
    NoUpdate,
    Failed,
}

pub struct ConfigDialog {
    focus_handle: FocusHandle,
    store: Arc<ConfigStore>,
    original: Config,
    draft: Config,
    uri: Entity<InputState>,
    api_key: Entity<InputState>,
    theme_choice: Entity<SelectState<SearchableVec<ThemeItem>>>,
    show_api_key_help: bool,
    show_error: bool,
    update_check_status: UpdateCheckStatus,
    _theme_chosen: Subscription,
}

#[derive(Clone, Debug, PartialEq)]
enum ThemePick {
    Default { dark: bool },
    Bundled(SharedString),
}

impl ThemePick {
    fn of(config: &Config) -> ThemePick {
        match &config.theme {
            Some(name) => ThemePick::Bundled(name.clone().into()),
            None => ThemePick::Default {
                dark: config.dark_theme,
            },
        }
    }
}

#[derive(Clone)]
struct ThemeItem {
    pick: ThemePick,
    title: SharedString,
}

impl SearchableListItem for ThemeItem {
    type Value = ThemePick;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &ThemePick {
        &self.pick
    }
}

fn theme_items(cx: &App) -> Vec<ThemeItem> {
    let defaults =
        [(false, "theme_default_light"), (true, "theme_default_dark")].map(|(dark, key)| {
            ThemeItem {
                pick: ThemePick::Default { dark },
                title: tr(cx, key),
            }
        });
    let bundled = bundled_themes(cx).into_iter().map(|name| ThemeItem {
        title: name.clone(),
        pick: ThemePick::Bundled(name),
    });
    defaults.into_iter().chain(bundled).collect()
}

impl EventEmitter<ConfigDialogEvent> for ConfigDialog {}

// A bundled theme decides light or dark; a theme the app no longer bundles falls back to the default.
fn apply_theme_mode(config: &mut Config, cx: &App) {
    let Some(name) = config.theme.as_deref() else {
        return;
    };
    match theme_is_dark(name, cx) {
        Some(dark) => config.dark_theme = dark,
        None => config.theme = None,
    }
}

impl ConfigDialog {
    pub fn new(
        store: Arc<ConfigStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ConfigDialog {
        let mut config = store.load();
        apply_theme_mode(&mut config, cx);
        let uri = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(config.redmine_uri.clone(), window, cx);
            input
        });
        let api_key = cx.new(|cx| {
            let mut input = InputState::new(window, cx).masked(true);
            input.set_value(config.api_key.clone(), window, cx);
            input
        });
        let theme_choice = cx.new(|cx| {
            let mut state = SelectState::new(SearchableVec::new(theme_items(cx)), None, window, cx)
                .searchable(true);
            state.set_selected_value(&ThemePick::of(&config), window, cx);
            state
        });
        let theme_chosen = cx.subscribe(
            &theme_choice,
            |this, _, event: &SelectEvent<SearchableVec<ThemeItem>>, cx| {
                if let SelectEvent::Confirm(Some(pick)) = event {
                    this.choose_theme(pick, cx);
                }
            },
        );
        window.focus(&uri.focus_handle(cx), cx);
        ConfigDialog {
            focus_handle: cx.focus_handle(),
            store,
            original: config.clone(),
            draft: config,
            uri,
            api_key,
            theme_choice,
            show_api_key_help: false,
            show_error: false,
            update_check_status: UpdateCheckStatus::Idle,
            _theme_chosen: theme_chosen,
        }
    }

    pub(super) fn set_update_check_status(
        &mut self,
        status: UpdateCheckStatus,
        cx: &mut Context<Self>,
    ) {
        self.update_check_status = status;
        cx.notify();
    }

    fn choose_theme(&mut self, pick: &ThemePick, cx: &mut Context<Self>) {
        match pick {
            ThemePick::Default { dark } => {
                self.draft.theme = None;
                self.draft.dark_theme = *dark;
            }
            ThemePick::Bundled(name) => {
                self.draft.theme = Some(name.to_string());
                // `dark_theme` follows the theme's mode, for the apps that only read that key.
                apply_theme_mode(&mut self.draft, cx);
            }
        }
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.draft.redmine_uri = self.uri.read(cx).value().trim().to_owned();
        self.draft.api_key = self.api_key.read(cx).value().trim().to_owned();
        if self.draft.redmine_uri.is_empty() || self.draft.api_key.is_empty() {
            self.show_error = true;
            cx.notify();
            return;
        }
        if let Err(error) = self.store.save(&self.draft) {
            log::error!("saving the configuration failed: {error:#}");
            self.show_error = true;
            cx.emit(ConfigDialogEvent::Failed);
            cx.notify();
            return;
        }
        let redmine_changed = self.original.redmine_uri != self.draft.redmine_uri
            || self.original.api_key != self.draft.api_key;
        cx.emit(ConfigDialogEvent::Saved {
            config: self.store.load(),
            redmine_changed,
        });
    }

    fn toggle_day(&mut self, iso: IsoDay, cx: &mut Context<Self>) {
        let days = &mut self.draft.non_working_iso_days;
        if let Some(position) = days.iter().position(|day| *day == iso) {
            days.remove(position);
        } else if days.len() < MAX_NON_WORKING_DAYS {
            days.push(iso);
            days.sort_unstable();
        }
        cx.notify();
    }

    fn render_row(label: SharedString, control: impl IntoElement) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(div().body().child(label))
            .child(control)
    }

    fn render_choice(
        id: impl Into<gpui::ElementId>,
        label: SharedString,
        selected: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Button {
        let kind = if selected {
            ButtonKind::Filled
        } else {
            ButtonKind::Outlined
        };
        button(
            id,
            label,
            kind,
            enabled,
            cx.listener(move |this, _, _, cx| on_click(this, cx)),
        )
        .small()
    }
}

impl Focusable for ConfigDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ConfigDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme(cx);
        let language = self.draft.language;
        let uri_focused = self.uri.focus_handle(cx).is_focused(window);
        let key_focused = self.api_key.focus_handle(cx).is_focused(window);
        let uri_missing = self.show_error && self.uri.read(cx).value().trim().is_empty();
        let key_missing = self.show_error && self.api_key.read(cx).value().trim().is_empty();
        let languages = [Language::French, Language::English].map(|choice| {
            let label = tr(
                cx,
                if choice == Language::French {
                    "language_fr"
                } else {
                    "language_en"
                },
            );
            Self::render_choice(
                ("language", choice as usize),
                label,
                language == choice,
                true,
                cx,
                move |this, cx| {
                    this.draft.language = choice;
                    cx.notify();
                },
            )
        });
        let daily_choices: Vec<_> = daily_hours_choices()
            .into_iter()
            .rev()
            .enumerate()
            .map(|(index, hours)| {
                let label = trf(cx, "hours_format", &[hours.format(language).into()]);
                let selected = self.draft.daily_hours == hours;
                Self::render_choice(
                    ("daily", index),
                    label,
                    selected,
                    true,
                    cx,
                    move |this, cx| {
                        this.draft.daily_hours = hours;
                        cx.notify();
                    },
                )
            })
            .collect();
        let limit_reached = self.draft.non_working_iso_days.len() >= MAX_NON_WORKING_DAYS;
        let day_chips: Vec<_> = WEEKDAYS
            .iter()
            .map(|(iso, key)| {
                let iso = *iso;
                let selected = self.draft.non_working_iso_days.contains(&iso);
                Self::render_choice(
                    ("non-working", iso as usize),
                    tr(cx, key),
                    selected,
                    selected || !limit_reached,
                    cx,
                    move |this, cx| this.toggle_day(iso, cx),
                )
            })
            .collect();
        let working_days = 5 - self.draft.non_working_iso_days.len() as i32;
        let weekly = self.draft.daily_hours * working_days;
        let connection = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title(tr(cx, "settings_section_redmine")))
            .child(labelled_field(
                field_label(tr(cx, "redmine_uri"), uri_focused, uri_missing, &palette),
                text_input(&self.uri, uri_missing, &palette),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(labelled_field(
                        field_label(tr(cx, "api_key"), key_focused, key_missing, &palette),
                        text_input(&self.api_key, key_missing, &palette).mask_toggle(),
                    ))
                    .child(
                        div().flex().child(
                            button(
                                "api-key-help",
                                tr(cx, "api_key_help"),
                                ButtonKind::Text,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.show_api_key_help = !this.show_api_key_help;
                                    cx.notify();
                                }),
                            )
                            .icon(Icon::new(IconName::Info))
                            .small(),
                        ),
                    )
                    .when(self.show_api_key_help, |column| {
                        column.child(
                            div()
                                .p_3()
                                .rounded(RADIUS_MD)
                                .bg(palette.muted)
                                .caption()
                                .whitespace_normal()
                                .child(tr(cx, "api_key_help_content")),
                        )
                    }),
            );
        let preferences = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title(tr(cx, "settings_section_preferences")))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field_label(tr(cx, "theme_label"), false, false, &palette))
                    .child(
                        Select::new(&self.theme_choice)
                            .id("theme")
                            .accessibility_label(tr(cx, "theme_label"))
                            .search_placeholder(tr(cx, "search"))
                            .menu_max_h(px(320.)),
                    ),
            )
            .child(Self::render_row(
                tr(cx, "language"),
                div().flex().gap_1().children(languages),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field_label(tr(cx, "hours_per_day"), false, false, &palette))
                    .child(div().flex().flex_wrap().gap_1().children(daily_choices)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field_label(
                        tr(cx, "non_working_days_label"),
                        false,
                        false,
                        &palette,
                    ))
                    .child(div().flex().flex_wrap().gap_1().children(day_chips))
                    .child(div().caption().text_color(palette.text_muted).child(trf(
                        cx,
                        "working_weekly_hours",
                        &[weekly.format(language).into()],
                    ))),
            );
        let fields = div()
            .id("config-fields")
            .flex()
            .flex_col()
            .flex_shrink(1.)
            .min_h_0()
            .overflow_y_scroll()
            .gap_5()
            .child(connection)
            .child(Separator::horizontal().color(palette.border))
            .child(preferences)
            .when(self.show_error, |column| {
                column.child(
                    div()
                        .body()
                        .text_color(palette.danger)
                        .child(tr(cx, "configuration_error")),
                )
            });
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(ConfigDialogEvent::Dismissed)))
            .flex()
            .flex_col()
            .min_h_0()
            .gap_5()
            .child(dialog_title(tr(cx, "configuration_title")))
            .child(fields)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(div().caption().text_color(palette.text_muted).child(
                                        format!(
                                            "{}: {}",
                                            tr(cx, "version"),
                                            env!("CARGO_PKG_VERSION")
                                        ),
                                    ))
                                    .child(
                                        Button::new("check-updates")
                                            .icon(Icon::new(IconName::RefreshCw))
                                            .ghost()
                                            .small()
                                            .tooltip(tr(cx, "check_for_updates"))
                                            .accessibility_label(tr(cx, "check_for_updates"))
                                            .disabled(
                                                self.update_check_status
                                                    == UpdateCheckStatus::Checking,
                                            )
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.emit(ConfigDialogEvent::CheckForUpdates)
                                            })),
                                    ),
                            )
                            .child(dialog_actions([
                                button(
                                    "config-cancel",
                                    tr(cx, "cancel_action"),
                                    ButtonKind::Outlined,
                                    true,
                                    cx.listener(|_, _, _, cx| {
                                        cx.emit(ConfigDialogEvent::Dismissed)
                                    }),
                                )
                                .into_any_element(),
                                button(
                                    "config-save",
                                    tr(cx, "save"),
                                    ButtonKind::Filled,
                                    true,
                                    cx.listener(|this, _, _, cx| this.save(cx)),
                                )
                                .into_any_element(),
                            ])),
                    )
                    .children(match &self.update_check_status {
                        UpdateCheckStatus::Idle => None,
                        status => {
                            let text = match status {
                                UpdateCheckStatus::Checking => tr(cx, "checking_for_updates"),
                                UpdateCheckStatus::Available(version) => {
                                    trf(cx, "update_found_in_settings", &[version.clone().into()])
                                }
                                UpdateCheckStatus::NoUpdate => tr(cx, "no_update_found"),
                                UpdateCheckStatus::Failed => tr(cx, "update_check_failed"),
                                UpdateCheckStatus::Idle => unreachable!(),
                            };
                            let color = if matches!(status, UpdateCheckStatus::Failed) {
                                palette.danger
                            } else {
                                palette.text_muted
                            };
                            Some(div().caption().text_color(color).child(text))
                        }
                    })
                    .child(
                        div().flex().justify_center().child(
                            Button::new("project-github")
                                .icon(Icon::new(IconName::Github))
                                .ghost()
                                .small()
                                .tooltip(tr(cx, "open_project_github"))
                                .accessibility_label(tr(cx, "open_project_github"))
                                .on_click(|_, _, cx| {
                                    cx.open_url("https://github.com/rcapraro/redmine-time-rs")
                                }),
                        ),
                    ),
            )
    }
}

fn section_title(text: SharedString) -> Div {
    div().heading().child(text)
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::config::prefs::MemoryStore;

    impl ConfigDialog {
        pub(in crate::ui) fn update_check_status(&self) -> &UpdateCheckStatus {
            &self.update_check_status
        }
    }

    fn config(theme: Option<&str>, dark_theme: bool) -> Config {
        Config {
            theme: theme.map(str::to_owned),
            dark_theme,
            ..Config::default()
        }
    }

    #[gpui::test]
    fn a_bundled_theme_sets_the_mode_and_an_unknown_one_falls_back_to_the_default(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            crate::ui::kit::init(cx);
            let cases = [
                (
                    config(Some("Catppuccin Mocha"), false),
                    config(Some("Catppuccin Mocha"), true),
                ),
                (
                    config(Some("Catppuccin Latte"), true),
                    config(Some("Catppuccin Latte"), false),
                ),
                (config(Some("Removed"), true), config(None, true)),
            ];
            for (mut stored, shown) in cases {
                apply_theme_mode(&mut stored, cx);
                assert_eq!(shown, stored);
            }
        });
    }

    #[gpui::test]
    fn the_theme_list_starts_on_the_saved_theme_and_sets_its_mode(cx: &mut TestAppContext) {
        let preferences = MemoryStore::with(&[("redmine.theme", "Gruvbox Light")]);
        let store = Arc::new(ConfigStore::new(Box::new(preferences), Box::new(|_| None)));
        let (dialog, cx) =
            crate::ui::open_in_window(cx, |window, cx| ConfigDialog::new(store, window, cx));
        let selected = |cx: &mut VisualTestContext| {
            dialog.read_with(cx, |dialog, cx| {
                dialog.theme_choice.read(cx).selected_value().cloned()
            })
        };
        assert_eq!(
            Some(ThemePick::Bundled("Gruvbox Light".into())),
            selected(cx)
        );

        dialog.update(cx, |dialog, cx| {
            dialog.choose_theme(&ThemePick::Bundled("Tokyo Night".into()), cx)
        });
        let draft = dialog.read_with(cx, |dialog, _| dialog.draft.clone());
        assert_eq!(
            (Some("Tokyo Night".to_owned()), true),
            (draft.theme, draft.dark_theme)
        );

        dialog.update(cx, |dialog, cx| {
            dialog.choose_theme(&ThemePick::Default { dark: false }, cx)
        });
        let draft = dialog.read_with(cx, |dialog, _| dialog.draft.clone());
        assert_eq!((None, false), (draft.theme, draft.dark_theme));
    }

    #[gpui::test]
    fn the_theme_list_starts_on_the_default_theme_in_its_saved_mode(cx: &mut TestAppContext) {
        let preferences = MemoryStore::with(&[("redmine.darkTheme", "true")]);
        let store = Arc::new(ConfigStore::new(Box::new(preferences), Box::new(|_| None)));
        let (dialog, cx) =
            crate::ui::open_in_window(cx, |window, cx| ConfigDialog::new(store, window, cx));

        let selected = dialog.read_with(cx, |dialog, cx| {
            dialog.theme_choice.read(cx).selected_value().cloned()
        });

        assert_eq!(Some(ThemePick::Default { dark: true }), selected);
    }
}
