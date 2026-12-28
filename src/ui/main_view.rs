//! The main window: top bar, weekly bars, month list and entry form.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    Anchor, AnyElement, App, AsyncApp, Context, Div, Entity, FocusHandle, Focusable, FontWeight,
    HighlightStyle, Hsla, KeyBinding, MouseButton, Pixels, ScrollHandle, SharedString, StyledText,
    Subscription, Task, WeakEntity, Window, actions, div, linear_color_stop, linear_gradient,
    prelude::*, px, relative,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::component::{
    Disableable as _, FocusTrapElement as _, Icon, Selectable as _, Sizable as _,
};
use jiff::civil::{Date, DateTime};

use super::absences::{AbsencesContext, AbsencesDialog, AbsencesEvent};
use super::bulk_edit::{BulkEditDialog, BulkEditEvent};
use super::celebration::{self, Celebration};
use super::config_dialog::{ConfigDialog, ConfigDialogEvent, UpdateCheckStatus};
use super::date_picker::{DatePicked, DatePicker};
use super::entry_form::{EntryForm, FormEvent};
use super::help::HelpDialog;
use super::loading::WaitIndicator;
use super::theme::{
    COLUMN_TOP, RADIUS_LG, RADIUS_MD, RADIUS_SM, Theme, Typography, UiLanguage, baseline_lift,
    language, theme, tr, trf,
};
use super::user_switcher::{SwitcherEvent, UserSwitcher};
use super::widgets::{
    ButtonKind, button, dialog_actions, dialog_title, icon_button, modal, tooltip,
};
use crate::config::{Config, ConfigStore};
use crate::domain::bulk::BulkChange;
use crate::domain::calendar::{YearMonth, count_working_days, iso_week_number, today, week_start};
use crate::domain::day_copy::DayCopy;
use crate::domain::entries::{
    DayGroup, DuplicateTarget, duplicate_dates, first_incomplete_date, group_by_day_descending,
    hours_on, next_weekday, week_anchors, with_saved_entry,
};
use crate::domain::progress::{MonthProgress, WeeklyProgress, weekly_progress};
use crate::domain::work_hours::is_day_full;
use crate::domain::{Hours, TimeEntry, User};
use crate::http::Transport;
use crate::i18n;
use crate::lucca::LuccaClient;
use crate::lucca::absences::MatchCache;
use crate::lucca::session::SessionStore;
use crate::lucca::targets::load_targets;
use crate::redmine::{ApiError, RedmineClient};
use crate::update::{self, UpdateInfo};

actions!(
    main_view,
    [PreviousMonth, NextMonth, CurrentMonth, CloseDialog]
);

pub(super) const CONTEXT: &str = "MainView";
const DIALOG_CONTEXT: &str = "MainViewDialog";
const TOAST_DURATION: Duration = Duration::from_secs(4);
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const ENTRY_ROW: &str = "entry-row";
const WEEK_CELL_PADDING: Pixels = px(6.);
const DAY_HEADER_TOP: Pixels = px(16.);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("alt-left", PreviousMonth, Some(CONTEXT)),
        KeyBinding::new("alt-right", NextMonth, Some(CONTEXT)),
        KeyBinding::new("alt-t", CurrentMonth, Some(CONTEXT)),
        KeyBinding::new("escape", CloseDialog, Some(DIALOG_CONTEXT)),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastKind {
    Success,
    Warning,
    Error,
}

struct WriteProgress {
    done: Arc<AtomicUsize>,
    total: usize,
}

// What content stays at while it is read again, so it still reads as there but no longer settled.
const REFRESHING_OPACITY: f32 = 0.6;

struct Toast {
    id: u64,
    kind: ToastKind,
    text: SharedString,
}

/// High enough to leave the form's save button, at the bottom right, uncovered.
const TOAST_BOTTOM: Pixels = px(88.);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refresh {
    Shown,
    Failed,
    /// The user moved to another month while it was read.
    Elsewhere,
}

/// The month and user a list was read for.
#[derive(Clone, PartialEq)]
struct ListScope {
    month: YearMonth,
    user: Option<String>,
}

enum Dialog {
    Error {
        message: SharedString,
        details: String,
        show_details: bool,
    },
    ConfirmDelete(TimeEntry),
    BulkDelete,
    BulkEdit(Entity<BulkEditDialog>),
    DuplicateRange {
        entry: TimeEntry,
        from: Entity<DatePicker>,
        to: Entity<DatePicker>,
    },
    Config(Entity<ConfigDialog>),
    Absences(Entity<AbsencesDialog>),
    Help(Entity<HelpDialog>),
    Update,
    EntryDetails(TimeEntry),
    DayDetails(Date),
}

/// How the month's entries are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ViewMode {
    /// The weekly bars, the list of entries by day and the entry form.
    #[default]
    Detailed,
    /// A calendar of the month, one week per row.
    Month,
}

impl Dialog {
    // Settings and absences focus their own first control and close themselves; the others have only buttons.
    fn handles_its_own_keys(&self) -> bool {
        matches!(self, Dialog::Config(_) | Dialog::Absences(_))
    }
}

/// An action that drops the form's unsaved edits, waiting for the user's consent.
#[derive(Clone)]
enum Leave {
    Month(YearMonth),
    Select(TimeEntry),
    CopyToForm(TimeEntry),
    Impersonate(Option<User>),
    /// Days picked in the month view, first to last.
    Days(Date, Date),
}

