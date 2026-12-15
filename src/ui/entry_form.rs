//! The right-hand pane: creates or edits one time entry.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    SharedString, Subscription, Task, Window, actions, div, prelude::*, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{
    IndentInline, InputEvent, InputState, OutdentInline, Textarea, TextareaState,
};
use gpui_kit::component::{Icon, Sizable as _};
use jiff::civil::Date;

use super::date_picker::{DatePicked, DatePicker};
use super::kit::{
    ChoiceField, ChoiceLook, choice_field, choice_placeholder, comment_counter, hours_error_text,
    text_input,
};
use super::theme::{COLUMN_TOP, RADIUS_MD, Theme, Typography as _, language, theme, tr, trf};
use super::widgets::{ButtonKind, button, field_label, hint, icon_button, labelled_field};
use crate::domain::calendar::{IsoDay, YearMonth, iso_day, today};
use crate::domain::day_copy::{DayCopy, plan_day_copy};
use crate::domain::entries::{hours_on, range_entries, range_entry_dates};
use crate::domain::form::{
    DayView, Draft, HoursHint, accepts_comment_input, accepts_hours_input, comment_length,
    entry_to_show,
};
use crate::domain::work_hours::hours_kept;
use crate::domain::{Activity, Hours, Issue, Project, TimeEntry};
use crate::i18n;
use crate::redmine::RedmineClient;

actions!(entry_form, [Save, Cancel]);

pub(super) const CONTEXT: &str = "EntryForm";
const COMMENT_MIN_ROWS: usize = 5;
const COMMENT_MAX_ROWS: usize = 10;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(super::secondary("s"), Save, Some(CONTEXT)),
        KeyBinding::new("escape", Cancel, Some(CONTEXT)),
    ]);
}

pub enum FormEvent {
    Save(TimeEntry),
    /// The entry typed for a range, one per day.
    SaveRange(Vec<TimeEntry>),
    Cancelled,
    MonthRequested(YearMonth),
    CopyDay(DayCopy),
    Error(SharedString),
}

/// What the form does once the user agrees to drop its edits.
#[derive(Clone, Debug)]
enum Switch {
    ShowDay(Date),
    AwaitDay(Date, Option<i32>),
    Position(usize),
    Cancel,
}

pub struct EntryForm {
    client: Arc<RedmineClient>,
    focus_handle: FocusHandle,
    draft: Draft,
    /// The last day of a range starting at the draft's date: the entry goes to each of its days.
    range_end: Option<Date>,
    initial_date: Date,
    date_touched: bool,
    awaited_day: Option<(Date, Option<i32>)>,
    pending_switch: Option<Switch>,
    pending_copy: Option<TimeEntry>,
    projects: Vec<Project>,
    projects_failed: bool,
    activities: Vec<Activity>,
    activities_project_id: Option<i32>,
    issues: Vec<Issue>,
    loading: bool,
    loading_issues: bool,
    saving: bool,
    logged: Vec<TimeEntry>,
    loaded_month: Option<YearMonth>,
    daily: Hours,
    non_working: Vec<IsoDay>,
    absence_issue_ids: Vec<i32>,
    global_loading: bool,
    copying_day: bool,
    reveal_missing: bool,
    focus_date: bool,
    date_picker: Entity<DatePicker>,
    project_choice: ChoiceField<Project>,
    issue_choice: ChoiceField<Issue>,
    activity_choice: ChoiceField<Activity>,
    hours_input: Entity<InputState>,
    comments_input: Entity<TextareaState>,
    // The draft texts last put in the inputs; `None` puts the draft back at the next render.
    shown_hours: Option<String>,
    shown_comments: Option<String>,
    pushing_text: Rc<Cell<bool>>,
    projects_task: Option<Task<()>>,
    lists_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FormEvent> for EntryForm {}

impl EntryForm {
    pub fn new(
        client: Arc<RedmineClient>,
        daily: Hours,
        non_working: Vec<IsoDay>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> EntryForm {
        let initial_date = today();
        let date_picker = cx.new(|cx| {
            let mut picker = DatePicker::new(initial_date, cx);
            picker.set_non_working_days(non_working.clone(), cx);
            picker
        });
        let project_choice = ChoiceField::new(window, cx, Self::choose_project);
        let issue_choice = ChoiceField::new(window, cx, |this: &mut Self, issue, cx| {
            this.draft.issue = Some(issue);
            this.sync_widgets(cx);
        });
        let activity_choice = ChoiceField::new(window, cx, |this: &mut Self, activity, cx| {
            this.draft.activity = Some(activity);
            this.sync_widgets(cx);
        });
        // The input checks the text it is given too: an entry read from Redmine may hold more than typing allows.
        let pushing_text = Rc::new(Cell::new(false));
        let pushing = pushing_text.clone();
        let hours_input = cx.new(|cx| {
            InputState::new(window, cx)
                .validate(move |text, _| pushing.get() || accepts_hours_input(text))
        });
        let comments_input = cx
            .new(|cx| TextareaState::new(window, cx).auto_grow(COMMENT_MIN_ROWS, COMMENT_MAX_ROWS));
        let subscriptions = vec![
            cx.subscribe(&date_picker, |this: &mut Self, _, DatePicked(day), cx| {
                this.select_day(*day, cx)
            }),
            cx.subscribe(
                &hours_input,
                |this: &mut Self, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.draft.hours = input.read(cx).text().to_string();
                        this.shown_hours = Some(this.draft.hours.clone());
                        this.sync_widgets(cx);
                    }
                },
            ),
            cx.subscribe(
                &comments_input,
                |this: &mut Self, input, event: &InputEvent, cx| {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    let typed = input.read(cx).text().to_string();
                    // A change past the limit is refused; a longer comment read from Redmine
                    // may still be shortened. The next render puts the draft back in the input.
                    if !accepts_comment_input(&typed)
                        && comment_length(&typed) > comment_length(&this.draft.comments)
                    {
                        this.shown_comments = None;
                        cx.notify();
                        return;
                    }
                    this.draft.comments = typed.clone();
                    this.shown_comments = Some(typed);
                    this.sync_widgets(cx);
                },
            ),
        ];
        let mut form = EntryForm {
            client,
            focus_handle: cx.focus_handle(),
            draft: Draft::new(initial_date),
            range_end: None,
            initial_date,
            date_touched: false,
            awaited_day: None,
            pending_switch: None,
            pending_copy: None,
            projects: Vec::new(),
            projects_failed: false,
            activities: Vec::new(),
            activities_project_id: None,
            issues: Vec::new(),
            loading: false,
            loading_issues: false,
            saving: false,
            logged: Vec::new(),
            loaded_month: None,
            daily,
            non_working,
            absence_issue_ids: Vec::new(),
            global_loading: false,
            copying_day: false,
            reveal_missing: false,
            focus_date: true,
            date_picker,
            project_choice,
            issue_choice,
            activity_choice,
            hours_input,
            comments_input,
            shown_hours: None,
            shown_comments: None,
            pushing_text,
            projects_task: None,
            lists_task: None,
            _subscriptions: subscriptions,
        };
        form.reload_projects(cx);
        form
    }

