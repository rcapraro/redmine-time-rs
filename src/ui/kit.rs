//! The GPUI Kit components the views use, set up with the app's palette.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Div, Entity, FocusHandle, Focusable, KeyDownEvent, Keystroke,
    SharedString, Subscription, Window, div, prelude::*,
};
use gpui_kit::base::actions::SelectDown;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable as _, Theme as KitTheme, ThemeColor, ThemeMode, ThemeRegistry};

use super::theme::{RADIUS_MD, RADIUS_SM, Theme, Typography as _, language, tr, trf};
use super::widgets::{field_label, labelled_field};
use crate::domain::form::{COMMENT_WARNING_CHARS, HoursError};
use crate::domain::{Activity, Hours, Issue, Project};

// The kit's components draw with these too, and must keep the palette's contrast floors.
fn write_palette(colors: &mut ThemeColor, palette: Theme) {
    colors.background = palette.background;
    colors.popover = palette.raised;
    colors.muted = palette.muted;
    colors.border = palette.border;
    colors.foreground = palette.text;
    colors.popover_foreground = palette.text;
    colors.muted_foreground = palette.text_muted;
    colors.primary = palette.accent;
    colors.primary_foreground = palette.on_accent;
    colors.ring = palette.accent;
    colors.success = palette.success;
    colors.warning = palette.warning;
    colors.danger = palette.danger;
    colors.info = palette.highlight;
    colors.button_primary = palette.accent;
    colors.button_primary_hover = palette.accent.opacity(0.9);
    colors.button_primary_active = palette.accent.opacity(0.8);
    colors.button_primary_foreground = palette.on_accent;
    colors.button_secondary = palette.accent_soft;
    colors.button_secondary_hover = palette.accent.opacity(if palette.dark { 0.3 } else { 0.2 });
    colors.button_secondary_active = palette
        .accent
        .opacity(if palette.dark { 0.4 } else { 0.28 });
    colors.button_secondary_foreground = palette.on_accent_soft;
    // Ghost buttons, the app's icon buttons, take their text colour from here.
    colors.secondary_foreground = palette.text;
    // Text buttons use the kit's info variant, the one variant with padding that the app does not otherwise use.
    colors.button_info = gpui::transparent_black();
    colors.button_info_hover = palette.accent_soft;
    colors.button_info_active = colors.button_secondary_active;
    colors.button_info_foreground = palette.accent;
    colors.button_danger = palette.danger;
    colors.button_danger_hover = palette.danger.opacity(0.9);
    colors.button_danger_active = palette.danger.opacity(0.8);
    colors.button_danger_foreground = palette.on_danger;
}

/// A searchable list whose items are identified by their Redmine id.
pub type Choice<T> = SelectState<SearchableVec<T>>;

// Theme files of https://github.com/longbridge/gpui-kit/tree/main/themes, built into the app.
const THEME_FILES: [&str; 21] = [
    include_str!("themes/adventure.json"),
    include_str!("themes/alduin.json"),
    include_str!("themes/asciinema.json"),
    include_str!("themes/aurora.json"),
    include_str!("themes/ayu.json"),
    include_str!("themes/catppuccin.json"),
    include_str!("themes/everforest.json"),
    include_str!("themes/fahrenheit.json"),
    include_str!("themes/flexoki.json"),
    include_str!("themes/gruvbox.json"),
    include_str!("themes/harper.json"),
    include_str!("themes/hybrid.json"),
    include_str!("themes/jellybeans.json"),
    include_str!("themes/kibble.json"),
    include_str!("themes/macos-classic.json"),
    include_str!("themes/mellifluous.json"),
    include_str!("themes/molokai.json"),
    include_str!("themes/solarized.json"),
    include_str!("themes/spaceduck.json"),
    include_str!("themes/tokyonight.json"),
    include_str!("themes/twilight.json"),
];