pub struct MainView {
    focus_handle: FocusHandle,
    dialog_focus: FocusHandle,
    /// What had the focus before a dialog took it, to give it back once the dialog closes.
    focus_before_dialog: Option<FocusHandle>,
    store: Arc<ConfigStore>,
    config: Config,
    client: Arc<RedmineClient>,
    lucca: Arc<LuccaClient>,
    lucca_sessions: Arc<SessionStore>,
    lucca_matches: Arc<Mutex<MatchCache>>,
    form: Entity<EntryForm>,
    month: YearMonth,
    entries: Vec<TimeEntry>,
    entries_month: Option<YearMonth>,
    entries_user: Option<String>,
    loading: bool,
    global_loading: bool,
    load_task: Option<Task<()>>,
    open_full_day_on_load: bool,
    selected_date: Date,
    selected_ids: BTreeSet<i32>,
    deleting: Option<i32>,
    // The row whose duplicate menu is open keeps its actions shown, though the pointer has left it.
    menu_entry: Option<i32>,
    copying_day: bool,
    // Writes still running: they carry the impersonated user, which must not change under them.
    writes_in_flight: usize,
    write_progress: Option<WriteProgress>,
    wait: WaitIndicator,
    refresh_wait: WaitIndicator,
    wait_shown: bool,
    refresh_shown: bool,
    current_user: Option<User>,
    user_failed: bool,
    all_users: Vec<User>,
    impersonated: Option<User>,
    user_switcher: Option<(Entity<UserSwitcher>, Subscription)>,
    dialog: Option<Dialog>,
    pending_leave: Option<Leave>,
    pane: Pane,
    view_mode: ViewMode,
    /// The days being picked in the month view, as (first clicked, last reached).
    month_selection: Option<(Date, Date)>,
    selecting_days: bool,
    /// The days the form was opened for in the month view, first to last.
    days_panel: Option<(Date, Date)>,
    toasts: Vec<Toast>,
    next_toast_id: u64,
    celebration: Option<(Celebration, Task<()>)>,
    update: Option<UpdateInfo>,
    update_transport: Option<Arc<dyn Transport>>,
    update_checking: bool,
    update_requested_manually: bool,
    list_scroll: ScrollHandle,
    scroll_to_selected_week: bool,
    now: DateTime,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl MainView {
    pub fn new(
        store: Arc<ConfigStore>,
        client: Arc<RedmineClient>,
        lucca: Arc<LuccaClient>,
        lucca_sessions: Arc<SessionStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> MainView {
        let config = store.load();
        let form = cx.new(|cx| {
            EntryForm::new(
                client.clone(),
                config.daily_hours,
                config.non_working_iso_days.clone(),
                window,
                cx,
            )
        });
        let subscriptions = vec![
            cx.subscribe(&form, |this: &mut Self, _, event: &FormEvent, cx| {
                this.on_form_event(event, cx)
            }),
            cx.observe(&form, |_, _, cx| cx.notify()),
        ];
        let month = YearMonth::current();
        let mut view = MainView {
            focus_handle: cx.focus_handle(),
            dialog_focus: cx.focus_handle(),
            focus_before_dialog: None,
            store,
            config,
            client,
            lucca,
            lucca_sessions,
            lucca_matches: Arc::default(),
            form,
            month,
            entries: Vec::new(),
            entries_month: None,
            entries_user: None,
            loading: false,
            global_loading: false,
            load_task: None,
            open_full_day_on_load: false,
            selected_date: today(),
            selected_ids: BTreeSet::new(),
            deleting: None,
            menu_entry: None,
            copying_day: false,
            writes_in_flight: 0,
            write_progress: None,
            wait: WaitIndicator::default(),
            refresh_wait: WaitIndicator::default(),
            wait_shown: false,
            refresh_shown: false,
            current_user: None,
            user_failed: false,
            all_users: Vec::new(),
            impersonated: None,
            user_switcher: None,
            dialog: None,
            pending_leave: None,
            pane: Pane::default(),
            view_mode: ViewMode::default(),
            month_selection: None,
            selecting_days: false,
            days_panel: None,
            toasts: Vec::new(),
            next_toast_id: 0,
            celebration: None,
            update: None,
            update_transport: None,
            update_checking: false,
            update_requested_manually: false,
            list_scroll: ScrollHandle::new(),
            scroll_to_selected_week: false,
            now: jiff::Zoned::now().datetime(),
            _tasks: Vec::new(),
            _subscriptions: subscriptions,
        };
        view._tasks.push(view.start_clock(cx));
        view.reload_absence_issues(cx);
        view.load_user(cx);
        view.load_entries(month, cx);
        view
    }

    fn start_clock(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            loop {
                let now = jiff::Zoned::now().datetime();
                let into_minute = u64::from(now.second() as u8) * 1000
                    + (now.subsec_nanosecond() / 1_000_000) as u64;
                cx.background_executor()
                    .timer(Duration::from_millis(60_000 - into_minute.min(59_999)))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        this.now = jiff::Zoned::now().datetime();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    fn load_user(&mut self, cx: &mut Context<Self>) {
        self.impersonated = None;
        self.read_user(cx);
    }

    fn read_user(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let (user, users) = cx
                .background_spawn(async move {
                    let user = client.current_user();
                    let users = match &user {
                        Some(user) if user.admin => client.list_users().unwrap_or_else(|error| {
                            log::warn!("Failed to load users for impersonation: {error}");
                            Vec::new()
                        }),
                        _ => Vec::new(),
                    };
                    (user, users)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.user_failed = user.is_none();
                this.current_user = user;
                this.all_users = users;
                cx.notify();
            });
        })
        .detach();
    }

    // The user and the projects are read only at start: a failure there is otherwise never retried.
    fn reload_what_failed(&mut self, cx: &mut Context<Self>) {
        // A user may be acted as meanwhile, with the client already switched: it stays.
        if self.user_failed {
            self.user_failed = false;
            self.read_user(cx);
        }
        self.form
            .update(cx, |form, cx| form.reload_projects_if_failed(cx));
    }

    fn daily(&self) -> Hours {
        self.config.daily_hours
    }

    fn total_hours(&self) -> Hours {
        self.entries.iter().map(|entry| entry.hours).sum()
    }

    fn month_progress(&self) -> MonthProgress {
        MonthProgress::new(
            &self.entries,
            self.month,
            &self.config.non_working_iso_days,
            self.daily(),
        )
    }

    fn impersonated_login(&self) -> Option<String> {
        self.impersonated.as_ref().map(|user| user.login.clone())
    }

    fn list_scope(&self) -> ListScope {
        ListScope {
            month: self.month,
            user: self.impersonated_login(),
        }
    }

    /// The entries the form may rely on: only those loaded for the user shown now.
    fn sync_form(&mut self, cx: &mut Context<Self>) {
        let current = self.entries_user == self.impersonated_login();
        let (logged, month) = if current {
            (self.entries.clone(), self.entries_month)
        } else {
            (Vec::new(), None)
        };
        let (global, copying) = (self.global_loading, self.copying_day);
        self.form.update(cx, |form, cx| {
            form.set_logged(logged, month, cx);
            form.set_busy(global, copying, cx);
        });
    }

    fn set_selected_date(&mut self, date: Date, cx: &mut Context<Self>) {
        self.selected_date = date;
        self.scroll_to_selected_week = true;
        self.form
            .update(cx, |form, cx| form.set_initial_date(date, cx));
    }

    fn load_entries(&mut self, month: YearMonth, cx: &mut Context<Self>) {
        let user = self.impersonated_login();
        let open_full_day = std::mem::take(&mut self.open_full_day_on_load);
        let client = self.client.clone();
        self.loading = true;
        // Replacing the task drops the previous one: a late reply never overwrites a newer month.
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { client.time_entries_for_month(month) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.entries_loaded(month, user, open_full_day, result, cx)
            });
        }));
        cx.notify();
    }

    fn entries_loaded(
        &mut self,
        month: YearMonth,
        user: Option<String>,
        open_full_day: bool,
        result: Result<Vec<TimeEntry>, ApiError>,
        cx: &mut Context<Self>,
    ) {
        self.loading = false;
        self.global_loading = false;
        match result {
            Ok(entries) => {
                self.reload_what_failed(cx);
                self.show_entries(entries, ListScope { month, user });
                self.sync_form(cx);
                let first = first_incomplete_date(
                    month,
                    &self.entries,
                    &self.config.non_working_iso_days,
                    self.daily(),
                );
                self.set_selected_date(first, cx);
                // A complete month has no incomplete day: show the first day's entry, as day navigation does.
                let day_entries: Vec<&TimeEntry> = self
                    .entries
                    .iter()
                    .filter(|entry| entry.date == first)
                    .collect();
                let day_full = is_day_full(hours_on(&self.entries, first), self.daily());
                let form = self.form.read(cx);
                let form_free = !form.is_editing() && !form.has_changes();
                if open_full_day
                    && day_full
                    && form_free
                    && let Some(entry) = day_entries.first()
                {
                    let entry = (*entry).clone();
                    self.form
                        .update(cx, |form, cx| form.open_entry(Some(&entry), None, cx));
                }
            }
            Err(error) => {
                self.handle_error(&error, cx);
                self.entries.clear();
                self.entries_month = None;
                self.sync_form(cx);
            }
        }
        cx.notify();
    }

    fn on_form_event(&mut self, event: &FormEvent, cx: &mut Context<Self>) {
        match event {
            FormEvent::Save(entry) => self.save_entry(entry.clone(), cx),
            FormEvent::SaveRange(entries) => self.save_range(entries.clone(), cx),
            FormEvent::Cancelled => self.close_days_panel(cx),
            FormEvent::MonthRequested(month) => {
                if *month == self.month {
                    self.load_entries(*month, cx)
                } else {
                    self.change_month(*month, cx)
                }
            }
            FormEvent::CopyDay(copy) => self.copy_day(copy.clone(), cx),
            FormEvent::Error(message) => self.toast(ToastKind::Error, message.clone(), cx),
        }
    }

    fn change_month(&mut self, month: YearMonth, cx: &mut Context<Self>) {
        if self.days_panel.is_some() {
            self.close_days_panel(cx);
            self.form.update(cx, |form, cx| form.clear_range(cx));
        }
        self.month = month;
        self.selected_ids.clear();
        self.load_entries(month, cx);
    }

    // Writes made for the current user must not end up under the next one.
    fn switch_waits_for_writes(&mut self, leave: &Leave, cx: &mut Context<Self>) -> bool {
        let waits = matches!(leave, Leave::Impersonate(_)) && self.writes_in_flight > 0;
        if waits {
            self.toast(
                ToastKind::Warning,
                tr(cx, "impersonate_wait_for_writes"),
                cx,
            );
        }
        waits
    }

    fn leave(&mut self, leave: Leave, cx: &mut Context<Self>) {
        if self.switch_waits_for_writes(&leave, cx) {
            return;
        }
        let form = self.form.read(cx);
        let replaces_form = match leave {
            // Without an open entry, the new-entry form keeps what was typed: nothing is lost.
            Leave::Month(_) | Leave::Days(..) => form.is_editing(),
            _ => true,
        };
        if replaces_form && form.has_changes() {
            self.pending_leave = Some(leave);
            cx.notify();
        } else {
            self.apply_leave(leave, cx);
        }
    }

    fn apply_leave(&mut self, leave: Leave, cx: &mut Context<Self>) {
        if self.switch_waits_for_writes(&leave, cx) {
            return;
        }
        match leave {
            Leave::Month(month) => {
                let form = self.form.read(cx);
                // A new entry being typed keeps the day picked for it rather than jumping into this month.
                let follows = form.is_editing() || !form.has_changes();
                if month != self.month {
                    self.open_full_day_on_load = follows;
                }
                self.form.update(cx, |form, cx| {
                    if form.is_editing() {
                        form.open_entry(None, None, cx);
                    }
                    if follows {
                        form.follow_initial_date(cx);
                    }
                });
                self.change_month(month, cx);
            }
            Leave::Select(entry) => {
                self.pane = Pane::Form;
                self.form
                    .update(cx, |form, cx| form.open_entry(Some(&entry), None, cx));
            }
            Leave::CopyToForm(entry) => {
                self.pane = Pane::Form;
                self.form.update(cx, |form, cx| {
                    if form.is_editing() {
                        form.open_entry(None, None, cx);
                    }
                    form.copy_from(entry, cx);
                });
            }
            Leave::Days(from, to) => {
                self.days_panel = Some((from, to));
                self.pane = Pane::Form;
                self.form
                    .update(cx, |form, cx| form.set_range(from, to, cx));
            }
            Leave::Impersonate(user) => {
                self.close_days_panel(cx);
                self.impersonated = user;
                self.client.set_impersonation(self.impersonated_login());
                self.selected_ids.clear();
                self.form.update(cx, |form, cx| {
                    form.open_entry(None, None, cx);
                    form.reload_projects(cx);
                });
                self.sync_form(cx);
                self.load_entries(self.month, cx);
            }
        }
        cx.notify();
    }

    fn show_month(&mut self, month: YearMonth, cx: &mut Context<Self>) {
        if self.loading || self.global_loading || self.dialog_shown(cx) {
            return;
        }
        self.leave(Leave::Month(month), cx);
    }

    fn previous_month(&mut self, _: &PreviousMonth, _: &mut Window, cx: &mut Context<Self>) {
        self.show_month(self.month.plus_months(-1), cx);
    }

    fn next_month(&mut self, _: &NextMonth, _: &mut Window, cx: &mut Context<Self>) {
        self.show_month(self.month.plus_months(1), cx);
    }

    fn current_month(&mut self, _: &CurrentMonth, _: &mut Window, cx: &mut Context<Self>) {
        self.show_month(YearMonth::current(), cx);
    }

    fn save_entry(&mut self, entry: TimeEntry, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let started_in = self.month;
        let previous_total = self.total_hours();
        self.spawn_write(cx, async move |this, cx| {
            let is_new = entry.id.is_none();
            let saved = cx
                .background_spawn({
                    let client = client.clone();
                    async move {
                        if is_new {
                            client.create_time_entry(&entry)
                        } else {
                            client.update_time_entry(&entry)
                        }
                    }
                })
                .await;
            let saved = match saved {
                Ok(saved) => saved,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.handle_error(&error, cx);
                        this.form.update(cx, |form, cx| form.save_finished(cx));
                    });
                    return;
                }
            };
            let Ok(scope) = this.read_with(cx, |this, _| this.list_scope()) else {
                return;
            };
            let month = scope.month;
            let refreshed = cx
                .background_spawn(async move { client.time_entries_for_month(month) })
                .await;
            let previous_total = (month == started_in).then_some(previous_total);
            let _ = this.update(cx, |this, cx| {
                this.entry_saved(saved, is_new, scope, refreshed, previous_total, cx)
            });
        });
    }

    fn spawn_write(
        &mut self,
        cx: &mut Context<Self>,
        write: impl AsyncFnOnce(WeakEntity<Self>, &mut AsyncApp) + 'static,
    ) {
        self.writes_in_flight += 1;
        cx.spawn(async move |this, cx| {
            write(this.clone(), cx).await;
            let _ = this.update(cx, |this, cx| {
                this.writes_in_flight -= 1;
                cx.notify();
            });
        })
        .detach();
    }

    fn shows_stale_month(&self) -> bool {
        self.loading
            && (self.entries_month != Some(self.month)
                || self.entries_user != self.impersonated_login())
    }

    fn update_waits(&mut self, cx: &mut Context<Self>) {
        let reading = !self.global_loading && (self.loading || self.writes_in_flight > 0);
        let form_waits = !self.global_loading && self.form.read(cx).is_waiting();
        self.wait_shown = self.wait.visible(reading || form_waits, cx);
        let refreshing = reading && !self.shows_stale_month();
        self.refresh_shown = self.refresh_wait.visible(refreshing, cx);
    }

    // The counter moves on background threads: the toast reads it again until the writes end.
    fn follow_write_progress(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let going = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.write_progress.is_some()
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        })
        .detach();
    }

    fn show_entries(&mut self, entries: Vec<TimeEntry>, scope: ListScope) {
        self.selected_ids
            .retain(|id| entries.iter().any(|entry| entry.id == Some(*id)));
        self.entries = entries;
        self.entries_month = Some(scope.month);
        self.entries_user = scope.user;
    }

    /// Shows a list read again after a write, unless the user has moved to another month or user meanwhile.
    fn take_refresh(
        &mut self,
        scope: ListScope,
        refreshed: Result<Vec<TimeEntry>, ApiError>,
        cx: &mut Context<Self>,
    ) -> Refresh {
        if scope != self.list_scope() {
            return Refresh::Elsewhere;
        }
        match refreshed {
            Ok(entries) => {
                self.show_entries(entries, scope);
                Refresh::Shown
            }
            Err(error) => {
                self.handle_error(&error, cx);
                Refresh::Failed
            }
        }
    }

    fn entry_saved(
        &mut self,
        saved: TimeEntry,
        is_new: bool,
        scope: ListScope,
        refreshed: Result<Vec<TimeEntry>, ApiError>,
        previous_total: Option<Hours>,
        cx: &mut Context<Self>,
    ) {
        let month = scope.month;
        // A failed refresh must still clear the form: the entry is saved, and saving again would duplicate it.
        let refresh = self.take_refresh(scope, refreshed, cx);
        if refresh == Refresh::Failed {
            self.entries = with_saved_entry(&self.entries, &saved, month);
        }
        let refreshed = refresh == Refresh::Shown;
        // Only a refreshed row holds the hours Redmine kept once it capped the day.
        let created = (is_new && refreshed)
            .then(|| self.entries.iter().find(|e| e.id == saved.id).cloned())
            .flatten();
        self.sync_form(cx);
        let next_date = created.as_ref().map(|entry| entry.date).unwrap_or_else(|| {
            first_incomplete_date(
                self.month,
                &self.entries,
                &self.config.non_working_iso_days,
                self.daily(),
            )
        });
        self.set_selected_date(next_date, cx);
        self.form.update(cx, |form, cx| {
            form.save_finished(cx);
            form.open_entry(created.as_ref(), None, cx);
            form.follow_initial_date(cx);
        });
        let message = if is_new {
            tr(cx, "entry_created")
        } else {
            tr(cx, "entry_updated")
        };
        self.toast(ToastKind::Success, message, cx);
        if refreshed && let Some(previous_total) = previous_total {
            self.celebrate_if_completed(previous_total, cx);
        }
    }

    fn celebrate_if_completed(&mut self, previous_total: Hours, cx: &mut Context<Self>) {
        if !self.month_progress().just_completed(previous_total) {
            return;
        }
        let celebration = Celebration::new(self.month, &self.config.non_working_iso_days);
        let end = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(celebration::DURATION).await;
            let _ = this.update(cx, |this, cx| {
                this.celebration = None;
                cx.notify();
            });
        });
        self.celebration = Some((celebration, end));
        cx.notify();
    }

    fn delete_entry(&mut self, entry: TimeEntry, cx: &mut Context<Self>) {
        let Some(id) = entry.id else { return };
        self.deleting = Some(id);
        let client = self.client.clone();
        self.spawn_write(cx, async move |this, cx| {
            let result = cx
                .background_spawn(async move { client.delete_time_entry(id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.entries.retain(|entry| entry.id != Some(id));
                        this.sync_form(cx);
                        this.toast(ToastKind::Success, tr(cx, "time_entry_deleted"), cx);
                    }
                    Err(error) => this.handle_error(&error, cx),
                }
                this.load_entries(this.month, cx);
                if this.form.read(cx).editing_id() == Some(id) {
                    this.form
                        .update(cx, |form, cx| form.open_entry(None, None, cx));
                }
                this.deleting = None;
            });
        });
    }

    fn duplicate_entry(
        &mut self,
        entry: TimeEntry,
        target: DuplicateTarget,
        cx: &mut Context<Self>,
    ) {
        let dates = duplicate_dates(&entry, &target, &self.config.non_working_iso_days);
        if dates.is_empty() {
            self.toast(
                ToastKind::Warning,
                tr(cx, "duplicate_range_no_working_days"),
                cx,
            );
            return;
        }
        let write = move |client: &RedmineClient, date: &Date| {
            client.create_time_entry(&TimeEntry {
                id: None,
                date: *date,
                ..entry.clone()
            })
        };
        self.write_entries(dates, write, Self::entries_duplicated, None, cx);
    }

    fn entries_duplicated(&mut self, created: &[TimeEntry], cx: &mut Context<Self>) {
        let message = if created.len() == 1 {
            tr(cx, "entry_created")
        } else {
            trf(cx, "duplicate_entries_created", &[created.len().into()])
        };
        self.toast(ToastKind::Success, message, cx);
    }

    // Writes `items` in parallel, then reads the month again: what was written before one was refused stays written.
    fn write_entries<T: Send + Sync + 'static>(
        &mut self,
        items: Vec<T>,
        write: impl Fn(&RedmineClient, &T) -> Result<TimeEntry, ApiError> + Send + Sync + 'static,
        written: fn(&mut Self, &[TimeEntry], &mut Context<Self>),
        // Runs once the writes end, even when none of them went through.
        settled: Option<fn(&mut Self, &mut Context<Self>)>,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        let started_in = self.month;
        let previous_total = self.total_hours();
        let done = Arc::new(AtomicUsize::new(0));
        if items.len() > 1 {
            self.write_progress = Some(WriteProgress {
                done: done.clone(),
                total: items.len(),
            });
            self.follow_write_progress(cx);
        }
        self.spawn_write(cx, async move |this, cx| {
            let (entries, failure) = cx
                .background_spawn({
                    let client = client.clone();
                    let done = done.clone();
                    async move {
                        write_all(&items, |item| {
                            let written = write(&client, item);
                            done.fetch_add(1, Ordering::Relaxed);
                            written
                        })
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .write_progress
                    .as_ref()
                    .is_some_and(|progress| Arc::ptr_eq(&progress.done, &done))
                {
                    this.write_progress = None;
                    cx.notify();
                }
            });
            let Ok(scope) = this.read_with(cx, |this, _| this.list_scope()) else {
                return;
            };
            let month = scope.month;
            let refreshed = match entries.is_empty() {
                true => None,
                false => Some(
                    cx.background_spawn(async move { client.time_entries_for_month(month) })
                        .await,
                ),
            };
            let previous_total = (month == started_in).then_some(previous_total);
            let _ = this.update(cx, |this, cx| {
                if let Some(settled) = settled {
                    settled(this, cx);
                }
                if let Some(error) = &failure {
                    this.handle_error(error, cx);
                }
                let Some(refreshed) = refreshed else {
                    return;
                };
                let refresh = this.take_refresh(scope, refreshed, cx);
                if refresh == Refresh::Failed {
                    this.list_written(&entries);
                }
                written(this, &entries, cx);
                this.sync_form(cx);
                if refresh == Refresh::Shown
                    && let Some(previous_total) = previous_total
                {
                    this.celebrate_if_completed(previous_total, cx);
                }
                cx.notify();
            });
        });
    }

    fn save_range(&mut self, entries: Vec<TimeEntry>, cx: &mut Context<Self>) {
        let write = |client: &RedmineClient, entry: &TimeEntry| client.create_time_entry(entry);
        let settled: fn(&mut Self, &mut Context<Self>) =
            |this, cx| this.form.update(cx, |form, cx| form.save_finished(cx));
        self.write_entries(entries, write, Self::range_saved, Some(settled), cx);
    }

    fn range_saved(&mut self, created: &[TimeEntry], cx: &mut Context<Self>) {
        self.entries_duplicated(created, cx);
        self.close_days_panel(cx);
        self.form.update(cx, |form, cx| {
            form.open_entry(None, None, cx);
            form.follow_initial_date(cx);
        });
    }

    fn close_days_panel(&mut self, cx: &mut Context<Self>) {
        self.month_selection = None;
        self.selecting_days = false;
        self.days_panel = None;
        cx.notify();
    }

    // Otherwise the list misses entries just written, and the form would offer to write them again.
    fn list_written(&mut self, written: &[TimeEntry]) {
        self.entries = written.iter().fold(self.entries.clone(), |entries, entry| {
            with_saved_entry(&entries, entry, self.month)
        });
    }

    fn copy_day(&mut self, copy: DayCopy, cx: &mut Context<Self>) {
        if self.copying_day || copy.entries.is_empty() {
            return;
        }
        self.copying_day = true;
        self.sync_form(cx);
        let target = copy.entries[0].date;
        let month = YearMonth::of(target);
        let previous_total = (self.month == month).then(|| self.total_hours());
        let client = self.client.clone();
        self.spawn_write(cx, async move |this, cx| {
            let (created, failure) = cx
                .background_spawn({
                    let client = client.clone();
                    async move {
                        // One after the other: the copies were sized together to fit what is left of the day.
                        let mut created = Vec::new();
                        let mut failure: Option<ApiError> = None;
                        for entry in &copy.entries {
                            match client.create_time_entry(entry) {
                                Ok(entry) => created.push(entry),
                                Err(error) => {
                                    let stop = error.is_connection();
                                    failure.get_or_insert(error);
                                    // A copy Redmine refuses (a closed issue, say) must not keep the others out.
                                    if stop {
                                        break;
                                    }
                                }
                            }
                        }
                        (created, failure)
                    }
                })
                .await;
            let still_shown = this.update(cx, |this, cx| {
                if !created.is_empty() {
                    let message = if created.len() == 1 {
                        tr(cx, "entry_created")
                    } else {
                        trf(cx, "duplicate_entries_created", &[created.len().into()])
                    };
                    this.toast(ToastKind::Success, message, cx);
                }
                if let Some(error) = &failure {
                    this.handle_error(error, cx);
                }
                (this.month == month).then(|| this.list_scope())
            });
            let Ok(Some(scope)) = still_shown else {
                let _ = this.update(cx, |this, cx| {
                    this.copying_day = false;
                    this.sync_form(cx);
                });
                return;
            };
            let refreshed = cx
                .background_spawn(async move { client.time_entries_for_month(month) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.day_copied(target, created, scope, refreshed, previous_total, cx)
            });
        });
    }

    fn day_copied(
        &mut self,
        target: Date,
        created: Vec<TimeEntry>,
        scope: ListScope,
        refreshed: Result<Vec<TimeEntry>, ApiError>,
        previous_total: Option<Hours>,
        cx: &mut Context<Self>,
    ) {
        let refresh = self.take_refresh(scope, refreshed, cx);
        if refresh == Refresh::Failed {
            self.list_written(&created);
        }
        self.copying_day = false;
        self.sync_form(cx);
        if refresh == Refresh::Elsewhere {
            return;
        }
        let refreshed = refresh == Refresh::Shown;
        self.set_selected_date(target, cx);
        let first_copy = created.first().filter(|_| refreshed).and_then(|first| {
            self.entries
                .iter()
                .find(|entry| entry.id == first.id)
                .cloned()
        });
        let form = self.form.read(cx);
        if let Some(entry) = first_copy
            && !form.is_editing()
            && !form.has_changes()
        {
            self.form
                .update(cx, |form, cx| form.open_entry(Some(&entry), None, cx));
        }
        if refreshed && let Some(previous_total) = previous_total {
            self.celebrate_if_completed(previous_total, cx);
        }
        cx.notify();
    }

    fn bulk_delete(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<i32> = std::mem::take(&mut self.selected_ids).into_iter().collect();
        if ids.is_empty() {
            return;
        }
        // Optimistic: the rows go at once, while the deletions are still in flight.
        self.entries
            .retain(|entry| !entry.id.is_some_and(|id| ids.contains(&id)));
        if self
            .form
            .read(cx)
            .editing_id()
            .is_some_and(|id| ids.contains(&id))
        {
            self.form
                .update(cx, |form, cx| form.open_entry(None, None, cx));
        }
        self.sync_form(cx);
        let client = self.client.clone();
        self.spawn_write(cx, async move |this, cx| {
            let count = ids.len();
            let result: Result<(), ApiError> = cx
                .background_spawn(async move {
                    std::thread::scope(|scope| {
                        let handles: Vec<_> = ids
                            .iter()
                            .map(|id| scope.spawn(|| client.delete_time_entry(*id)))
                            .collect();
                        handles
                            .into_iter()
                            .try_for_each(|handle| handle.join().expect("delete panicked"))
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.toast(
                        ToastKind::Success,
                        trf(cx, "bulk_entries_deleted", &[count.into()]),
                        cx,
                    ),
                    Err(error) => this.handle_error(&error, cx),
                }
                this.load_entries(this.month, cx);
            });
        });
        cx.notify();
    }

    fn open_bulk_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected: Vec<TimeEntry> = self.selected_entries();
        if selected.is_empty() {
            return;
        }
        let (client, daily) = (self.client.clone(), self.daily());
        let dialog = cx.new(|cx| BulkEditDialog::new(&selected, client, daily, window, cx));
        self._subscriptions.push(cx.subscribe(
            &dialog,
            |this: &mut Self, _, event: &BulkEditEvent, cx| {
                this.dialog = None;
                if let BulkEditEvent::Apply(change) = event {
                    this.bulk_update(change.clone(), cx);
                }
                cx.notify();
            },
        ));
        self.dialog = Some(Dialog::BulkEdit(dialog));
        cx.notify();
    }

    fn selected_entries(&self) -> Vec<TimeEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.id.is_some_and(|id| self.selected_ids.contains(&id)))
            .cloned()
            .collect()
    }

    fn bulk_update(&mut self, change: BulkChange, cx: &mut Context<Self>) {
        let changed: Vec<TimeEntry> = self
            .selected_entries()
            .iter()
            .map(|entry| change.apply(entry))
            .collect();
        if changed.is_empty() {
            return;
        }
        self.selected_ids.clear();
        let write = |client: &RedmineClient, entry: &TimeEntry| client.update_time_entry(entry);
        self.write_entries(changed, write, Self::entries_updated, None, cx);
        cx.notify();
    }

    fn entries_updated(&mut self, updated: &[TimeEntry], cx: &mut Context<Self>) {
        // The form would otherwise save the entry it shows as it was before the change.
        let form = self.form.read(cx);
        let shown = form
            .editing_id()
            .filter(|_| !form.has_changes())
            .and_then(|id| self.entries.iter().find(|entry| entry.id == Some(id)))
            .cloned();
        if let Some(entry) = shown {
            self.form
                .update(cx, |form, cx| form.open_entry(Some(&entry), None, cx));
        }
        let message = trf(cx, "bulk_entries_updated", &[updated.len().into()]);
        self.toast(ToastKind::Success, message, cx);
    }

    /// A refused entry is a toast the user can act on; anything else opens the error dialog.
    fn handle_error(&mut self, error: &ApiError, cx: &mut Context<Self>) {
        if error.is_validation() {
            self.toast(ToastKind::Error, error.message.clone().into(), cx);
            return;
        }
        let message = if error.is_connection() {
            tr(cx, "error_api_unreachable")
        } else {
            tr(cx, "error_dialog_message")
        };
        // These dialogs hold what the user typed or imported: the error goes in a toast rather than replace them.
        if matches!(self.dialog, Some(Dialog::Config(_) | Dialog::Absences(_))) {
            self.toast(ToastKind::Error, message, cx);
            return;
        }
        let details = format!(
            "ApiError (status {}): {}\n{}",
            error.status, error.message, error.body
        );
        self.dialog = Some(Dialog::Error {
            message,
            details,
            show_details: false,
        });
        cx.notify();
    }

    fn toast(&mut self, kind: ToastKind, text: SharedString, cx: &mut Context<Self>) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(Toast { id, kind, text });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            let _ = this.update(cx, |this, cx| {
                this.toasts.retain(|toast| toast.id != id);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_absences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let context = AbsencesContext {
            lucca: self.lucca.clone(),
            redmine: self.client.clone(),
            sessions: self.lucca_sessions.clone(),
            store: self.store.clone(),
            month: self.month,
            impersonated: self.impersonated.clone(),
            matches: self.lucca_matches.clone(),
        };
        let dialog = cx.new(|cx| AbsencesDialog::new(context, window, cx));
        self._subscriptions.push(cx.subscribe(
            &dialog,
            |this: &mut Self, _, event: &AbsencesEvent, cx| match event {
                AbsencesEvent::EntriesChanged => this.load_entries(this.month, cx),
                AbsencesEvent::Dismissed => {
                    this.dialog = None;
                    this.reload_absence_issues(cx);
                    cx.notify();
                }
            },
        ));
        self.dialog = Some(Dialog::Absences(dialog));
        cx.notify();
    }

    /// The absences dialog is where their issues are mapped: re-read once it closes.
    fn reload_absence_issues(&mut self, cx: &mut Context<Self>) {
        let ids = load_targets(self.store.preferences())
            .values()
            .map(|target| target.issue_id)
            .collect();
        self.form
            .update(cx, |form, cx| form.set_absence_issue_ids(ids, cx));
    }

    /// Looks for a newer release now, then once a day; a found update shows as a button in the top bar.
    pub fn start_update_checks(&mut self, transport: Arc<dyn Transport>, cx: &mut Context<Self>) {
        self.update_transport = Some(transport);
        self._tasks.push(cx.spawn(async move |this, cx| {
            loop {
                if this
                    .update(cx, |this, cx| this.check_for_updates(false, cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(UPDATE_CHECK_INTERVAL).await;
            }
        }));
    }

    fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        if manual {
            self.update_requested_manually = true;
            if let Some(Dialog::Config(dialog)) = &self.dialog {
                dialog.update(cx, |dialog, cx| {
                    dialog.set_update_check_status(UpdateCheckStatus::Checking, cx)
                });
            }
        }
        if self.update_checking {
            return;
        }
        let Some(transport) = self.update_transport.clone() else {
            self.update_checked(
                Err(update::CheckError::Body(
                    "update transport is not initialized".into(),
                )),
                cx,
            );
            return;
        };
        self.update_checking = true;
        cx.spawn(async move |this, cx| {
            let checked = cx
                .background_spawn(async move {
                    update::check(transport.as_ref(), update::CURRENT_VERSION)
                })
                .await;
            let _ = this.update(cx, |this, cx| this.update_checked(checked, cx));
        })
        .detach();
    }

    fn update_checked(
        &mut self,
        checked: Result<Option<UpdateInfo>, update::CheckError>,
        cx: &mut Context<Self>,
    ) {
        self.update_checking = false;
        if std::mem::take(&mut self.update_requested_manually)
            && let Some(Dialog::Config(dialog)) = &self.dialog
        {
            let status = match &checked {
                Ok(Some(update)) => UpdateCheckStatus::Available(update.version.clone()),
                Ok(None) => UpdateCheckStatus::NoUpdate,
                Err(_) => UpdateCheckStatus::Failed,
            };
            dialog.update(cx, |dialog, cx| dialog.set_update_check_status(status, cx));
        }
        match checked {
            Ok(found) => {
                self.update = found;
                if self.update.is_none() && matches!(self.dialog, Some(Dialog::Update)) {
                    self.dialog = None;
                }
            }
            // An update found earlier stays offered.
            Err(error) => {
                log::warn!("Update check failed: {error}");
                self.toast(ToastKind::Warning, tr(cx, "update_check_failed"), cx);
            }
        }
        cx.notify();
    }

    fn open_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = Some(Dialog::Help(cx.new(|cx| HelpDialog::new(window, cx))));
        cx.notify();
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let dialog = cx.new(|cx| ConfigDialog::new(store, window, cx));
        self._subscriptions.push(cx.subscribe(
            &dialog,
            |this: &mut Self, _, event: &ConfigDialogEvent, cx| {
                match event {
                    ConfigDialogEvent::Dismissed => this.dialog = None,
                    ConfigDialogEvent::CheckForUpdates => this.check_for_updates(true, cx),
                    ConfigDialogEvent::Saved {
                        config,
                        redmine_changed,
                    } => {
                        this.dialog = None;
                        this.config_saved(config.clone(), *redmine_changed, cx);
                    }
                    ConfigDialogEvent::Failed => {
                        this.toast(ToastKind::Error, tr(cx, "error_saving_config"), cx)
                    }
                }
                cx.notify();
            },
        ));
        self.dialog = Some(Dialog::Config(dialog));
        cx.notify();
    }

    fn config_saved(&mut self, config: Config, redmine_changed: bool, cx: &mut Context<Self>) {
        super::kit::set_theme(config.dark_theme, config.theme.as_deref(), cx);
        cx.set_global(UiLanguage(config.language));
        self.form.update(cx, |form, cx| {
            form.set_settings(config.daily_hours, config.non_working_iso_days.clone(), cx);
        });
        self.config = config;
        self.toast(ToastKind::Success, tr(cx, "configuration_saved"), cx);
        if redmine_changed {
            // The same ids name other entries on another server.
            self.selected_ids.clear();
            self.global_loading = true;
            self.client
                .update_configuration(&self.config.redmine_uri, &self.config.api_key);
            self.load_user(cx);
            self.form.update(cx, |form, cx| form.reload_projects(cx));
            self.load_entries(self.month, cx);
        }
        self.sync_form(cx);
        cx.refresh_windows();
    }
}