    #[cfg(test)]
    pub fn draft(&self) -> &Draft {
        &self.draft
    }

    #[cfg(test)]
    pub fn absence_issue_ids(&self) -> Vec<i32> {
        self.absence_issue_ids.clone()
    }

    #[cfg(test)]
    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn editing_id(&self) -> Option<i32> {
        self.draft.editing.as_ref().and_then(|entry| entry.id)
    }

    pub fn is_editing(&self) -> bool {
        self.draft.editing.is_some()
    }

    pub fn has_changes(&self) -> bool {
        self.draft.has_changes()
    }

    pub fn has_pending_switch(&self) -> bool {
        self.pending_switch.is_some()
    }

    pub fn set_settings(&mut self, daily: Hours, non_working: Vec<IsoDay>, cx: &mut Context<Self>) {
        self.daily = daily;
        self.non_working = non_working.clone();
        self.date_picker.update(cx, |picker, cx| {
            picker.set_non_working_days(non_working, cx)
        });
        self.sync_widgets(cx);
    }

    pub fn set_absence_issue_ids(&mut self, ids: Vec<i32>, cx: &mut Context<Self>) {
        self.absence_issue_ids = ids;
        cx.notify();
    }

    pub fn set_busy(&mut self, global_loading: bool, copying_day: bool, cx: &mut Context<Self>) {
        self.global_loading = global_loading;
        self.copying_day = copying_day;
        self.sync_widgets(cx);
    }

    /// The entries the list shows; `loaded_month` is `None` while they belong to nobody the form shows.
    pub fn set_logged(
        &mut self,
        logged: Vec<TimeEntry>,
        loaded_month: Option<YearMonth>,
        cx: &mut Context<Self>,
    ) {
        self.logged = logged;
        self.loaded_month = loaded_month;
        if let Some((day, preferred)) = self.awaited_day
            && loaded_month == Some(YearMonth::of(day))
        {
            self.awaited_day = None;
            // Anything typed while the month loaded wins over the day's existing entries.
            if self.draft.date == day && !self.is_editing() && !self.draft.is_filled_new_entry() {
                self.show_day(day, preferred, cx);
            }
        }
        self.sync_widgets(cx);
    }

    /// The day a new entry starts on, unless the user picked another one.
    pub fn set_initial_date(&mut self, date: Date, cx: &mut Context<Self>) {
        self.initial_date = date;
        if !self.is_editing() && !self.date_touched {
            self.set_date(date, cx);
        }
    }

    /// After a save, a cancel or a month change: a new entry follows the initial date again, and the date
    /// field takes the focus.
    pub fn follow_initial_date(&mut self, cx: &mut Context<Self>) {
        self.date_touched = false;
        if !self.is_editing() {
            self.set_date(self.initial_date, cx);
        }
        self.focus_date = true;
        cx.notify();
    }

    /// A new entry for every day of `from..=to`; what was typed for a new entry stays.
    pub fn set_range(&mut self, from: Date, to: Date, cx: &mut Context<Self>) {
        self.open_new_entry(from, cx);
        self.range_end = (to > from).then_some(to);
        // A range shows no date picker to focus.
        if self.range_end.is_some() {
            self.focus_date = false;
        }
        self.sync_widgets(cx);
    }

    pub fn clear_range(&mut self, cx: &mut Context<Self>) {
        self.range_end = None;
        self.sync_widgets(cx);
    }

    fn range_dates(&self) -> Option<Vec<Date>> {
        let to = self.range_end?;
        Some(range_entry_dates(
            self.draft.date,
            to,
            &self.logged,
            &self.non_working,
            self.daily,
        ))
    }

    /// Opens `entry`, or a new entry on `carried` (else the initial date) when `None`.
    pub fn open_entry(
        &mut self,
        entry: Option<&TimeEntry>,
        carried: Option<Date>,
        cx: &mut Context<Self>,
    ) {
        self.draft = match entry {
            Some(entry) => Draft::editing(entry),
            None => Draft::new(carried.unwrap_or(self.initial_date)),
        };
        self.date_touched = entry.is_none() && carried.is_some();
        self.range_end = None;
        self.pending_copy = None;
        self.reveal_missing = false;
        self.date_picker
            .update(cx, |picker, cx| picker.set_date(self.draft.date, cx));
        match entry {
            Some(entry) => self.restore_project(entry, cx),
            None => {
                self.clear_project_lists();
                self.lists_task = None;
                self.loading_issues = false;
            }
        }
        self.focus_date = true;
        self.sync_widgets(cx);
    }

    fn choose_project(&mut self, project: Project, cx: &mut Context<Self>) {
        let id = project.id;
        self.draft.project = Some(project);
        self.draft.issue = None;
        self.load_project_lists(id, cx);
        self.sync_widgets(cx);
    }

    /// Selects the project of `entry` once projects are known, which loads its activities and issues.
    fn restore_project(&mut self, entry: &TimeEntry, cx: &mut Context<Self>) {
        if self.projects.is_empty() {
            return;
        }
        let project = self
            .projects
            .iter()
            .find(|p| p.id == entry.project.id)
            .cloned()
            .unwrap_or(entry.project.clone());
        self.draft.project = Some(project.clone());
        self.draft.issue = Some(entry.issue.clone());
        self.load_project_lists(project.id, cx);
    }