// The app's own theme, in the purple of its icon. Marked as default, it stays out of the bundled themes' list.
const DEFAULT_THEME_FILE: &str = include_str!("themes/pack-solutions.json");
const DEFAULT_LIGHT_THEME: &str = "Pack Solutions Light";
const DEFAULT_DARK_THEME: &str = "Pack Solutions Dark";

pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    let registry = ThemeRegistry::global_mut(cx);
    for file in std::iter::once(DEFAULT_THEME_FILE).chain(THEME_FILES) {
        registry
            .load_themes_from_str(file)
            .expect("a bundled theme file parses");
    }
}

/// The names of the bundled themes, light ones first, each sorted by name.
pub fn bundled_themes(cx: &App) -> Vec<SharedString> {
    let registry = ThemeRegistry::global(cx);
    let themes = registry.sorted_themes().into_iter();
    themes
        .filter(|theme| !theme.is_default)
        .map(|theme| theme.name.clone())
        .collect()
}

/// Whether the bundled theme `name` is a dark one; `None` for a name the app does not bundle.
pub fn theme_is_dark(name: &str, cx: &App) -> Option<bool> {
    let config = ThemeRegistry::global(cx).themes().get(name)?;
    Some(config.mode.is_dark())
}

/// Applies the bundled theme `name`, or the app's default light or dark theme, and derives the app's palette from it.
pub fn set_theme(dark: bool, name: Option<&str>, cx: &mut App) {
    let chosen = name.and_then(|name| ThemeRegistry::global(cx).themes().get(name).cloned());
    let dark = chosen.as_ref().map_or(dark, |config| config.mode.is_dark());
    let mode = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    KitTheme::change(mode, None, cx);
    let registry = ThemeRegistry::global(cx);
    // The kit keeps the last theme applied for each mode: going back to the default must apply it again.
    let config = chosen.unwrap_or_else(|| {
        let name = match mode {
            ThemeMode::Dark => DEFAULT_DARK_THEME,
            ThemeMode::Light => DEFAULT_LIGHT_THEME,
        };
        registry.themes()[name].clone()
    });
    KitTheme::update(cx, |kit| kit.apply_config(&config));
    let palette = Theme::over(&KitTheme::global(cx).colors, dark);
    cx.set_global(palette);
    KitTheme::update(cx, |kit| {
        write_palette(&mut kit.colors, palette);
        kit.radius = RADIUS_SM;
        kit.radius_lg = RADIUS_MD;
    });
}

impl SearchableListItem for Project {
    type Value = i32;

    fn title(&self) -> SharedString {
        self.name.clone().into()
    }

    fn value(&self) -> &i32 {
        &self.id
    }
}

impl SearchableListItem for Issue {
    type Value = i32;

    fn title(&self) -> SharedString {
        format!("#{} - {}", self.id, self.subject).into()
    }

    fn value(&self) -> &i32 {
        &self.id
    }
}

impl SearchableListItem for Activity {
    type Value = i32;

    fn title(&self) -> SharedString {
        self.name.clone().into()
    }

    fn value(&self) -> &i32 {
        &self.id
    }
}

/// A [`Choice`] fed from its view's state at render, where the window its setters need is at hand. It remembers what
/// it shows, so an unchanged list keeps its open menu and search, and hands the confirmed item back.
///
/// The keyboard bringing the focus in opens the list, and typing on the
/// closed list opens it and searches what was typed.
pub struct ChoiceField<T: SearchableListItem<Value = i32> + 'static> {
    pub state: Entity<Choice<T>>,
    /// The state's own handle points to its list while open.
    trigger: FocusHandle,
    shown: Rc<RefCell<Vec<T>>>,
    opening: Opening,
    _subscriptions: [Subscription; 3],
}

/// What the keyboard asked of a list it is opening. The list takes it only once rendered; GPUI reports the focus
/// leaving the trigger for the list after that same frame.
#[derive(Clone, Default)]
struct Opening(Rc<RefCell<Option<Vec<Keystroke>>>>);