/// How the window arranges itself for its width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    /// List and form side by side, with the date and clock in the header.
    Wide,
    /// List and form side by side; the header keeps only its actions.
    Medium,
    /// One pane at a time, switched from above.
    Narrow,
}

impl Layout {
    fn of(window: &Window) -> Layout {
        let width = window.viewport_size().width;
        if width >= px(1100.) {
            Layout::Wide
        } else if width >= px(820.) {
            Layout::Medium
        } else {
            Layout::Narrow
        }
    }

    fn form_width(self) -> Option<Pixels> {
        match self {
            Layout::Wide => Some(px(440.)),
            Layout::Medium => Some(px(380.)),
            Layout::Narrow => None,
        }
    }
}

/// The pane a narrow window shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pane {
    #[default]
    List,
    Form,
}

fn icon(name: IconName) -> Icon {
    Icon::new(name)
}

/// A status pill: the status colour on a tint of itself, readable in both themes.
fn hours_tag(palette: &Theme, selected: bool) -> Tag {
    // A selected entry already has the soft accent behind it.
    let (fill, text) = if selected {
        (palette.accent, palette.on_accent)
    } else {
        (palette.muted, palette.text)
    };
    Tag::custom(fill, text, fill).font_weight(FontWeight::SEMIBOLD)
}

