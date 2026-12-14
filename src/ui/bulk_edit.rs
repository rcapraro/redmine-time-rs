//! The dialog that changes the selected entries at once: a field changes only while its switch is on.

use std::sync::Arc;

use gpui::{
    Context, Div, Entity, EventEmitter, SharedString, Subscription, Task, Window, div, prelude::*,
    px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon};

use super::kit::{
    ChoiceField, ChoiceLook, choice_field, choice_placeholder, comment_counter, hours_error_text,
    text_input,
};
use super::theme::{Theme, language, theme, tr, trf};
use super::widgets::{ButtonKind, button, dialog_actions, dialog_title, field_label, hint};
use crate::domain::bulk::{BulkChange, shared_project};
use crate::domain::form::{
    HoursError, accepts_comment_input, accepts_hours_input, comment_length, typed_hours_error,
};
use crate::domain::{Activity, Hours, Issue, Project, TimeEntry};
use crate::redmine::RedmineClient;

const COMMENT_MIN_ROWS: usize = 3;
const COMMENT_MAX_ROWS: usize = 6;

pub enum BulkEditEvent {
    Apply(BulkChange),
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Project,
    Issue,
    Activity,
    Hours,
    Comments,
}

pub struct BulkEditDialog {
    client: Arc<RedmineClient>,
    count: usize,
    shared_project: Option<Project>,
    daily: Hours,
    changing: Vec<Field>,
    project: Option<Project>,
    issue: Option<Issue>,
    activity: Option<Activity>,
    projects: Vec<Project>,
    issues: Vec<Issue>,
    activities: Vec<Activity>,
    loading_projects: bool,
    loading_lists: bool,
    project_choice: ChoiceField<Project>,
    issue_choice: ChoiceField<Issue>,
    activity_choice: ChoiceField<Activity>,
    hours_input: Entity<InputState>,
    comments_input: Entity<TextareaState>,
    hours: String,
    comments: String,
    projects_task: Option<Task<()>>,
    lists_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BulkEditEvent> for BulkEditDialog {}

impl BulkEditDialog {
    pub fn new(
        entries: &[TimeEntry],
        client: Arc<RedmineClient>,
        daily: Hours,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BulkEditDialog {
        let project_choice = ChoiceField::new(window, cx, Self::choose_project);
        let issue_choice = ChoiceField::new(window, cx, |this: &mut Self, issue, cx| {
            this.issue = Some(issue);
            cx.notify();
        });
        let activity_choice = ChoiceField::new(window, cx, |this: &mut Self, activity, cx| {
            this.activity = Some(activity);
            cx.notify();
        });
        let hours_input =
            cx.new(|cx| InputState::new(window, cx).validate(|text, _| accepts_hours_input(text)));
        let comments_input = cx
            .new(|cx| TextareaState::new(window, cx).auto_grow(COMMENT_MIN_ROWS, COMMENT_MAX_ROWS));
        let subscriptions = vec![
            cx.subscribe(&hours_input, |this: &mut Self, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.hours = input.read(cx).text().to_string();
                    cx.notify();
                }
            }),
            cx.subscribe(&comments_input, |this: &mut Self, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.comments = input.read(cx).text().to_string();
                    cx.notify();
                }
            }),
        ];
        let shared_project = shared_project(entries).cloned();
        let mut dialog = BulkEditDialog {
            client,
            count: entries.len(),
            shared_project: shared_project.clone(),
            daily,
            changing: Vec::new(),
            project: None,
            issue: None,
            activity: None,
            projects: Vec::new(),
            issues: Vec::new(),
            activities: Vec::new(),
            loading_projects: false,
            loading_lists: false,
            project_choice,
            issue_choice,
            activity_choice,
            hours_input,
            comments_input,
            hours: String::new(),
            comments: String::new(),
            projects_task: None,
            lists_task: None,
            _subscriptions: subscriptions,
        };
        if let Some(project) = shared_project {
            dialog.load_lists(project.id, cx);
        }
        dialog
    }

    fn changes(&self, field: Field) -> bool {
        self.changing.contains(&field)
    }

    // The project whose issues and activities are offered: the new one, else the one the entries share.
    fn lists_project_id(&self) -> Option<i32> {
        if self.changes(Field::Project) {
            self.project.as_ref().map(|project| project.id)
        } else {
            self.shared_project.as_ref().map(|project| project.id)
        }
    }

    // An issue or activity can be picked only from a known project; a new project needs both, since the old ones
    // belong to the old project.
    fn can_toggle(&self, field: Field) -> bool {
        match field {
            Field::Issue | Field::Activity => {
                !self.changes(Field::Project) && self.lists_project_id().is_some()
            }
            Field::Project | Field::Hours | Field::Comments => true,
        }
    }

    fn toggle(&mut self, field: Field, on: bool, cx: &mut Context<Self>) {
        if !self.can_toggle(field) {
            return;
        }
        self.changing.retain(|changing| *changing != field);
        if on {
            self.changing.push(field);
        }
        if field == Field::Project {
            self.project_toggled(on, cx);
        }
        cx.notify();
    }

    fn project_toggled(&mut self, on: bool, cx: &mut Context<Self>) {
        self.changing
            .retain(|field| !matches!(field, Field::Issue | Field::Activity));
        if on {
            self.changing.extend([Field::Issue, Field::Activity]);
            if self.projects.is_empty() {
                self.load_projects(cx);
            }
        }
        self.project = None;
        self.lists_changed(cx);
    }

    fn choose_project(&mut self, project: Project, cx: &mut Context<Self>) {
        self.project = Some(project);
        self.lists_changed(cx);
        cx.notify();
    }

    // Issues and activities picked for another project do not apply any more.
    fn lists_changed(&mut self, cx: &mut Context<Self>) {
        self.issue = None;
        self.activity = None;
        self.issues.clear();
        self.activities.clear();
        self.lists_task = None;
        self.loading_lists = false;
        if let Some(id) = self.lists_project_id() {
            self.load_lists(id, cx);
        }
    }

    fn load_projects(&mut self, cx: &mut Context<Self>) {
        self.loading_projects = true;
        let client = self.client.clone();
        self.projects_task = Some(cx.spawn(async move |this, cx| {
            let projects = cx
                .background_spawn(async move { client.projects_with_open_issues() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading_projects = false;
                this.projects = projects.unwrap_or_default();
                cx.notify();
            });
        }));
    }

    fn load_lists(&mut self, project_id: i32, cx: &mut Context<Self>) {
        self.loading_lists = true;
        let client = self.client.clone();
        self.lists_task = Some(cx.spawn(async move |this, cx| {
            let lists = cx
                .background_spawn(async move { client.project_lists(project_id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading_lists = false;
                if let Ok((activities, issues)) = lists {
                    this.activities = activities;
                    this.issues = issues;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn hours_error(&self) -> Option<HoursError> {
        if !self.changes(Field::Hours) {
            return None;
        }
        typed_hours_error(&self.hours, self.daily)
    }

    // The change to apply, once every field switched on holds a valid value.
    fn change(&self) -> Option<BulkChange> {
        if self.changing.is_empty() {
            return None;
        }
        let hours = Hours::parse(&self.hours).filter(|_| self.hours_error().is_none());
        let comments = Some(self.comments.clone())
            .filter(|text| !text.trim().is_empty() && accepts_comment_input(text));
        Some(BulkChange {
            project: self.picked(Field::Project, self.project.clone())?,
            issue: self.picked(Field::Issue, self.issue.clone())?,
            activity: self.picked(Field::Activity, self.activity.clone())?,
            hours: self.picked(Field::Hours, hours)?,
            comments: self.picked(Field::Comments, comments)?,
        })
    }

    // A field left unchanged is `Some(None)`; a changed one without a valid value is `None`.
    fn picked<T>(&self, field: Field, value: Option<T>) -> Option<Option<T>> {
        if !self.changes(field) {
            return Some(None);
        }
        value.map(Some)
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if let Some(change) = self.change() {
            cx.emit(BulkEditEvent::Apply(change));
        }
    }

    fn fill_full_day(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hours = self.daily.format(language(cx));
        let text = self.hours.clone();
        self.hours_input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    fn show_choices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (project, issue) = (self.project.as_ref(), self.issue.as_ref());
        self.project_choice
            .show(&self.projects, None, project.map(|p| p.id), window, cx);
        self.issue_choice
            .show(&self.issues, None, issue.map(|i| i.id), window, cx);
        self.activity_choice.show(
            &self.activities,
            None,
            self.activity.as_ref().map(|a| a.id),
            window,
            cx,
        );
    }

    fn render_switch(&self, field: Field, key: &'static str, cx: &mut Context<Self>) -> Switch {
        let on = self.changes(field);
        Switch::new(("bulk-switch", field as usize))
            .checked(on)
            .label(tr(cx, key))
            .disabled(!self.can_toggle(field))
            .on_click(
                cx.listener(move |this, checked: &bool, _, cx| this.toggle(field, *checked, cx)),
            )
    }

    fn render_row(
        &self,
        field: Field,
        key: &'static str,
        content: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.render_switch(field, key, cx))
            .when(self.changes(field), |row| {
                row.child(div().pl_12().child(content))
            })
    }

    fn render_choices(&self, palette: &Theme, window: &Window, cx: &mut Context<Self>) -> Vec<Div> {
        let project = ChoiceLook {
            label: tr(cx, "project_label"),
            placeholder: choice_placeholder(
                self.loading_projects,
                "select_project_placeholder",
                cx,
            ),
            empty: "no_projects",
            disabled: self.loading_projects,
            error: false,
            loading: self.loading_projects,
        };
        let lists_disabled = self.loading_lists || self.lists_project_id().is_none();
        let issue = ChoiceLook {
            label: tr(cx, "issue_label"),
            placeholder: choice_placeholder(self.loading_lists, "select_issue_placeholder", cx),
            empty: "no_issues_available",
            disabled: lists_disabled,
            error: false,
            loading: self.loading_lists,
        };
        let activity = ChoiceLook {
            label: tr(cx, "activity_label"),
            placeholder: choice_placeholder(self.loading_lists, "select_activity_placeholder", cx),
            empty: "no_activities",
            disabled: lists_disabled,
            error: false,
            loading: self.loading_lists,
        };
        let project = choice_field(
            "bulk-project",
            &self.project_choice,
            project,
            palette,
            window,
            cx,
        );
        let issue = choice_field("bulk-issue", &self.issue_choice, issue, palette, window, cx);
        let activity = choice_field(
            "bulk-activity",
            &self.activity_choice,
            activity,
            palette,
            window,
            cx,
        );
        vec![
            self.render_row(Field::Project, "bulk_edit_modify_project", project, cx),
            self.render_row(Field::Issue, "bulk_edit_modify_issue", issue, cx),
            self.render_row(Field::Activity, "bulk_edit_modify_activity", activity, cx),
        ]
    }

    fn render_hours(&self, palette: &Theme, cx: &mut Context<Self>) -> Div {
        let error = self
            .hours_error()
            .map(|error| hours_error_text(error, self.daily, cx));
        let field = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(180.)).child(text_input(
                        &self.hours_input,
                        error.is_some(),
                        palette,
                    )))
                    .child(
                        button(
                            "bulk-full-day",
                            tr(cx, "full_day"),
                            ButtonKind::Tonal,
                            true,
                            cx.listener(|this, _, window, cx| this.fill_full_day(window, cx)),
                        )
                        .icon(Icon::new(IconName::Clock)),
                    ),
            )
            .children(error.map(|error| hint(error, palette.danger)));
        self.render_row(Field::Hours, "bulk_edit_modify_hours", field, cx)
    }

    fn render_comments(&self, palette: &Theme, cx: &mut Context<Self>) -> Div {
        let length = comment_length(&self.comments);
        let counter = comment_counter(length, palette, cx);
        let field = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().flex().justify_end().child(counter))
            .child(
                Textarea::new(&self.comments_input)
                    .when(!accepts_comment_input(&self.comments), |area| {
                        area.border_color(palette.danger)
                    }),
            );
        self.render_row(Field::Comments, "bulk_edit_modify_comments", field, cx)
    }
}

impl Render for BulkEditDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.show_choices(window, cx);
        let palette = theme(cx);
        let count: SharedString = trf(cx, "selection_count", &[self.count.into()]);
        let mixed = (self.shared_project.is_none() && !self.changes(Field::Project))
            .then(|| hint(tr(cx, "bulk_edit_mixed_projects"), palette.text_muted));
        let can_apply = self.change().is_some();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .text_color(palette.text)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(dialog_title(tr(cx, "bulk_edit_title")))
                    .child(field_label(count, false, false, &palette)),
            )
            .child(
                div()
                    .id("bulk-edit-fields")
                    .max_h(px(520.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .children(self.render_choices(&palette, window, cx))
                    .children(mixed)
                    .child(self.render_hours(&palette, cx))
                    .child(self.render_comments(&palette, cx)),
            )
            .child(dialog_actions([
                button(
                    "bulk-edit-cancel",
                    tr(cx, "confirm_delete_no"),
                    ButtonKind::Outlined,
                    true,
                    cx.listener(|_, _, _, cx| cx.emit(BulkEditEvent::Cancel)),
                )
                .into_any_element(),
                button(
                    "bulk-edit-apply",
                    tr(cx, "bulk_edit_apply"),
                    ButtonKind::Filled,
                    can_apply,
                    cx.listener(|this, _, _, cx| this.apply(cx)),
                )
                .into_any_element(),
            ]))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use jiff::civil::date;

    use super::*;
    use crate::http::fake::{FakeTransport, ok};

    const PROJECTS: &str = r#"{"projects":[
        {"id":1,"name":"Projet Démo","time_entry_activities":[{"id":8,"name":"Développement"}]},
        {"id":2,"name":"Support Client","time_entry_activities":[{"id":9,"name":"Réunion"}]}
    ],"total_count":2}"#;

    fn entry(project_id: i32) -> TimeEntry {
        TimeEntry {
            id: Some(project_id * 10),
            date: date(2026, 12, 7),
            hours: Hours::of(2.0),
            activity: Activity {
                id: 8,
                name: "Développement".into(),
            },
            project: Project {
                id: project_id,
                name: "Projet".into(),
            },
            issue: Issue {
                id: 101,
                subject: "Écran".into(),
            },
            comments: None,
        }
    }

    fn open_dialog(
        cx: &mut TestAppContext,
        entries: Vec<TimeEntry>,
    ) -> (Entity<BulkEditDialog>, &mut VisualTestContext) {
        let transport = Arc::new(FakeTransport::new(|request| match request.path() {
            "/projects.json" => ok(PROJECTS),
            "/issues.json" => ok(
                r#"{"issues":[{"id":101,"subject":"Écran","project":{"id":1}},{"id":201,"subject":"Ticket urgent","project":{"id":2}}],"total_count":2}"#,
            ),
            other => panic!("unexpected request {other}"),
        }));
        let client = Arc::new(RedmineClient::with_transport(
            "http://redmine.test",
            "key",
            transport,
        ));
        let (dialog, cx) = crate::ui::open_in_window(cx, move |window, cx| {
            BulkEditDialog::new(&entries, client, Hours::of(7.5), window, cx)
        });
        cx.run_until_parked();
        (dialog, cx)
    }

    #[gpui::test]
    fn a_new_project_needs_an_issue_and_an_activity(cx: &mut TestAppContext) {
        let (dialog, cx) = open_dialog(cx, vec![entry(1), entry(1)]);
        dialog.update(cx, |dialog, cx| dialog.toggle(Field::Project, true, cx));
        cx.run_until_parked();
        dialog.read_with(cx, |dialog, _| {
            assert!(dialog.changes(Field::Issue) && dialog.changes(Field::Activity));
            assert_eq!(None, dialog.change());
        });

        dialog.update(cx, |dialog, cx| {
            let project = dialog.projects[1].clone();
            dialog.choose_project(project, cx);
        });
        cx.run_until_parked();
        dialog.update(cx, |dialog, _| {
            dialog.issue = dialog.issues.first().cloned();
            dialog.activity = dialog.activities.first().cloned();
        });

        let change = dialog.read_with(cx, |dialog, _| dialog.change()).unwrap();
        assert_eq!(Some(2), change.project.map(|p| p.id));
        assert_eq!(Some(201), change.issue.map(|i| i.id));
        assert_eq!(Some(9), change.activity.map(|a| a.id));
    }

    #[gpui::test]
    fn the_issue_of_entries_on_several_projects_stays_theirs(cx: &mut TestAppContext) {
        let (dialog, cx) = open_dialog(cx, vec![entry(1), entry(2)]);
        dialog.update(cx, |dialog, cx| dialog.toggle(Field::Issue, true, cx));

        dialog.read_with(cx, |dialog, _| {
            assert!(!dialog.changes(Field::Issue));
            assert_eq!(None, dialog.change());
        });
    }

    #[gpui::test]
    fn the_new_hours_must_fit_in_a_day(cx: &mut TestAppContext) {
        let (dialog, cx) = open_dialog(cx, vec![entry(1)]);
        let change_for = |hours: &str, cx: &mut VisualTestContext| {
            dialog.update(cx, |dialog, cx| {
                dialog.toggle(Field::Hours, true, cx);
                dialog.hours = hours.into();
                dialog.change()
            })
        };

        assert_eq!(None, change_for("", cx));
        assert_eq!(None, change_for("8", cx));
        assert_eq!(None, change_for("0", cx));
        let change = change_for("3,5", cx).unwrap();
        assert_eq!(Some(Hours::of(3.5)), change.hours);
        assert_eq!(None, change.comments);
    }
}