impl Opening {
    fn start(&self, window: &mut Window, cx: &mut App) {
        if self.0.replace(Some(Vec::new())).is_none() {
            window.dispatch_action(Box::new(SelectDown), cx);
        }
    }

    fn type_in(&self, keystroke: Keystroke, window: &mut Window, cx: &mut App) {
        self.start(window, cx);
        if let Some(typed) = self.0.borrow_mut().as_mut() {
            typed.push(keystroke);
        }
    }

    fn finish(&self) -> Option<Vec<Keystroke>> {
        self.0.take()
    }
}

impl<T: SearchableListItem<Value = i32> + 'static> ChoiceField<T> {
    pub fn new<V: 'static>(
        window: &mut Window,
        cx: &mut Context<V>,
        on_choose: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> Self {
        let state = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let trigger = state.focus_handle(cx);
        let shown: Rc<RefCell<Vec<T>>> = Rc::default();
        let opening = Opening::default();
        let chosen = cx.subscribe(&state, {
            let shown = shown.clone();
            move |view, _, event: &SelectEvent<SearchableVec<T>>, cx| {
                let SelectEvent::Confirm(Some(id)) = event else {
                    return;
                };
                let item = shown
                    .borrow()
                    .iter()
                    .find(|item| item.value() == id)
                    .cloned();
                if let Some(item) = item {
                    on_choose(view, item, cx);
                }
            }
        });
        let focus_in = cx.on_focus_in(&trigger, window, {
            let opening = opening.clone();
            move |_, window, cx| {
                if window.last_input_was_keyboard() {
                    opening.start(window, cx);
                }
            }
        });
        let left_for_list = cx.on_blur(&trigger, window, {
            let (opening, choice) = (opening.clone(), state.downgrade());
            move |_, window, cx| {
                let Some(typed) = opening.finish() else {
                    return;
                };
                let Ok((chosen, list)) = choice.read_with(cx, |choice, cx| {
                    (choice.selected_value().is_some(), choice.focus_handle(cx))
                }) else {
                    return;
                };
                if list.is_focused(window) {
                    hand_to_list(typed, chosen, list, window, cx);
                }
            }
        });
        ChoiceField {
            state,
            trigger,
            shown,
            opening,
            _subscriptions: [chosen, focus_in, left_for_list],
        }
    }

    /// Lists `items`, plus `kept` when they lack it, and selects the item with the `selected` id.
    pub fn show(
        &mut self,
        items: &[T],
        kept: Option<&T>,
        selected: Option<i32>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let kept = kept.filter(|kept| !items.iter().any(|item| item.value() == kept.value()));
        let listed = || items.iter().chain(kept);
        if !listed()
            .map(T::value)
            .eq(self.shown.borrow().iter().map(T::value))
        {
            let fresh: Vec<T> = listed().cloned().collect();
            self.shown.replace(fresh.clone());
            self.state.update(cx, |state, cx| {
                state.set_items(SearchableVec::new(fresh), window, cx)
            });
        }
        if self.state.read(cx).selected_value().copied() == selected {
            return;
        }
        self.state.update(cx, |state, cx| match selected {
            Some(id) => state.set_selected_value(&id, window, cx),
            None => state.set_selected_index(None, window, cx),
        });
    }
}

/// Replays what was typed into the list's search; with nothing typed nor chosen, highlights the first item so that
/// Enter takes it. A chosen item is already highlighted.
fn hand_to_list(
    typed: Vec<Keystroke>,
    chosen: bool,
    list: FocusHandle,
    window: &mut Window,
    cx: &mut App,
) {
    if typed.is_empty() {
        if !chosen {
            list.dispatch_action(&SelectDown, window, cx);
        }
        return;
    }
    window.defer(cx, move |window, cx| {
        for keystroke in typed {
            window.dispatch_keystroke(keystroke, cx);
        }
    });
}