fn entry_meta(entry: &TimeEntry, activity_color: Hsla) -> StyledText {
    let text = format!("{} · {}", entry.project.name, entry.activity.name);
    let activity = text.len() - entry.activity.name.len()..text.len();
    let style = HighlightStyle {
        color: Some(activity_color),
        ..Default::default()
    };
    StyledText::new(text).with_highlights([(activity, style)])
}

fn status_tag(color: Hsla, tint: Hsla) -> Tag {
    Tag::custom(tint, color, tint)
        .rounded_full()
        .font_weight(FontWeight::MEDIUM)
}

impl MainView {
    fn render_header(&self, layout: Layout, palette: &Theme, cx: &mut Context<Self>) -> Div {
        let lang = language(cx);
        let busy = self.loading || self.global_loading;
        let title = format!(
            "{} {}",
            i18n::month_name(lang, self.month.month, true),
            self.month.year
        );
        let previous = tr(cx, "help_shortcut_prev_month");
        let next = tr(cx, "help_shortcut_next_month");
        let navigator = div()
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .child(
                icon_button(
                    "month-previous",
                    icon(IconName::ChevronLeft),
                    previous.clone(),
                    !busy,
                    cx.listener(|this, _, window, cx| {
                        this.previous_month(&PreviousMonth, window, cx)
                    }),
                )
                .tooltip_with_action(previous, &PreviousMonth, Some(CONTEXT)),
            )
            .child(
                div()
                    .title()
                    .truncate()
                    .min_w(px(140.))
                    .text_center()
                    .child(title),
            )
            .child(
                icon_button(
                    "month-next",
                    icon(IconName::ChevronRight),
                    next.clone(),
                    !busy,
                    cx.listener(|this, _, window, cx| this.next_month(&NextMonth, window, cx)),
                )
                .tooltip_with_action(next, &NextMonth, Some(CONTEXT)),
            )
            .child(
                button(
                    "month-today",
                    if layout == Layout::Narrow {
                        SharedString::default()
                    } else {
                        tr(cx, "today")
                    },
                    ButtonKind::Outlined,
                    !busy,
                    cx.listener(|this, _, window, cx| {
                        this.current_month(&CurrentMonth, window, cx)
                    }),
                )
                .when(layout == Layout::Narrow, |button| {
                    button
                        .icon(icon(IconName::CalendarDays))
                        .accessibility_label(tr(cx, "today"))
                })
                .small()
                .ml_2()
                .tooltip_with_action(
                    tr(cx, "help_shortcut_today"),
                    &CurrentMonth,
                    Some(CONTEXT),
                ),
            )
            .child(self.render_view_toggle(cx))
            .when(layout == Layout::Wide, |row| {
                row.child(self.render_today(palette, cx).ml_3())
            });
        let compact = layout != Layout::Wide;
        let absences = Button::new("absences")
            .icon(icon(IconName::TreePalm))
            .ghost()
            .when(compact, |button| {
                let label = tr(cx, "absences");
                button.tooltip(label.clone()).accessibility_label(label)
            })
            .when(!compact, |button| button.label(tr(cx, "absences")))
            .on_click(cx.listener(|this, _, window, cx| this.open_absences(window, cx)));
        let help = Button::new("help")
            .icon(icon(IconName::CircleQuestionMark))
            .ghost()
            .tooltip(tr(cx, "help"))
            .accessibility_label(tr(cx, "help"))
            .on_click(cx.listener(|this, _, window, cx| this.open_help(window, cx)));
        let settings = Button::new("settings")
            .icon(icon(IconName::Settings))
            .ghost()
            .tooltip(tr(cx, "settings"))
            .accessibility_label(tr(cx, "settings"))
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_3()
            .relative()
            .h(px(56.))
            .px_4()
            .border_b_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .when(self.wait_shown, |header| {
                header.child(wait_bar(palette, cx))
            })
            .child(navigator)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .children(self.render_update_button(palette, cx))
                    .child(absences)
                    .child(help)
                    .child(settings)
                    .children(self.render_user(layout, palette, cx)),
            )
    }

    fn render_view_toggle(&self, cx: &mut Context<Self>) -> Button {
        let (name, label, next) = match self.view_mode {
            ViewMode::Detailed => (IconName::CalendarRange, "month_view", ViewMode::Month),
            ViewMode::Month => (IconName::List, "detailed_view", ViewMode::Detailed),
        };
        icon_button(
            "view-toggle",
            icon(name),
            tr(cx, label),
            true,
            cx.listener(move |this, _, _, cx| {
                if this.days_panel.is_some() {
                    this.close_days_panel(cx);
                    this.form.update(cx, |form, cx| form.clear_range(cx));
                }
                this.view_mode = next;
                this.scroll_to_selected_week = next == ViewMode::Detailed;
                cx.notify();
            }),
        )
        .ml_1()
    }

    fn render_update_button(&self, palette: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let update = self.update.as_ref()?;
        let label = format!(
            "{} · {}",
            tr(cx, "update_available_title"),
            trf(
                cx,
                "update_version_format",
                &[update.version.clone().into()]
            )
        );
        let button = Button::new("update")
            .icon(icon(IconName::CircleArrowUp).text_color(palette.accent))
            .ghost()
            .tooltip(label.clone())
            .accessibility_label(label)
            .on_click(cx.listener(|this, _, _, cx| {
                this.dialog = Some(Dialog::Update);
                cx.notify();
            }));
        let dot = div()
            .absolute()
            .top(px(6.))
            .right(px(6.))
            .size(px(7.))
            .rounded_full()
            .border_1()
            .border_color(palette.surface)
            .bg(palette.accent);
        Some(div().relative().child(button).child(dot))
    }

    fn render_today(&self, palette: &Theme, cx: &App) -> Div {
        let lang = language(cx);
        let today = self.now.date();
        let date = format!(
            "{} {} {}",
            i18n::weekday_name(lang, today.weekday().to_monday_one_offset(), false),
            today.day(),
            i18n::month_name(lang, today.month(), false)
        );
        let clock = format!("{:02}:{:02}", self.now.hour(), self.now.minute());
        let week = trf(cx, "week_label", &[iso_week_number(today).into()]);
        div()
            .flex_none()
            .caption()
            .text_color(palette.text_muted)
            .child(format!("{date} · {clock} · {week}"))
    }

    fn render_user(
        &self,
        layout: Layout,
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let real = self.current_user.as_ref()?;
        let shown = self.impersonated.as_ref().unwrap_or(real);
        let name: SharedString = shown.display_name().into();
        let impersonating = self.impersonated.is_some();
        let avatar = div()
            .rounded_full()
            .when(impersonating, |ring| {
                ring.border_2().border_color(palette.highlight)
            })
            .child(Avatar::new().name(name.clone()).small());
        let identity = div().flex().items_center().gap_2().child(avatar).when(
            layout != Layout::Narrow,
            |row| {
                row.child(
                    div()
                        .body()
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .max_w(px(180.))
                        .child(name.clone()),
                )
            },
        );
        if !(real.admin && !self.all_users.is_empty()) {
            return Some(identity.ml_2().into_any_element());
        }
        let label = if impersonating {
            format!("{} {name}", tr(cx, "impersonate_acting_as"))
        } else {
            tr(cx, "switch_user").to_string()
        };
        let view = cx.entity().downgrade();
        let switcher = self
            .user_switcher
            .as_ref()
            .map(|(switcher, _)| switcher.clone());
        let focus = switcher
            .as_ref()
            .map(|switcher| switcher.read(cx).search_focus(cx));
        let trigger = Button::new("user")
            .ghost()
            .child(identity)
            .child(icon(IconName::ChevronDown).xsmall())
            .tooltip(label.clone())
            .accessibility_label(label);
        Some(
            Popover::new("user-switcher")
                .anchor(Anchor::TopRight)
                .open(switcher.is_some())
                .on_open_change(move |open, window, cx| {
                    let _ =
                        view.update(cx, |this, cx| this.toggle_user_switcher(*open, window, cx));
                })
                .when_some(focus, |popover, focus| popover.track_focus(&focus))
                .trigger(trigger)
                .content(move |_, _, _| match &switcher {
                    Some(switcher) => switcher.clone().into_any_element(),
                    None => div().into_any_element(),
                })
                .into_any_element(),
        )
    }

    fn toggle_user_switcher(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !open {
            self.user_switcher = None;
            cx.notify();
            return;
        }
        let Some(real) = self.current_user.as_ref() else {
            return;
        };
        let users: Vec<User> = self
            .all_users
            .iter()
            .filter(|user| user.id != real.id)
            .cloned()
            .collect();
        let chosen = self.impersonated.as_ref().map(|user| user.id);
        let switcher = cx.new(|cx| UserSwitcher::new(users, chosen, window, cx));
        window.focus(&switcher.read(cx).search_focus(cx), cx);
        let events = cx.subscribe(
            &switcher,
            |this: &mut Self, _, event: &SwitcherEvent, cx| {
                this.user_switcher = None;
                if let SwitcherEvent::Picked(user) = event {
                    this.leave(Leave::Impersonate(user.clone()), cx);
                }
                cx.notify();
            },
        );
        self.user_switcher = Some((switcher, events));
        cx.notify();
    }

    fn render_summary(&self, palette: &Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        if self.shows_stale_month() {
            return summary_skeleton();
        }
        let lang = language(cx);
        let progress = self.month_progress();
        let complete = progress.is_complete();
        let percentage = progress.percentage();
        let lift = baseline_lift(Div::display, Div::body, window);
        let tint = if complete {
            palette.success
        } else {
            palette.accent
        };
        let status = if complete {
            status_tag(palette.success, palette.success_soft)
                .child(tr(cx, "month_completed"))
                .into_any_element()
        } else {
            div()
                .caption()
                .font_weight(FontWeight::MEDIUM)
                .child(trf(cx, "completion_percentage", &[percentage.into()]))
                .into_any_element()
        };
        let mut details = vec![trf(
            cx,
            "working_days_count",
            &[(progress.working_days as usize).into()],
        )];
        if let Some(remaining) = progress.remaining_hours() {
            details.insert(
                0,
                trf(cx, "hours_remaining", &[remaining.format(lang).into()]),
            );
        }
        let details = details.join(" · ");
        div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_3()
            .px_5()
            .pt(COLUMN_TOP)
            .pb_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .justify_between()
                    .gap_x_4()
                    .gap_y_1()
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_2()
                            .child(div().display().text_color(tint).child(trf(
                                cx,
                                "hours_short",
                                &[self.total_hours().format(lang).into()],
                            )))
                            .child(div().body().pb(lift).text_color(palette.text_muted).child(
                                trf(
                                    cx,
                                    "hours_of_expected",
                                    &[progress.expected_hours.format(lang).into()],
                                ),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap_0p5()
                            .child(status)
                            .child(
                                div()
                                    .caption()
                                    .text_color(palette.text_muted)
                                    .child(details),
                            ),
                    ),
            )
            .child(
                Progress::new("month-progress")
                    .value(percentage)
                    .color(if complete {
                        palette.success
                    } else {
                        palette.accent
                    })
                    .h(px(6.))
                    .accessibility_label(tr(cx, "monthly_progress")),
            )
            .when(self.refresh_shown, |summary| {
                summary.opacity(REFRESHING_OPACITY)
            })
    }

    fn render_week_column(&self, palette: &Theme, cx: &mut Context<Self>) -> Div {
        let weeks = weekly_progress(
            &self.entries,
            self.month,
            &self.config.non_working_iso_days,
            self.daily(),
        );
        let today = today();
        let lang = language(cx);
        let stale = self.shows_stale_month();
        // The latest week on top.
        let cells = weeks.into_iter().rev().map(|week| {
            let current = self.month.contains(today) && week.week.contains(today);
            let selected = week.week.contains(self.selected_date);
            let start = week.week.start;
            let fill = if week.is_complete() {
                palette.success
            } else {
                palette.accent
            };
            let footer = if stale {
                Skeleton::new()
                    .h(px(10.))
                    .w(px(24.))
                    .rounded(RADIUS_SM)
                    .into_any_element()
            } else if week.is_non_worked {
                icon(IconName::TreePalm).xsmall().into_any_element()
            } else {
                div()
                    .child(format!("{} %", week.percentage as i32))
                    .into_any_element()
            };
            let bar = if stale {
                Skeleton::new()
                    .flex_1()
                    .min_h(px(12.))
                    .w(px(14.))
                    .rounded_full()
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h(px(12.))
                    .w(px(14.))
                    .flex()
                    .flex_col()
                    .justify_end()
                    .rounded_full()
                    .bg(palette.track)
                    .child(
                        div()
                            .w_full()
                            .h(relative(week.percentage.clamp(0., 100.) / 100.))
                            .rounded_full()
                            .bg(fill),
                    )
                    .into_any_element()
            };
            div()
                .id(SharedString::from(format!("week-{start}")))
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .py(WEEK_CELL_PADDING)
                .rounded(RADIUS_MD)
                .when(selected, |cell| cell.bg(palette.accent_soft))
                .cursor_pointer()
                .when(!selected, |cell| cell.hover(|cell| cell.bg(palette.muted)))
                .tooltip(tooltip(week_tooltip(&week, current, lang, cx)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_selected_date(start, cx);
                    cx.notify();
                }))
                .caption()
                .child(
                    div()
                        .relative()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if current {
                            palette.accent
                        } else if selected {
                            palette.on_accent_soft
                        } else {
                            palette.text
                        })
                        .when(current, |label| label.child(current_week_dot(palette)))
                        .child(trf(cx, "week_short", &[iso_week_number(start).into()])),
                )
                .child(bar)
                .child(div().text_color(palette.text_muted).child(footer))
        });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(60.))
            .gap_1()
            .px_1p5()
            .pt(COLUMN_TOP - WEEK_CELL_PADDING)
            .pb_1p5()
            .border_r_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .when(self.refresh_shown, |column| {
                column.opacity(REFRESHING_OPACITY)
            })
            .children(cells)
    }

    fn render_bulk_bar(&self, palette: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.selected_ids.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .gap_2()
                .mx_5()
                .mt_2()
                .pl_3()
                .pr_1()
                .py_1()
                .rounded(RADIUS_MD)
                .bg(palette.accent_soft)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .body()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.on_accent_soft)
                        .child(icon(IconName::ListChecks).small())
                        .child(trf(
                            cx,
                            "selection_count",
                            &[self.selected_ids.len().into()],
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            button(
                                "bulk-clear",
                                tr(cx, "clear_selection"),
                                ButtonKind::Text,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.selected_ids.clear();
                                    cx.notify();
                                }),
                            )
                            .small(),
                        )
                        .child(
                            button(
                                "bulk-edit",
                                tr(cx, "bulk_edit"),
                                ButtonKind::Outlined,
                                true,
                                cx.listener(|this, _, window, cx| this.open_bulk_edit(window, cx)),
                            )
                            .icon(icon(IconName::SquarePen))
                            .small(),
                        )
                        .child(
                            button(
                                "bulk-delete",
                                tr(cx, "bulk_delete"),
                                ButtonKind::Danger,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.dialog = Some(Dialog::BulkDelete);
                                    cx.notify();
                                }),
                            )
                            .icon(icon(IconName::Trash))
                            .small(),
                        ),
                ),
        )
    }

    fn render_list(&mut self, palette: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if self.shows_stale_month() && !self.global_loading {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_2()
                .px_5()
                .pt_4()
                .child(Skeleton::new().h(px(20.)).w(px(160.)).rounded(RADIUS_SM))
                .children((0..4).map(|_| Skeleton::new().h(px(56.)).w_full().rounded(RADIUS_MD)))
                .into_any_element();
        }
        if self.entries.is_empty() {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p_5()
                .child(
                    Empty::new().header(
                        EmptyHeader::new()
                            .media(EmptyMedia::new().child(icon(IconName::CalendarDays)))
                            .title(
                                EmptyTitle::new()
                                    .heading()
                                    .child(tr(cx, "empty_entries_title")),
                            )
                            .description(
                                EmptyDescription::new().child(tr(cx, "empty_entries_subtitle")),
                            ),
                    ),
                )
                .into_any_element();
        }
        let groups = group_by_day_descending(&self.entries);
        if std::mem::take(&mut self.scroll_to_selected_week)
            && let Some(anchors) =
                week_anchors(&groups, week_start(self.selected_date), self.selected_date)
        {
            self.list_scroll
                .scroll_to_item(anchors.selected_day_header.unwrap_or(anchors.last_item));
        }
        // One child per header and per entry: the week anchors scroll to these indexes.
        let mut children = Vec::new();
        for group in &groups {
            children.push(self.render_day_header(group, cx).into_any_element());
            let last = group.entries.len() - 1;
            for (index, entry) in group.entries.iter().enumerate() {
                let edges = (index == 0, index == last);
                children.push(
                    self.render_entry(entry, edges, palette, cx)
                        .into_any_element(),
                );
            }
        }
        let list = div()
            .id("entries")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .px_5()
            .pb_5()
            .flex()
            .flex_col()
            .children(children);
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .mt_2()
            .border_t_1()
            .border_color(palette.border)
            .when(self.refresh_shown, |wrapper| {
                wrapper.opacity(REFRESHING_OPACITY)
            })
            .child(list)
            .child(list_top_fade(palette))
            .into_any_element()
    }

    fn render_day_header(&self, group: &DayGroup, cx: &mut Context<Self>) -> Div {
        let lang = language(cx);
        let total = group.total();
        let daily = self.daily();
        let palette = theme(cx);
        let (tag, explanation) = if total == daily {
            (
                status_tag(palette.success, palette.success_soft),
                trf(cx, "perfect_hours", &[daily.format(lang).into()]),
            )
        } else if total < daily {
            (
                status_tag(palette.warning, palette.warning_soft),
                trf(
                    cx,
                    "missing_hours",
                    &[
                        (daily - total).format(lang).into(),
                        daily.format(lang).into(),
                    ],
                ),
            )
        } else {
            (
                status_tag(palette.danger, palette.danger_soft),
                trf(
                    cx,
                    "excess_hours",
                    &[
                        (total - daily).format(lang).into(),
                        daily.format(lang).into(),
                    ],
                ),
            )
        };
        let amount = format!(
            "{} / {}",
            total.format(lang),
            trf(cx, "hours_short", &[daily.format(lang).into()])
        );
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .pt(DAY_HEADER_TOP)
            .pb_2()
            .child(
                div()
                    .heading()
                    .truncate()
                    .child(i18n::format_day(lang, group.date)),
            )
            .child(
                div()
                    .id(SharedString::from(format!("day-status-{}", group.date)))
                    .flex_none()
                    .tooltip(tooltip(explanation))
                    .child(
                        tag.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .when(total == daily, |row| {
                                    row.child(icon(IconName::Check).xsmall())
                                })
                                .child(amount),
                        ),
                    ),
            )
    }

    fn render_entry(
        &self,
        entry: &TimeEntry,
        (first, last): (bool, bool),
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = entry.id.unwrap_or_default();
        let selected = self.form.read(cx).editing_id() == entry.id && entry.id.is_some();
        let checked = entry.id.is_some_and(|id| self.selected_ids.contains(&id));
        let deleting = self.deleting == entry.id && entry.id.is_some();
        let actions_shown = selected || (self.menu_entry == entry.id && entry.id.is_some());
        let comments = entry.comments.clone().unwrap_or_default();
        let issue = issue_label(entry, cx);
        let meta = entry_meta(
            entry,
            if selected {
                palette.on_accent_soft
            } else {
                palette.highlight
            },
        );
        let for_select = entry.clone();
        let for_delete = entry.clone();
        div()
            .id(("entry", id as usize))
            .group(ENTRY_ROW)
            .relative()
            .flex()
            .items_center()
            .gap_3()
            .pl_3()
            .pr_2()
            .py_2()
            .border_x_1()
            .border_b_1()
            .border_color(palette.border)
            .when(first, |row| row.border_t_1().rounded_t(RADIUS_LG))
            .when(last, |row| row.rounded_b(RADIUS_LG))
            .bg(if selected {
                palette.accent_soft
            } else {
                palette.card
            })
            .when(!selected, |row| row.hover(|row| row.bg(palette.surface)))
            .cursor_pointer()
            .when(deleting, |row| row.opacity(0.5))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.form.read(cx).editing_id() != for_select.id {
                    this.leave(Leave::Select(for_select.clone()), cx);
                }
            }))
            .when(selected, |row| {
                row.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_2()
                        .bottom_2()
                        .w(px(3.))
                        .rounded_r(px(2.))
                        .bg(palette.accent),
                )
            })
            .child(
                Checkbox::new(("check", id as usize))
                    .checked(checked)
                    .tab_stop(false)
                    .accessibility_label(issue.clone())
                    .on_click(cx.listener(move |this, _: &bool, _, cx| {
                        cx.stop_propagation();
                        if !this.selected_ids.remove(&id) {
                            this.selected_ids.insert(id);
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .w(px(64.))
                    .flex_none()
                    .flex()
                    .child(entry_hours_tag(entry, selected, palette, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .body()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(issue),
                    )
                    .child(
                        div()
                            .caption()
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(meta),
                    )
                    .when(!comments.is_empty(), |column| {
                        column.child(div().caption().truncate().child(comments))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .when(!actions_shown, |actions| {
                        actions
                            .opacity(0.)
                            .group_hover(ENTRY_ROW, |actions| actions.opacity(1.))
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.render_duplicate_button(entry, !deleting, palette, cx))
                    .child(icon_button(
                        ("delete", id as usize),
                        icon(IconName::Trash).text_color(palette.danger),
                        tr(cx, "delete_time_entry"),
                        !deleting,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.dialog = Some(Dialog::ConfirmDelete(for_delete.clone()));
                            cx.notify();
                        }),
                    )),
            )
    }

    fn render_duplicate_button(
        &self,
        entry: &TimeEntry,
        enabled: bool,
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = entry.id.unwrap_or_default();
        let label = tr(cx, "duplicate_time_entry");
        let view = cx.entity().downgrade();
        let menu_view = view.clone();
        let entry = entry.clone();
        Button::new(("duplicate", id as usize))
            .icon(icon(IconName::CopyPlus).text_color(palette.text_muted))
            .ghost()
            .small()
            .tab_stop(false)
            .tooltip(label.clone())
            .accessibility_label(label)
            .disabled(!enabled)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let act = |action: fn(&mut MainView, TimeEntry, &mut Context<MainView>)| {
                    let (view, entry) = (view.clone(), entry.clone());
                    move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = view.update(cx, |this, cx| action(this, entry.clone(), cx));
                    }
                };
                menu.item(
                    PopupMenuItem::new(tr(cx, "duplicate_same_day")).on_click(act(
                        |this, entry, cx| this.duplicate_entry(entry, DuplicateTarget::SameDay, cx),
                    )),
                )
                .item(
                    PopupMenuItem::new(tr(cx, "duplicate_next_day")).on_click(act(
                        |this, entry, cx| this.duplicate_entry(entry, DuplicateTarget::NextDay, cx),
                    )),
                )
                .item(
                    PopupMenuItem::new(tr(cx, "duplicate_range"))
                        .icon(icon(IconName::CalendarDays))
                        .on_click(act(|this, entry, cx| this.open_duplicate_range(entry, cx))),
                )
                .separator()
                .item(
                    PopupMenuItem::new(tr(cx, "duplicate_to_form"))
                        .icon(icon(IconName::SquarePen))
                        .on_click(act(|this, entry, cx| {
                            this.leave(Leave::CopyToForm(entry), cx)
                        })),
                )
            })
            .on_open_change(move |open, _, cx| {
                let _ = menu_view.update(cx, |this, cx| {
                    if *open {
                        this.menu_entry = Some(id);
                    } else if this.menu_entry == Some(id) {
                        this.menu_entry = None;
                    }
                    cx.notify();
                });
            })
    }

    fn open_duplicate_range(&mut self, entry: TimeEntry, cx: &mut Context<Self>) {
        let start = next_weekday(entry.date);
        let non_working = self.config.non_working_iso_days.clone();
        let from = cx.new(|cx| DatePicker::new(start, cx));
        let to = cx.new(|cx| DatePicker::new(start, cx));
        for (picker, label) in [(&from, "duplicate_range_from"), (&to, "duplicate_range_to")] {
            let label = tr(cx, label);
            picker.update(cx, |picker, _| picker.set_label(label));
            picker.update(cx, |picker, cx| {
                picker.set_non_working_days(non_working.clone(), cx)
            });
            self._subscriptions.push(cx.subscribe(
                picker,
                |_: &mut Self, picker, DatePicked(date), cx| {
                    picker.update(cx, |picker, cx| picker.set_date(*date, cx));
                    cx.notify();
                },
            ));
        }
        self.dialog = Some(Dialog::DuplicateRange { entry, from, to });
        cx.notify();
    }

    fn render_pane_switch(&self, palette: &Theme, cx: &mut Context<Self>) -> Div {
        let form_label = if self.form.read(cx).editing_id().is_some() {
            tr(cx, "edit_time_entry")
        } else {
            tr(cx, "add_time_entry")
        };
        let segment = |id: &'static str, name: IconName, label: SharedString, pane: Pane| {
            let shown = self.pane == pane;
            button(
                id,
                label,
                if shown {
                    ButtonKind::Tonal
                } else {
                    ButtonKind::Ghost
                },
                true,
                cx.listener(move |this, _, _, cx| {
                    this.pane = pane;
                    cx.notify();
                }),
            )
            .icon(icon(name))
            .small()
            .selected(shown)
        };
        div().flex().flex_none().px_5().pt_2().child(
            div()
                .flex()
                .gap_1()
                .p_0p5()
                .rounded(RADIUS_MD)
                .border_1()
                .border_color(palette.border)
                .child(segment(
                    "pane-list",
                    IconName::ListChecks,
                    tr(cx, "entries_pane"),
                    Pane::List,
                ))
                .child(segment(
                    "pane-form",
                    IconName::SquarePen,
                    form_label,
                    Pane::Form,
                )),
        )
    }

    fn dialog_shown(&self, cx: &App) -> bool {
        self.dialog.is_some()
            || self.pending_leave.is_some()
            || self.form.read(cx).has_pending_switch()
    }

    fn sync_dialog_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dialog_shown(cx) {
            if let Some(previous) = self.focus_before_dialog.take() {
                window.focus(&previous, cx);
            }
            return;
        }
        let focuses_itself = self
            .dialog
            .as_ref()
            .is_some_and(Dialog::handles_its_own_keys);
        if focuses_itself || self.dialog_focus.contains_focused(window, cx) {
            return;
        }
        if self.focus_before_dialog.is_none() {
            self.focus_before_dialog = window.focused(cx);
        }
        let target = match &self.dialog {
            Some(Dialog::Help(help)) => help.read(cx).search_focus(cx),
            _ => self.dialog_focus.clone(),
        };
        window.focus(&target, cx);
    }

    fn render_dialog(&self, palette: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.pending_leave.is_some() || self.form.read(cx).has_pending_switch() {
            return Some(self.render_discard_dialog(palette, cx));
        }
        let dialog = self.dialog.as_ref()?;
        Some(match dialog {
            Dialog::Error {
                message,
                details,
                show_details,
            } => {
                let toggle = if *show_details {
                    tr(cx, "hide_details")
                } else {
                    tr(cx, "show_details")
                };
                let shown = *show_details;
                modal(
                    "error-dialog",
                    520.,
                    palette,
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(dialog_title(tr(cx, "error_dialog_title")))
                        .child(div().body().child(message.clone()))
                        .when(shown, |column| {
                            column.child(
                                div()
                                    .id("error-details")
                                    .max_h(px(240.))
                                    .overflow_y_scroll()
                                    .p_2()
                                    .rounded(px(6.))
                                    .bg(palette.muted)
                                    .caption()
                                    .child(details.clone()),
                            )
                        })
                        .child(dialog_actions([
                            button(
                                "error-toggle",
                                toggle,
                                ButtonKind::Text,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(Dialog::Error { show_details, .. }) =
                                        &mut this.dialog
                                    {
                                        *show_details = !*show_details;
                                    }
                                    cx.notify();
                                }),
                            )
                            .into_any_element(),
                            button(
                                "error-close",
                                tr(cx, "close"),
                                ButtonKind::Outlined,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    cx.notify();
                                }),
                            )
                            .into_any_element(),
                        ])),
                )
            }
            Dialog::ConfirmDelete(entry) => {
                let entry = entry.clone();
                self.confirm_dialog(
                    tr(cx, "confirm_delete_title"),
                    tr(cx, "confirm_delete_message"),
                    palette,
                    cx,
                    move |this, cx| this.delete_entry(entry.clone(), cx),
                )
            }
            Dialog::Help(help) => self.render_help(help.clone(), palette, cx),
            Dialog::BulkDelete => self.confirm_dialog(
                tr(cx, "bulk_delete_title"),
                trf(cx, "bulk_delete_message", &[self.selected_ids.len().into()]),
                palette,
                cx,
                |this, cx| this.bulk_delete(cx),
            ),
            Dialog::DuplicateRange { entry, from, to } => {
                let (start, end) = (from.read(cx).date(), to.read(cx).date());
                let count = count_working_days(start, end, &self.config.non_working_iso_days);
                let target = DuplicateTarget::Range {
                    from: start,
                    to: end,
                };
                let summary = duplicate_summary(count, palette, cx);
                let duplicated = duplicated_entry(entry, palette, cx);
                let entry = entry.clone();
                modal(
                    "duplicate-range",
                    480.,
                    palette,
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(dialog_title(tr(cx, "duplicate_range_title")))
                        .child(duplicated)
                        .child(div().flex().gap_4().child(from.clone()).child(to.clone()))
                        .child(summary)
                        .child(dialog_actions([
                            button(
                                "range-cancel",
                                tr(cx, "confirm_delete_no"),
                                ButtonKind::Outlined,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    cx.notify();
                                }),
                            )
                            .into_any_element(),
                            button(
                                "range-confirm",
                                tr(cx, "duplicate_range_confirm"),
                                ButtonKind::Filled,
                                count > 0,
                                cx.listener(move |this, _, _, cx| {
                                    this.dialog = None;
                                    this.duplicate_entry(entry.clone(), target.clone(), cx);
                                }),
                            )
                            .into_any_element(),
                        ])),
                )
            }
            Dialog::Update => self.render_update(self.update.as_ref()?, palette, cx),
            Dialog::EntryDetails(entry) => self.render_entry_details(entry, palette, cx),
            Dialog::DayDetails(date) => self.render_day_details(*date, palette, cx),
            Dialog::BulkEdit(dialog) => modal("bulk-edit-dialog", 600., palette, dialog.clone()),
            Dialog::Config(dialog) => modal("config-dialog", 560., palette, dialog.clone()),
            Dialog::Absences(dialog) => modal("absences-dialog", 960., palette, dialog.clone()),
        })
    }

    fn render_help(
        &self,
        help: Entity<HelpDialog>,
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        modal(
            "help-dialog",
            860.,
            palette,
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(help)
                .child(dialog_actions([button(
                    "help-close",
                    tr(cx, "close"),
                    ButtonKind::Outlined,
                    true,
                    cx.listener(|this, _, window, cx| this.close_dialog(&CloseDialog, window, cx)),
                )
                .into_any_element()])),
        )
    }

    fn render_update(
        &self,
        update: &UpdateInfo,
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(40.))
                    .rounded(RADIUS_MD)
                    .bg(palette.accent_soft)
                    .child(icon(IconName::Rocket).text_color(palette.on_accent_soft)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(dialog_title(tr(cx, "update_available_title")))
                    .child(div().body().text_color(palette.text_muted).child(trf(
                        cx,
                        "update_version_format",
                        &[update.version.clone().into()],
                    ))),
            );
        let notes = (!update.notes.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().heading().child(tr(cx, "update_release_notes")))
                .child(
                    div()
                        .id("update-notes")
                        .max_h(px(200.))
                        .overflow_y_scroll()
                        .p_3()
                        .rounded(RADIUS_SM)
                        .bg(palette.muted)
                        .body()
                        .text_color(palette.text_muted)
                        .child(
                            TextView::markdown("update-notes-text", update.notes.clone())
                                .style(TextViewStyle::default().heading_font_size(|_, body| body)),
                        ),
                )
        });
        let no_download = update.download_url.is_none().then(|| {
            div()
                .p_2()
                .rounded(RADIUS_SM)
                .bg(palette.danger_soft)
                .body()
                .text_color(palette.on_danger_soft)
                .child(tr(cx, "update_no_download_available"))
        });
        let page = update.release_page.clone();
        let mut actions = vec![
            button(
                "update-close",
                tr(cx, "close"),
                ButtonKind::Outlined,
                true,
                cx.listener(|this, _, _, cx| {
                    this.dialog = None;
                    cx.notify();
                }),
            )
            .into_any_element(),
            button(
                "update-page",
                tr(cx, "update_open_release_page"),
                ButtonKind::Outlined,
                true,
                move |_, _, cx| cx.open_url(&page),
            )
            .icon(icon(IconName::ExternalLink))
            .into_any_element(),
        ];
        if let Some(download) = update.download_url.clone() {
            actions.push(
                button(
                    "update-download",
                    tr(cx, "update_download_for_os"),
                    ButtonKind::Filled,
                    true,
                    move |_, _, cx| cx.open_url(&download),
                )
                .icon(icon(IconName::Download))
                .into_any_element(),
            );
        }
        modal(
            "update-dialog",
            600.,
            palette,
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(header)
                .child(div().h(px(1.)).bg(palette.border))
                .children(notes)
                .children(no_download)
                .child(dialog_actions(actions)),
        )
    }

    // The discard dialog must be answered.
    fn close_dialog(&mut self, _: &CloseDialog, _: &mut Window, cx: &mut Context<Self>) {
        let closes_itself = self
            .dialog
            .as_ref()
            .is_some_and(Dialog::handles_its_own_keys);
        if closes_itself || self.pending_leave.is_some() || self.form.read(cx).has_pending_switch()
        {
            return;
        }
        self.dialog = None;
        cx.notify();
    }

    fn confirm_dialog(
        &self,
        title: SharedString,
        message: SharedString,
        palette: &Theme,
        cx: &mut Context<Self>,
        on_confirm: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        modal(
            "confirm-dialog",
            440.,
            palette,
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(dialog_title(title))
                .child(div().body().child(message))
                .child(dialog_actions([
                    button(
                        "confirm-no",
                        tr(cx, "confirm_delete_no"),
                        ButtonKind::Outlined,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                    button(
                        "confirm-yes",
                        tr(cx, "confirm_delete_yes"),
                        ButtonKind::Danger,
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.dialog = None;
                            on_confirm(this, cx);
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                ])),
        )
    }

    fn render_discard_dialog(&self, palette: &Theme, cx: &mut Context<Self>) -> AnyElement {
        modal(
            "discard-dialog",
            440.,
            palette,
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(dialog_title(tr(cx, "discard_changes_title")))
                .child(div().body().child(tr(cx, "discard_changes_message")))
                .child(dialog_actions([
                    button(
                        "keep-editing",
                        tr(cx, "continue_editing"),
                        ButtonKind::Outlined,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.pending_leave = None;
                            this.form.update(cx, |form, cx| form.keep_editing(cx));
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                    button(
                        "discard",
                        tr(cx, "discard"),
                        ButtonKind::Danger,
                        true,
                        cx.listener(|this, _, _, cx| {
                            match this.pending_leave.take() {
                                Some(leave) => this.apply_leave(leave, cx),
                                None => this
                                    .form
                                    .update(cx, |form, cx| form.discard_and_continue(cx)),
                            }
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                ])),
        )
    }

    fn render_toasts(&self, palette: &Theme, cx: &App) -> Div {
        div()
            .absolute()
            .bottom(TOAST_BOTTOM)
            .left_0()
            .right_0()
            .px_4()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .children(
                self.write_progress
                    .as_ref()
                    .filter(|_| self.wait_shown)
                    .map(|progress| write_progress_toast(progress, palette, cx)),
            )
            .children(self.toasts.iter().map(|toast| {
                let id = ("toast", toast.id as usize);
                let alert = match toast.kind {
                    ToastKind::Success => Alert::success(id, toast.text.clone()),
                    ToastKind::Warning => Alert::warning(id, toast.text.clone()),
                    ToastKind::Error => Alert::error(id, toast.text.clone()),
                };
                div()
                    .max_w(px(520.))
                    .rounded(RADIUS_MD)
                    .bg(palette.raised)
                    .shadow_lg()
                    .child(alert)
            }))
    }

    fn render_overlays(
        &self,
        palette: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut overlays = Vec::new();
        if self.global_loading {
            overlays.push(
                div()
                    .id("global-loading")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui::black().opacity(if palette.dark { 0.6 } else { 0.35 }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_6()
                            .py_4()
                            .rounded(RADIUS_LG)
                            .border_1()
                            .border_color(palette.border)
                            .bg(palette.raised)
                            .shadow_lg()
                            .child(Spinner::new().color(palette.accent))
                            .child(div().body().child(tr(cx, "loading"))),
                    )
                    .into_any_element(),
            );
        }
        if let Some((celebration, _)) = &self.celebration {
            overlays.push(celebration.render(palette, window, cx));
        }
        overlays
    }

    fn render_form_panel(&self, layout: Layout, palette: &Theme) -> Div {
        div()
            .h_full()
            .min_h_0()
            .bg(palette.surface)
            .map(|panel| match layout.form_width() {
                Some(width) => panel
                    .flex_none()
                    .w(width)
                    .border_l_1()
                    .border_color(palette.border),
                None => panel
                    .flex_1()
                    .min_w_0()
                    .border_t_1()
                    .mt_2()
                    .border_color(palette.border),
            })
            .child(self.form.clone())
    }

    fn render_body(
        &mut self,
        layout: Layout,
        palette: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.view_mode == ViewMode::Month {
            let panel = self
                .days_panel
                .is_some()
                .then(|| self.render_form_panel(layout, palette));
            if layout == Layout::Narrow
                && let Some(panel) = panel
            {
                return div().flex().flex_1().min_h_0().child(panel);
            }
            return div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(self.render_summary(palette, window, cx))
                        .child(self.render_month_grid(palette, cx)),
                )
                .children(panel);
        }
        // A narrow window keeps the form's width for its fields.
        let weeks = (layout != Layout::Narrow || self.pane == Pane::List)
            .then(|| self.render_week_column(palette, cx));
        let summary = self.render_summary(palette, window, cx).into_any_element();
        let bulk = self
            .render_bulk_bar(palette, cx)
            .map(|bar| bar.into_any_element());
        if layout == Layout::Narrow {
            let pane = match self.pane {
                Pane::List => self.render_list(palette, cx),
                Pane::Form => self.render_form_panel(layout, palette).into_any_element(),
            };
            return div().flex().flex_1().min_h_0().children(weeks).child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(summary)
                    .child(self.render_pane_switch(palette, cx))
                    .children(bulk.filter(|_| self.pane == Pane::List))
                    .child(pane),
            );
        }
        let list = self.render_list(palette, cx);
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .children(weeks)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(summary)
                    .children(bulk)
                    .child(list),
            )
            .child(self.render_form_panel(layout, palette))
    }
}

fn issue_label(entry: &TimeEntry, cx: &App) -> SharedString {
    trf(
        cx,
        "issue_item_format",
        &[entry.issue.id.into(), entry.issue.subject.clone().into()],
    )
}

fn entry_hours_tag(entry: &TimeEntry, selected: bool, palette: &Theme, cx: &App) -> Tag {
    let hours = entry.hours.format(language(cx));
    hours_tag(palette, selected).child(trf(cx, "hours_short", &[hours.into()]))
}

fn duplicated_entry(entry: &TimeEntry, palette: &Theme, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .child(entry_hours_tag(entry, false, palette, cx))
        .child(
            div()
                .body()
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .child(issue_label(entry, cx)),
        )
}

fn duplicate_summary(count: i32, palette: &Theme, cx: &App) -> Div {
    let (text, color) = match count {
        0 => (tr(cx, "duplicate_range_no_working_days"), palette.danger),
        1 => (tr(cx, "duplicate_range_summary_one"), palette.text_muted),
        _ => (
            trf(cx, "duplicate_range_summary", &[count.into()]),
            palette.text_muted,
        ),
    };
    div().body().text_color(color).child(text)
}

// Exactly the first day header's top padding: at rest it covers nothing, so it only shows once the list scrolls.
fn list_top_fade(palette: &Theme) -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(DAY_HEADER_TOP)
        .bg(linear_gradient(
            180.,
            linear_color_stop(palette.background, 0.),
            linear_color_stop(palette.background.opacity(0.), 1.),
        ))
}

// Out of the label's flow, so the current week's label stays centred like the others.
fn current_week_dot(palette: &Theme) -> Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .right_full()
        .mr_1()
        .flex()
        .items_center()
        .child(div().size(px(5.)).rounded_full().bg(palette.accent))
}