    /// Fills the new-entry form from a list entry, once projects are known.
    pub fn copy_from(&mut self, source: TimeEntry, cx: &mut Context<Self>) {
        if self.is_editing() {
            return;
        }
        if self.projects.is_empty() {
            // Only a read in progress is waited for: a retry could land long after, over what was typed since.
            if !self.projects_failed {
                self.pending_copy = Some(source);
            }
            return;
        }
        let project = self
            .projects
            .iter()
            .find(|p| p.id == source.project.id)
            .cloned()
            .unwrap_or(source.project.clone());
        self.draft
            .copy_of(&source, project.clone(), source.activity.clone());
        self.load_project_lists(project.id, cx);
        self.sync_widgets(cx);
    }

    pub fn reload_projects(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        let client = self.client.clone();
        // Every project is listed at once; those without open issues drop out once all open issues are read.
        self.projects_task = Some(cx.spawn(async move |this, cx| {
            let lister = client.clone();
            let listed = cx
                .background_spawn(async move { lister.projects_with_activities() })
                .await
                .ok();
            let found = listed.is_some();
            let _ = this.update(cx, |this, cx| this.projects_loaded(listed, cx));
            if !found {
                return;
            }
            let open = cx
                .background_spawn(async move { client.projects_with_open_issues() })
                .await;
            if let Ok(open) = open {
                let _ = this.update(cx, |this, cx| {
                    this.projects = open;
                    cx.notify();
                });
            }
        }));
        self.sync_widgets(cx);
    }

    pub fn reload_projects_if_failed(&mut self, cx: &mut Context<Self>) {
        if self.projects_failed {
            self.reload_projects(cx);
        }
    }

    fn projects_loaded(&mut self, projects: Option<Vec<Project>>, cx: &mut Context<Self>) {
        self.loading = false;
        self.projects_failed = projects.is_none();
        let Some(projects) = projects else {
            self.pending_copy = None;
            cx.emit(FormEvent::Error(tr(cx, "error_loading_projects")));
            self.sync_widgets(cx);
            return;
        };
        self.projects = projects;
        match (self.draft.editing.clone(), self.pending_copy.take()) {
            (Some(entry), _) => self.restore_project(&entry, cx),
            (None, Some(source)) => self.copy_from(source, cx),
            (None, None) => {}
        }
        self.sync_widgets(cx);
    }