/// A character typed without a shortcut modifier. Space is left to the list, which opens on it.
fn types_text(keystroke: &Keystroke) -> bool {
    let modifiers = keystroke.modifiers;
    let shortcut = modifiers.control || modifiers.platform || modifiers.function;
    let text = keystroke.key_char.as_deref().unwrap_or_default();
    !shortcut && !text.trim().is_empty() && !text.chars().any(char::is_control)
}

pub struct ChoiceLook {
    pub label: SharedString,
    pub placeholder: SharedString,
    /// The text key shown when the list has no item at all.
    pub empty: &'static str,
    pub disabled: bool,
    pub error: bool,
    pub loading: bool,
}

/// What a list shows while nothing is chosen: that it is loading, or what to pick.
pub fn choice_placeholder(loading: bool, prompt: &str, cx: &App) -> SharedString {
    if loading {
        tr(cx, "loading")
    } else {
        tr(cx, prompt)
    }
}

pub fn choice_field<T: SearchableListItem<Value = i32> + 'static>(
    id: &'static str,
    field: &ChoiceField<T>,
    look: ChoiceLook,
    palette: &Theme,
    window: &Window,
    cx: &App,
) -> Div {
    let trigger = field.trigger.clone();
    let focused = trigger.contains_focused(window, cx);
    let empty = if field.shown.borrow().is_empty() {
        tr(cx, look.empty)
    } else {
        tr(cx, "no_search_results")
    };
    let opening = field.opening.clone();
    let typing_on_closed = !look.disabled;
    labelled_field(
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .child(field_label(look.label, focused, look.error, palette))
            .when(look.loading, |label| {
                label.child(Spinner::new().xsmall().color(palette.text_muted))
            }),
        Select::new(&field.state)
            .id(id)
            .placeholder(look.placeholder)
            .search_placeholder(tr(cx, "search"))
            .empty(move |_, _| div().p_2().body().child(empty.clone()))
            .disabled(look.disabled)
            .when(look.error, |select| select.border_color(palette.danger)),
    )
    .on_key_down(move |event: &KeyDownEvent, window, cx| {
        if typing_on_closed && trigger.is_focused(window) && types_text(&event.keystroke) {
            cx.stop_propagation();
            opening.type_in(event.keystroke.clone(), window, cx);
        }
    })
}

pub fn text_input(state: &Entity<InputState>, error: bool, palette: &Theme) -> Input {
    Input::new(state).when(error, |input| input.border_color(palette.danger))
}

pub fn hours_error_text(error: HoursError, daily: Hours, cx: &App) -> SharedString {
    match error {
        HoursError::Invalid => tr(cx, "invalid_number"),
        HoursError::NotPositive => tr(cx, "hours_must_be_positive"),
        HoursError::AboveDaily => trf(cx, "hours_max_value", &[daily.format(language(cx)).into()]),
    }
}