fn week_tooltip(
    week: &WeeklyProgress,
    current: bool,
    lang: crate::domain::Language,
    cx: &App,
) -> String {
    let iso_week = iso_week_number(week.week.start);
    let mut lines = vec![
        trf(
            cx,
            "week_tooltip_dates",
            &[
                iso_week.into(),
                i18n::format_short(lang, week.week.start).into(),
                i18n::format_short(lang, week.week.end).into(),
            ],
        )
        .to_string(),
        trf(
            cx,
            "week_tooltip_hours",
            &[
                week.actual_hours.format(lang).into(),
                week.expected_hours.format(lang).into(),
            ],
        )
        .to_string(),
    ];
    if current {
        lines.push(tr(cx, "week_tooltip_current").to_string());
    }
    if week.is_non_worked {
        lines.push(tr(cx, "week_tooltip_non_worked").to_string());
    }
    lines.join("\n")
}

impl Focusable for MainView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_dialog_focus(window, cx);
        let palette = theme(cx);
        let layout = Layout::of(window);
        self.update_waits(cx);
        let body = self.render_body(layout, &palette, window, cx);
        let dialog = self.render_dialog(&palette, cx).map(|dialog| {
            div()
                .absolute()
                .inset_0()
                .key_context(DIALOG_CONTEXT)
                .on_action(cx.listener(Self::close_dialog))
                .focus_trap("dialog", &self.dialog_focus)
                .child(dialog)
        });
        let overlays = self.render_overlays(&palette, window, cx);
        div()
            .id("main")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::previous_month))
            .on_action(cx.listener(Self::next_month))
            .on_action(cx.listener(Self::current_month))
            .on_action(cx.listener(|_, _: &super::FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &super::FocusPrevious, window, cx| window.focus_prev(cx)))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.background)
            .text_color(palette.text)
            .child(self.render_header(layout, &palette, cx))
            .child(body)
            .children(overlays)
            .children(dialog)
            .child(self.render_toasts(&palette, cx))
    }
}