    fn load_project_lists(&mut self, project_id: i32, cx: &mut Context<Self>) {
        if self.activities_project_id != Some(project_id) {
            self.clear_project_lists();
        }
        self.loading_issues = true;
        let client = self.client.clone();
        self.lists_task = Some(cx.spawn(async move |this, cx| {
            let lists = cx
                .background_spawn(async move { client.project_lists(project_id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.project_lists_loaded(project_id, lists.ok(), cx)
            });
        }));
        self.sync_widgets(cx);
    }

    fn clear_project_lists(&mut self) {
        self.issues.clear();
        self.activities.clear();
        self.activities_project_id = None;
    }

    fn project_lists_loaded(
        &mut self,
        project_id: i32,
        lists: Option<(Vec<Activity>, Vec<Issue>)>,
        cx: &mut Context<Self>,
    ) {
        self.loading_issues = false;
        self.activities_project_id = Some(project_id);
        let (activities, issues) = lists.unwrap_or_else(|| {
            cx.emit(FormEvent::Error(tr(cx, "error_loading_issues_activities")));
            (Vec::new(), Vec::new())
        });
        self.activities = activities;
        self.issues = issues;
        let wanted = self.draft.activity.as_ref().map(|activity| activity.id);
        self.draft.activity =
            wanted.and_then(|id| self.activities.iter().find(|a| a.id == id).cloned());
        self.sync_widgets(cx);
    }

    fn set_date(&mut self, date: Date, cx: &mut Context<Self>) {
        if date != self.draft.date {
            self.reveal_missing = false;
        }
        self.draft.date = date;
        self.date_picker
            .update(cx, |picker, cx| picker.set_date(date, cx));
        self.sync_widgets(cx);
    }

    // A range is checked day by day when saved: the form only checks the hours against a whole day.
    fn day_view(&self) -> DayView {
        let logged: &[TimeEntry] = if self.range_end.is_some() {
            &[]
        } else {
            &self.logged
        };
        DayView::new(&self.draft, logged, self.loaded_month, self.daily)
    }

    fn open_new_entry(&mut self, day: Date, cx: &mut Context<Self>) {
        if self.is_editing() {
            self.open_entry(None, Some(day), cx);
        } else {
            self.date_touched = true;
            self.set_date(day, cx);
        }
    }

    fn show_day(&mut self, day: Date, preferred_issue_id: Option<i32>, cx: &mut Context<Self>) {
        match entry_to_show(&self.logged, day, preferred_issue_id) {
            Some(entry) => self.open_entry(Some(&entry), None, cx),
            None => self.open_new_entry(day, cx),
        }
    }

    fn select_day(&mut self, day: Date, cx: &mut Context<Self>) {
        if day == self.draft.date {
            return;
        }
        let month = YearMonth::of(day);
        if self.draft.is_filled_new_entry() {
            // A new entry being filled in moves to that day; the navigator lists the day's entries.
            self.open_new_entry(day, cx);
            if Some(month) != self.loaded_month {
                cx.emit(FormEvent::MonthRequested(month));
            }
        } else if Some(month) == self.loaded_month {
            self.switch_form(self.is_editing(), Switch::ShowDay(day), cx);
        } else {
            let preferred = self.draft.issue.as_ref().map(|issue| issue.id);
            self.switch_form(self.is_editing(), Switch::AwaitDay(day, preferred), cx);
        }
    }

    fn switch_form(&mut self, replaces_form: bool, switch: Switch, cx: &mut Context<Self>) {
        if replaces_form && self.has_changes() {
            self.pending_switch = Some(switch);
            cx.notify();
        } else {
            self.run_switch(switch, cx);
        }
    }

    fn run_switch(&mut self, switch: Switch, cx: &mut Context<Self>) {
        match switch {
            Switch::ShowDay(day) => {
                let preferred = self.draft.issue.as_ref().map(|issue| issue.id);
                self.show_day(day, preferred, cx)
            }
            Switch::AwaitDay(day, preferred) => {
                self.awaited_day = Some((day, preferred));
                self.open_new_entry(day, cx);
                cx.emit(FormEvent::MonthRequested(YearMonth::of(day)));
            }
            Switch::Position(position) => {
                let day = self.draft.date;
                match self.day_view().entries.get(position).cloned() {
                    Some(entry) => self.open_entry(Some(&entry), None, cx),
                    None => self.open_new_entry(day, cx),
                }
            }
            Switch::Cancel => {
                self.reset_and_cancel(cx);
                cx.emit(FormEvent::Cancelled);
            }
        }
    }

    pub fn discard_and_continue(&mut self, cx: &mut Context<Self>) {
        if let Some(switch) = self.pending_switch.take() {
            self.run_switch(switch, cx);
        }
    }

    pub fn keep_editing(&mut self, cx: &mut Context<Self>) {
        self.pending_switch = None;
        cx.notify();
    }

    fn reset_and_cancel(&mut self, cx: &mut Context<Self>) {
        if self.is_editing() {
            self.open_entry(None, None, cx);
            self.follow_initial_date(cx);
            return;
        }
        // Clearing a new entry empties its fields and keeps the day it is on.
        let (day, touched) = (self.draft.date, self.date_touched);
        self.open_entry(None, Some(day), cx);
        self.date_touched = touched;
    }

    pub fn is_waiting(&self) -> bool {
        self.loading || self.loading_issues || self.saving
    }

    // Says why Add or Update waits, when what blocks it is not the form's own content.
    fn waiting_reason(&self, cx: &App) -> Option<SharedString> {
        let key = if self.global_loading || self.saving {
            return None;
        } else if self.loading {
            "waiting_projects"
        } else if self.loading_issues {
            "waiting_issues"
        } else if self.copying_day {
            "waiting_day_copy"
        } else {
            return None;
        };
        Some(tr(cx, key))
    }

    fn controls_enabled(&self) -> bool {
        !self.saving && !self.global_loading
    }

    fn can_submit(&self) -> bool {
        self.controls_enabled()
            && !self.loading
            && self.range_dates().is_none_or(|dates| !dates.is_empty())
            && !self.copying_day
            && !self.loading_issues
            && self.draft.has_room(&self.day_view())
    }

    fn can_save(&self) -> bool {
        self.draft.is_complete(&self.day_view(), self.daily) && self.can_submit()
    }

    fn flags_missing(&self) -> bool {
        (self.reveal_missing || self.draft.shows_missing_fields()) && !self.loading
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        if !self.can_submit() {
            return;
        }
        if !self.can_save() {
            self.reveal_missing = true;
            cx.notify();
            return;
        }
        let Some(entry) = self.draft.to_entry() else {
            return;
        };
        self.saving = true;
        self.sync_widgets(cx);
        match self.range_dates() {
            Some(dates) => cx.emit(FormEvent::SaveRange(range_entries(
                &entry,
                &dates,
                &self.logged,
                self.daily,
            ))),
            None => cx.emit(FormEvent::Save(entry)),
        }
    }

    /// Ends a save started with [`FormEvent::Save`]; on success the caller opens what the form shows next.
    pub fn save_finished(&mut self, cx: &mut Context<Self>) {
        self.saving = false;
        self.sync_widgets(cx);
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        if self.global_loading {
            return cx.propagate();
        }
        self.switch_form(true, Switch::Cancel, cx);
    }

    /// Pushes the loading state into the date picker; the other fields follow the draft at render.
    fn sync_widgets(&mut self, cx: &mut Context<Self>) {
        let controls = self.controls_enabled();
        self.date_picker
            .update(cx, |picker, cx| picker.set_disabled(!controls, cx));
        cx.notify();
    }

    /// The kit's setters need the window, which only render has at hand wherever the draft changed. An entry or a
    /// copy from a project without open issues, or on a closed issue, keeps it listed.
    fn apply_draft_to_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (project, issue) = (self.draft.project.as_ref(), self.draft.issue.as_ref());
        let activity = self.draft.activity.as_ref().map(|a| a.id);
        self.project_choice
            .show(&self.projects, project, project.map(|p| p.id), window, cx);
        self.issue_choice
            .show(&self.issues, issue, issue.map(|i| i.id), window, cx);
        self.activity_choice
            .show(&self.activities, None, activity, window, cx);
        if let Some(text) = unshown(&mut self.shown_hours, &self.draft.hours) {
            self.pushing_text.set(true);
            self.hours_input
                .update(cx, |input, cx| input.set_value(text, window, cx));
            self.pushing_text.set(false);
        }
        if let Some(text) = unshown(&mut self.shown_comments, &self.draft.comments) {
            self.comments_input
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    fn render_choices(&self, palette: &Theme, window: &Window, cx: &App) -> [Div; 3] {
        let missing = self.flags_missing();
        let disabled = self.loading || self.global_loading;
        let project = ChoiceLook {
            label: tr(cx, "project_label"),
            placeholder: if self.loading {
                tr(cx, "loading_projects")
            } else {
                tr(cx, "select_project_placeholder")
            },
            empty: "no_projects",
            disabled,
            loading: self.loading,
            error: missing && !self.projects.is_empty() && self.draft.project.is_none(),
        };
        let issue = ChoiceLook {
            label: tr(cx, "issue_label"),
            placeholder: if self.loading_issues {
                tr(cx, "loading_issues")
            } else {
                tr(cx, "select_issue_placeholder")
            },
            empty: "no_issues_available",
            disabled,
            loading: self.loading_issues,
            error: missing && !self.issues.is_empty() && self.draft.issue.is_none(),
        };
        let activity = ChoiceLook {
            label: tr(cx, "activity_label"),
            placeholder: choice_placeholder(self.loading_issues, "select_activity_placeholder", cx),
            empty: "no_activities",
            disabled,
            loading: self.loading_issues,
            error: missing && !self.activities.is_empty() && self.draft.activity.is_none(),
        };
        [
            choice_field(
                "project",
                &self.project_choice,
                project,
                palette,
                window,
                cx,
            ),
            choice_field("issue", &self.issue_choice, issue, palette, window, cx),
            choice_field(
                "activity",
                &self.activity_choice,
                activity,
                palette,
                window,
                cx,
            ),
        ]
    }

    fn render_day_navigator(
        &self,
        day: &DayView,
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(position) = day.position(&self.draft) else {
            return div().h(px(32.)).into_any_element();
        };
        let count = day.entries.len();
        let is_new = position == count;
        let enabled = self.controls_enabled();
        let label = if count == 0 {
            tr(cx, "day_no_entries")
        } else if is_new {
            trf(cx, "day_new_entry_position", &[count.into()])
        } else {
            trf(
                cx,
                "day_entry_position",
                &[(position + 1).into(), count.into()],
            )
        };
        let trailing = if !is_new {
            Some(
                button(
                    "new-entry-same-day",
                    tr(cx, "new_entry_same_day"),
                    ButtonKind::Text,
                    enabled && !day.is_full,
                    cx.listener(move |this, _, _, cx| {
                        this.switch_form(true, Switch::Position(count), cx)
                    }),
                )
                .icon(Icon::new(IconName::Plus))
                .small()
                .into_any_element(),
            )
        } else {
            self.last_day_copy(day)
                .map(|copy| self.render_copy_button(copy, cx).into_any_element())
        };
        // The copy button goes under the navigator when both do not fit, rather than cutting its text.
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_x_2()
            .min_h(px(32.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .max_w_full()
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .child(icon_button(
                        "previous-day-entry",
                        Icon::new(IconName::ChevronLeft),
                        tr(cx, "previous_day_entry"),
                        enabled && position > 0,
                        cx.listener(move |this, _, _, cx| {
                            this.switch_form(true, Switch::Position(position - 1), cx)
                        }),
                    ))
                    .child(
                        div()
                            .truncate()
                            .caption()
                            .text_color(palette.text_muted)
                            .child(label),
                    )
                    .child(icon_button(
                        "next-day-entry",
                        Icon::new(IconName::ChevronRight),
                        tr(cx, "next_day_entry"),
                        enabled && position + 1 < count,
                        cx.listener(move |this, _, _, cx| {
                            this.switch_form(true, Switch::Position(position + 1), cx)
                        }),
                    )),
            )
            .children(trailing)
            .into_any_element()
    }

    fn last_day_copy(&self, day: &DayView) -> Option<DayCopy> {
        if !day.loaded {
            return None;
        }
        plan_day_copy(
            self.draft.date,
            &self.logged,
            &self.absence_issue_ids,
            &self.non_working,
            self.daily,
        )
    }

    fn render_copy_button(&self, copy: DayCopy, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = language(cx);
        let source = copy.source_date;
        let hours = copy.hours().format(lang);
        let tooltip = if copy.entries.len() == 1 {
            trf(
                cx,
                "copy_last_day_tooltip_one",
                &[i18n::format_full(lang, source).into(), hours.clone().into()],
            )
        } else {
            trf(
                cx,
                "copy_last_day_tooltip_many",
                &[
                    i18n::format_full(lang, source).into(),
                    copy.entries.len().into(),
                    hours.clone().into(),
                ],
            )
        };
        let day_label = format!(
            "{} {}",
            i18n::weekday_name(lang, iso_day(source), false),
            source.day()
        );
        let label = trf(cx, "copy_last_day", &[day_label.into(), hours.into()]);
        let enabled = self.controls_enabled() && !self.copying_day;
        button(
            "copy-last-day",
            label,
            ButtonKind::Text,
            enabled,
            cx.listener(move |_, _, _, cx| cx.emit(FormEvent::CopyDay(copy.clone()))),
        )
        .icon(Icon::new(IconName::Copy))
        .small()
        .tooltip(tooltip)
    }

    // A new entry with nothing typed has nothing to cancel; once typed in, the button clears the form.
    fn render_cancel(&self, enabled: bool, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let label = if self.is_editing() {
            tr(cx, "cancel_action")
        } else if self.draft.is_filled_new_entry() {
            tr(cx, "clear_form_action")
        } else {
            return None;
        };
        Some(
            button(
                "cancel",
                label,
                ButtonKind::Outlined,
                enabled,
                cx.listener(|this, _, window, cx| this.cancel(&Cancel, window, cx)),
            )
            .tooltip_with_action(
                tr(cx, "help_shortcut_cancel"),
                &Cancel,
                Some(CONTEXT),
            ),
        )
    }

    fn render_issue_hint(&self, palette: &Theme, cx: &App) -> Option<impl IntoElement> {
        if self.loading_issues {
            let text = match &self.draft.project {
                Some(project) => trf(
                    cx,
                    "loading_issues_for_project",
                    &[project.name.clone().into()],
                ),
                None => tr(cx, "loading_issues"),
            };
            return Some(hint(text, palette.text_muted));
        }
        if self.draft.project.is_none() {
            return Some(hint(tr(cx, "select_project_first"), palette.text_muted));
        }
        if !self.issues.is_empty() {
            return None;
        }
        Some(match (&self.draft.issue, &self.draft.project) {
            (Some(issue), _) => hint(
                trf(cx, "showing_issue", &[issue.id.into()]),
                palette.text_muted,
            ),
            (None, Some(project)) => hint(
                trf(cx, "no_issues_for_project", &[project.name.clone().into()]),
                palette.danger,
            ),
            (None, None) => hint(tr(cx, "no_issues_available"), palette.danger),
        })
    }

    fn render_hours(
        &self,
        day: &DayView,
        palette: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let lang = language(cx);
        let remaining = day.remaining_hours(self.daily);
        let fill_label = if day.other_hours == Hours::ZERO {
            tr(cx, "full_day")
        } else {
            trf(cx, "rest_of_day", &[remaining.format(lang).into()])
        };
        let hint_line = self
            .draft
            .hours_hint(day, self.daily)
            .map(|hours_hint| match hours_hint {
                HoursHint::Error(error) => {
                    hint(hours_error_text(error, self.daily, cx), palette.danger)
                }
                HoursHint::DayFullNoNewEntry => {
                    hint(tr(cx, "day_full_no_new_entry"), palette.warning)
                }
                HoursHint::DayFull => hint(tr(cx, "hours_day_full"), palette.warning),
                HoursHint::Capped { kept } => hint(
                    trf(
                        cx,
                        "hours_capped_by_day",
                        &[kept.format(lang).into(), self.daily.format(lang).into()],
                    ),
                    palette.warning,
                ),
                HoursHint::OtherEntries { other } => hint(
                    trf(
                        cx,
                        "hours_other_entries",
                        &[other.format(lang).into(), self.daily.format(lang).into()],
                    ),
                    palette.text_muted,
                ),
            });
        let has_error = self.draft.hours_error(self.daily).is_some()
            || (self.flags_missing() && self.draft.hours.is_empty());
        let focused = self.hours_input.focus_handle(cx).is_focused(window);
        let editable = !self.global_loading;
        let remaining_text = remaining.format(lang);
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .child(
                        labelled_field(
                            field_label(tr(cx, "hours_label"), focused, has_error, palette),
                            text_input(&self.hours_input, has_error, palette)
                                .cleanable(true)
                                .disabled(!editable),
                        )
                        .w(px(160.)),
                    )
                    .child(
                        button(
                            "fill-day",
                            fill_label,
                            ButtonKind::Tonal,
                            editable && remaining > Hours::ZERO,
                            cx.listener(move |this, _, _, cx| {
                                this.draft.hours = remaining_text.clone();
                                this.sync_widgets(cx);
                            }),
                        )
                        .icon(Icon::new(IconName::Clock)),
                    ),
            )
            .children(hint_line)
    }

    fn started_days_in_range(&self) -> usize {
        let (Some(dates), Some(hours)) = (self.range_dates(), self.draft.parsed_hours()) else {
            return 0;
        };
        dates
            .iter()
            .filter(|&&day| hours_kept(hours, hours_on(&self.logged, day), self.daily) < hours)
            .count()
    }

    fn render_range(&self, to: Date, palette: &Theme, cx: &App) -> Div {
        let lang = language(cx);
        let count = self.range_dates().map_or(0, |dates| dates.len());
        let started = self.started_days_in_range();
        let (detail, color) = if count == 0 {
            (tr(cx, "range_entry_no_days"), palette.warning)
        } else {
            (
                trf(cx, "range_entry_days", &[count.into()]),
                palette.text_muted,
            )
        };
        let label = trf(
            cx,
            "date_range_label",
            &[
                i18n::format_short(lang, self.draft.date).into(),
                i18n::format_short(lang, to).into(),
            ],
        );
        labelled_field(
            field_label(tr(cx, "date_label"), false, false, palette),
            div()
                .flex()
                .items_center()
                .gap_2()
                .p_2()
                .rounded(RADIUS_MD)
                .bg(palette.accent_soft)
                .child(Icon::new(IconName::CalendarRange).text_color(palette.on_accent_soft))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .body()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.on_accent_soft)
                                .child(label),
                        )
                        .child(div().caption().text_color(color).child(detail))
                        .when(count > 0 && started > 0, |column| {
                            column.child(div().caption().text_color(palette.warning).child(trf(
                                cx,
                                "range_entry_started_days",
                                &[started.into()],
                            )))
                        }),
                ),
        )
    }

    fn render_comments(
        &self,
        palette: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let missing = self.flags_missing() && self.draft.comments.is_empty();
        let focused = self.comments_input.focus_handle(cx).is_focused(window);
        let editable = !self.global_loading;
        let length = comment_length(&self.draft.comments);
        let counter = comment_counter(length, palette, cx);
        labelled_field(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(field_label(
                    tr(cx, "comments_label"),
                    focused,
                    missing,
                    palette,
                ))
                .child(counter),
            // Tab leaves the comments as it leaves the other fields, instead of indenting them.
            div()
                .capture_action(cx.listener(|_, _: &IndentInline, window, cx| {
                    window.focus_next(cx);
                    cx.stop_propagation();
                }))
                .capture_action(cx.listener(|_, _: &OutdentInline, window, cx| {
                    window.focus_prev(cx);
                    cx.stop_propagation();
                }))
                .child(
                    Textarea::new(&self.comments_input)
                        .disabled(!editable)
                        .when(missing, |area| area.border_color(palette.danger)),
                ),
        )
        .when(missing, |column| {
            column.child(hint(tr(cx, "comments_required"), palette.danger))
        })
    }
}