pub fn comment_counter(length: usize, palette: &Theme, cx: &App) -> Div {
    let color = if length > COMMENT_WARNING_CHARS {
        palette.danger
    } else {
        palette.text_muted
    };
    div()
        .caption()
        .text_color(color)
        .child(trf(cx, "char_count", &[length.into()]))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::ui::theme::{BORDER_CONTRAST, TEXT_CONTRAST, contrast};

    fn assert_readable(name: &str, cx: &App) {
        let palette = *cx.global::<Theme>();
        let texts = [
            ("text", palette.text, palette.background),
            ("text_muted", palette.text_muted, palette.surface),
            ("text_muted on a card", palette.text_muted, palette.card),
            ("danger", palette.danger, palette.background),
            ("warning", palette.warning, palette.surface),
            ("on_accent", palette.on_accent, palette.accent),
            (
                "on_success_soft",
                palette.on_success_soft,
                palette.background.blend(palette.success_soft),
            ),
            (
                "on_accent_soft",
                palette.on_accent_soft,
                palette.background.blend(palette.accent_soft),
            ),
        ];
        for (role, color, behind) in texts {
            let ratio = contrast(color, behind);
            assert!(ratio >= TEXT_CONTRAST, "{name}: {role} at {ratio:.2}");
        }
        let selected_week = palette.surface.blend(palette.accent_soft);
        for (place, behind) in [("panel", palette.surface), ("selected week", selected_week)] {
            let ratio = contrast(palette.track, behind);
            assert!(
                ratio >= BORDER_CONTRAST,
                "{name}: track on a {place} at {ratio:.2}"
            );
        }
    }

    fn mocha_blue() -> gpui::Hsla {
        gpui::rgb(0x89b4fa).into()
    }

    #[gpui::test]
    fn a_bundled_theme_gives_its_mode_and_colors_to_the_app(cx: &mut TestAppContext) {
        cx.update(|cx| {
            init(cx);
            set_theme(false, Some("Catppuccin Mocha"), cx);
            let palette = *cx.global::<Theme>();
            assert!(palette.dark);
            assert_eq!(mocha_blue(), palette.accent);
            assert_eq!(mocha_blue(), KitTheme::global(cx).button_primary);
        });
    }

    #[gpui::test]
    fn cards_stand_out_from_the_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            init(cx);
            for name in ["Catppuccin Latte", "Catppuccin Mocha"] {
                set_theme(false, Some(name), cx);
                let palette = *cx.global::<Theme>();
                assert!(palette.card.l > palette.background.l, "{name}");
            }
        });
    }

    #[gpui::test]
    fn a_dark_theme_lightens_its_layers_from_the_window_up(cx: &mut TestAppContext) {
        cx.update(|cx| {
            init(cx);
            set_theme(true, Some("Harper"), cx);
            let palette = *cx.global::<Theme>();
            let layers = [
                palette.background,
                palette.surface,
                palette.card,
                palette.raised,
            ];
            assert!(palette.background.l >= 0.07);
            assert!(layers.windows(2).all(|pair| pair[0].l < pair[1].l));
            assert_eq!(palette.raised, KitTheme::global(cx).popover);
        });
    }

    #[gpui::test]
    fn leaving_a_bundled_theme_puts_the_default_one_back(cx: &mut TestAppContext) {
        cx.update(|cx| {
            init(cx);
            set_theme(true, None, cx);
            let default_dark = *cx.global::<Theme>();
            set_theme(true, Some("Catppuccin Mocha"), cx);
            set_theme(true, None, cx);
            let palette = *cx.global::<Theme>();
            assert_eq!(
                (default_dark.background, default_dark.accent),
                (palette.background, palette.accent)
            );
        });
    }

    #[gpui::test]
    fn the_default_theme_takes_the_purple_of_the_icon(cx: &mut TestAppContext) {
        cx.update(|cx| {
            init(cx);
            for dark in [false, true] {
                set_theme(dark, None, cx);
                let accent = cx.global::<Theme>().accent;
                assert!(
                    (0.70..0.78).contains(&accent.h),
                    "dark {dark}: hue {}",
                    accent.h
                );
            }
            let themes = bundled_themes(cx);
            assert!(!themes.iter().any(|name| name.starts_with("Pack Solutions")));
        });
    }

    #[gpui::test]
    fn every_bundled_theme_applies_in_its_own_mode(cx: &mut TestAppContext) {
        cx.update(|cx| {
            init(cx);
            let themes = bundled_themes(cx);
            assert_eq!(36, themes.len());
            for name in &themes {
                let dark = theme_is_dark(name, cx).unwrap();
                set_theme(!dark, Some(name), cx);
                assert_eq!(dark, cx.global::<Theme>().dark, "{name}");
                assert_readable(name, cx);
            }
            for dark in [false, true] {
                set_theme(dark, None, cx);
                assert_readable("default", cx);
            }
            let first_dark = themes
                .iter()
                .position(|name| theme_is_dark(name, cx) == Some(true));
            assert!(
                themes[first_dark.unwrap()..]
                    .iter()
                    .all(|name| theme_is_dark(name, cx) == Some(true))
            );
            assert_eq!(None, theme_is_dark("Unknown", cx));
        });
    }
}