mod month_grid;

#[cfg(test)]
mod journey_tests;

// Under the top bar: anything the app waits for, once past the delay that keeps quick answers from flashing it.
fn wait_bar(palette: &Theme, cx: &App) -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(2.))
        .child(
            Progress::new("wait-bar")
                .loading(true)
                .color(palette.accent)
                .with_size(gpui_kit::component::Size::Size(px(2.)))
                .rounded_none()
                .accessibility_label(tr(cx, "loading")),
        )
}

fn summary_skeleton() -> Div {
    div()
        .flex()
        .flex_none()
        .flex_col()
        .gap_3()
        .px_5()
        .pt(COLUMN_TOP)
        .pb_2()
        .child(
            div()
                .flex()
                .items_end()
                .justify_between()
                .gap_4()
                .child(Skeleton::new().h(px(36.)).w(px(180.)).rounded(RADIUS_SM))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap_1p5()
                        .child(Skeleton::new().h(px(14.)).w(px(100.)).rounded(RADIUS_SM))
                        .child(Skeleton::new().h(px(12.)).w(px(220.)).rounded(RADIUS_SM)),
                ),
        )
        .child(Skeleton::new().h(px(6.)).w_full().rounded_full())
}

fn write_progress_toast(progress: &WriteProgress, palette: &Theme, cx: &App) -> Div {
    let done = progress.done.load(Ordering::Relaxed).min(progress.total);
    div()
        .flex()
        .items_center()
        .gap_3()
        .w(px(340.))
        .px_4()
        .py_3()
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(palette.border)
        .bg(palette.raised)
        .shadow_lg()
        .child(Spinner::new().small().color(palette.accent))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(div().body().child(trf(
                    cx,
                    "writing_entries",
                    &[done.into(), progress.total.into()],
                )))
                .child(
                    Progress::new("write-progress")
                        .value(done as f32 * 100. / progress.total as f32)
                        .color(palette.accent)
                        .h(px(4.)),
                ),
        )
}

fn write_all<T: Sync>(
    items: &[T],
    write: impl Fn(&T) -> Result<TimeEntry, ApiError> + Sync,
) -> (Vec<TimeEntry>, Option<ApiError>) {
    let outcomes: Vec<Result<TimeEntry, ApiError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .iter()
            .map(|item| scope.spawn(|| write(item)))
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("write panicked"))
            .collect()
    });
    let (written, failures): (Vec<_>, Vec<_>) = outcomes.into_iter().partition(Result::is_ok);
    (
        written.into_iter().flatten().collect(),
        failures.into_iter().find_map(Result::err),
    )
}