impl Focusable for EntryForm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for EntryForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_draft_to_fields(window, cx);
        if self.focus_date && !self.global_loading {
            self.focus_date = false;
            window.focus(&self.date_picker.focus_handle(cx), cx);
        }
        let palette = theme(cx);
        let day = self.day_view();
        let enabled = self.controls_enabled();
        let title = if self.is_editing() {
            tr(cx, "edit_time_entry")
        } else {
            tr(cx, "add_time_entry")
        };
        let save_label = if self.editing_id().is_none() {
            tr(cx, "add_entry_action")
        } else {
            tr(cx, "update_entry_action")
        };
        let no_projects = (!self.loading && self.projects.is_empty())
            .then(|| hint(tr(cx, "no_projects"), palette.danger));
        let no_activities = (self.draft.project.as_ref().map(|p| p.id)
            == self.activities_project_id
            && self.draft.project.is_some()
            && self.activities.is_empty()
            && !self.loading_issues)
            .then(|| hint(tr(cx, "no_activities"), palette.danger));
        let [project, issue, activity] = self.render_choices(&palette, window, cx);
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .px_5()
            .pt(COLUMN_TOP)
            .pb_2()
            .child(div().title().truncate().child(title));
        let fields = div()
            .id("entry-fields")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_5()
            .pb_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(match self.range_end {
                Some(to) => self.render_range(to, &palette, cx).into_any_element(),
                None => div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_2()
                            .child(self.date_picker.clone())
                            .child(button(
                                "today",
                                tr(cx, "today"),
                                ButtonKind::Text,
                                enabled,
                                cx.listener(|this, _, _, cx| this.select_day(today(), cx)),
                            )),
                    )
                    .child(self.render_day_navigator(&day, &palette, cx))
                    .into_any_element(),
            })
            .child(div().flex().flex_col().child(project).children(no_projects))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(issue)
                    .children(self.render_issue_hint(&palette, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(activity)
                    .children(no_activities),
            )
            .child(self.render_hours(&day, &palette, window, cx))
            .child(self.render_comments(&palette, window, cx));
        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .gap_2()
            .px_5()
            .pt_4()
            .pb_5()
            .border_t_1()
            .border_color(palette.border)
            .children(self.waiting_reason(cx).map(|reason| {
                div()
                    .flex_1()
                    .min_w_0()
                    .caption()
                    .text_color(palette.text_muted)
                    .truncate()
                    .child(reason)
            }))
            .children(self.render_cancel(enabled, cx))
            .child(
                button(
                    "save",
                    save_label,
                    ButtonKind::Filled,
                    self.can_submit(),
                    cx.listener(|this, _, window, cx| this.save(&Save, window, cx)),
                )
                .loading(self.saving)
                .tooltip_with_action(
                    tr(cx, "help_shortcut_save"),
                    &Save,
                    Some(CONTEXT),
                ),
            );
        div()
            .id("entry-form")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::cancel))
            .size_full()
            .flex()
            .flex_col()
            .text_color(palette.text)
            .child(header)
            .child(fields)
            .child(footer)
    }
}

/// The draft text when it differs from what was last put in its input. Putting the same text again would move the
/// cursor to the end.
fn unshown(shown: &mut Option<String>, text: &str) -> Option<String> {
    if shown.as_deref() == Some(text) {
        return None;
    }
    *shown = Some(text.to_string());
    shown.clone()
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::domain::form::MAX_COMMENT_CHARS;
    use crate::http::fake::{FakeTransport, ok};

    const PROJECTS: &str = r#"{"projects":[
        {"id":1,"name":"Projet Démo","time_entry_activities":[{"id":8,"name":"Développement"},{"id":9,"name":"Réunion"}]},
        {"id":2,"name":"Support Client","time_entry_activities":[{"id":8,"name":"Développement"},{"id":9,"name":"Réunion"}]}
    ],"total_count":2}"#;

    fn open_form(cx: &mut TestAppContext) -> (Entity<EntryForm>, &mut VisualTestContext) {
        open_form_with(cx, Vec::new())
    }

    fn open_form_with(
        cx: &mut TestAppContext,
        non_working: Vec<IsoDay>,
    ) -> (Entity<EntryForm>, &mut VisualTestContext) {
        let transport = Arc::new(FakeTransport::new(|request| match request.path() {
            "/projects.json" => ok(PROJECTS),
            "/issues.json" if request.query("project_id").is_none() => ok(r#"{"issues":[
                {"id":101,"subject":"Écran","project":{"id":1}},
                {"id":201,"subject":"Ticket urgent","project":{"id":2}},
                {"id":202,"subject":"Astreinte","project":{"id":2}}
            ],"total_count":3}"#),
            "/issues.json" => ok(match request.query("project_id").as_deref() {
                Some("1") => r#"{"issues":[{"id":101,"subject":"Écran"}],"total_count":1}"#,
                _ => {
                    r#"{"issues":[{"id":201,"subject":"Ticket urgent"},{"id":202,"subject":"Astreinte"}],"total_count":2}"#
                }
            }),
            other => panic!("unexpected request {other}"),
        }));
        let client = Arc::new(RedmineClient::with_transport(
            "http://redmine.test",
            "key",
            transport,
        ));
        crate::ui::open_in_window(cx, |window, cx| {
            EntryForm::new(client, Hours::of(7.5), non_working, window, cx)
        })
    }

    fn comments_input(
        form: &Entity<EntryForm>,
        cx: &mut VisualTestContext,
    ) -> Entity<TextareaState> {
        form.read_with(cx, |form, _| form.comments_input.clone())
    }

    fn entry(id: i32, comments: &str) -> TimeEntry {
        TimeEntry {
            id: Some(id),
            date: today(),
            hours: Hours::of(1.0),
            activity: Activity {
                id: 9,
                name: "Réunion".into(),
            },
            project: Project {
                id: 2,
                name: "Support Client".into(),
            },
            issue: Issue {
                id: 202,
                subject: "Astreinte".into(),
            },
            comments: Some(comments.into()),
        }
    }

    fn open(form: &Entity<EntryForm>, entry: &TimeEntry, cx: &mut VisualTestContext) {
        form.update(cx, |form, cx| form.open_entry(Some(entry), None, cx));
        cx.run_until_parked();
    }

    fn shown_comments(form: &Entity<EntryForm>, cx: &mut VisualTestContext) -> String {
        let input = comments_input(form, cx);
        input.read_with(cx, |input, _| input.text().to_string())
    }

    #[gpui::test]
    fn a_comment_on_two_lines_is_edited_where_the_cursor_is(cx: &mut TestAppContext) {
        let (form, cx) = open_form(cx);
        open(&form, &entry(1, "ligne 1\nligne 2"), cx);
        let input = comments_input(&form, cx);
        cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));
        cx.simulate_keystrokes("home");
        form.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();

        cx.simulate_input("x");
        cx.run_until_parked();

        assert_eq!("xligne 1\nligne 2", shown_comments(&form, cx));
    }

    fn focus_comments(form: &Entity<EntryForm>, cx: &mut VisualTestContext) {
        let input = comments_input(form, cx);
        cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn typing_past_the_comment_limit_is_refused(cx: &mut TestAppContext) {
        let (form, cx) = open_form(cx);
        focus_comments(&form, cx);

        cx.simulate_input(&"a".repeat(256));
        cx.run_until_parked();

        let limit = "a".repeat(MAX_COMMENT_CHARS);
        assert_eq!(limit, shown_comments(&form, cx));
        assert_eq!(
            limit,
            form.read_with(cx, |form, _| form.draft().comments.clone())
        );
    }

    #[gpui::test]
    fn tab_leaves_the_comments_without_typing_in_them(cx: &mut TestAppContext) {
        let (form, cx) = open_form(cx);
        focus_comments(&form, cx);
        cx.simulate_input("note");

        cx.simulate_keystrokes("tab");
        cx.run_until_parked();

        let input = comments_input(&form, cx);
        assert!(!cx.update(|window, cx| input.focus_handle(cx).is_focused(window)));
        assert_eq!("note", shown_comments(&form, cx));
    }

    #[gpui::test]
    fn a_comment_longer_than_typing_allows_is_shown_in_full(cx: &mut TestAppContext) {
        let (form, cx) = open_form(cx);
        open(&form, &entry(1, "court"), cx);
        let long = "a".repeat(300);

        open(&form, &entry(2, &long), cx);

        assert_eq!(long, shown_comments(&form, cx));
        assert_eq!(
            long,
            form.read_with(cx, |form, _| form.draft().comments.clone())
        );
    }

    fn demo(form: &EntryForm) -> Project {
        form.projects.iter().find(|p| p.id == 1).cloned().unwrap()
    }

    #[gpui::test]
    fn another_project_offers_none_of_the_previous_issues_while_its_own_load(
        cx: &mut TestAppContext,
    ) {
        let (form, cx) = open_form(cx);
        open(&form, &entry(42, "note"), cx);

        form.update(cx, |form, cx| {
            let previous_issue = form.issues[0].clone();
            form.choose_project(demo(form), cx);
            assert!(form.issues.is_empty());
            form.draft.issue = Some(previous_issue);
            assert!(!form.can_save());
        });
    }

    #[gpui::test]
    fn changing_the_project_of_an_entry_keeps_the_activity_picked(cx: &mut TestAppContext) {
        let (form, cx) = open_form(cx);
        open(&form, &entry(42, "note"), cx);

        form.update(cx, |form, cx| {
            form.draft.activity = form.activities.iter().find(|a| a.id == 8).cloned();
            form.choose_project(demo(form), cx);
        });
        cx.run_until_parked();

        let activity = form.read_with(cx, |form, _| form.draft.activity.clone());
        assert_eq!(Some(8), activity.map(|a| a.id));
    }

    #[gpui::test]
    fn a_copy_waiting_for_projects_is_dropped_by_a_cancel(cx: &mut TestAppContext) {
        let (form, cx) = open_form(cx);

        form.update(cx, |form, cx| {
            let projects = std::mem::take(&mut form.projects);
            form.copy_from(entry(7, "copiée"), cx);
            form.open_entry(None, None, cx);
            form.projects_loaded(Some(projects), cx);
            assert_eq!("", form.draft.comments);
        });
    }

    #[gpui::test]
    fn a_copy_is_not_applied_by_a_projects_read_after_a_failed_one(cx: &mut TestAppContext) {
        let (form, cx) = open_form(cx);

        form.update(cx, |form, cx| {
            let projects = std::mem::take(&mut form.projects);
            form.copy_from(entry(7, "copiée avant l'échec"), cx);
            form.projects_loaded(None, cx);
            form.copy_from(entry(8, "copiée après l'échec"), cx);
            form.projects_loaded(Some(projects), cx);
            assert_eq!("", form.draft.comments);
        });
    }

    #[gpui::test]
    fn the_date_arrows_skip_the_non_working_days_from_the_start(cx: &mut TestAppContext) {
        let wednesday = 3;
        let (form, cx) = open_form_with(cx, vec![wednesday]);
        let tuesday = jiff::civil::date(2026, 12, 8);
        form.update(cx, |form, cx| form.open_entry(None, Some(tuesday), cx));

        let picker = form.read_with(cx, |form, _| form.date_picker.clone());
        picker.update(cx, |picker, cx| picker.pick_business_day(true, cx));
        cx.run_until_parked();

        let shown = form.read_with(cx, |form, _| form.draft.date);
        assert_eq!(jiff::civil::date(2026, 12, 10), shown);
    }

    #[gpui::test]
    fn adding_an_incomplete_entry_flags_its_missing_fields_and_saves_nothing(
        cx: &mut TestAppContext,
    ) {
        let (form, cx) = open_form(cx);
        cx.run_until_parked();
        assert!(!form.read_with(cx, |form, _| form.flags_missing()));

        form.update_in(cx, |form, window, cx| form.save(&Save, window, cx));

        form.read_with(cx, |form, _| {
            assert!(form.flags_missing());
            assert!(!form.saving);
        });
    }

    #[gpui::test]
    fn moving_to_another_day_stops_flagging_the_missing_fields(cx: &mut TestAppContext) {
        let (form, cx) = open_form(cx);
        cx.run_until_parked();
        form.update_in(cx, |form, window, cx| form.save(&Save, window, cx));
        assert!(form.read_with(cx, |form, _| form.flags_missing()));

        form.update(cx, |form, cx| {
            let next = form.draft.date.tomorrow().unwrap();
            form.select_day(next, cx);
        });
        cx.run_until_parked();

        assert!(!form.read_with(cx, |form, _| form.flags_missing()));
    }

    #[gpui::test]
    fn clearing_a_new_entry_keeps_the_day_picked_in_the_form(cx: &mut TestAppContext) {
        let (form, cx) = open_form(cx);
        let picked = jiff::civil::date(2026, 12, 10);
        form.update(cx, |form, cx| {
            form.set_initial_date(jiff::civil::date(2026, 12, 1), cx);
            form.open_new_entry(picked, cx);
            form.draft.comments = "note".into();
        });

        form.update_in(cx, |form, window, cx| form.cancel(&Cancel, window, cx));
        form.update(cx, |form, cx| form.discard_and_continue(cx));

        form.read_with(cx, |form, _| {
            assert_eq!(picked, form.draft.date);
            assert_eq!("", form.draft.comments);
        });
    }

    #[gpui::test]
    fn the_form_stays_usable_while_projects_load_but_adds_nothing(cx: &mut TestAppContext) {
        let (form, cx) = open_form(cx);
        cx.run_until_parked();

        form.update(cx, |form, _| {
            form.loading = true;
            assert!(form.controls_enabled());
            assert!(!form.can_submit());
        });
    }
}
