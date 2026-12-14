//! Picks the Redmine project, issue and activity a Lucca leave type is logged against.

use std::sync::Arc;

use gpui::{Context, EventEmitter, SharedString, Task, Window, div, prelude::*};

use super::kit::{ChoiceField, ChoiceLook, choice_field, choice_placeholder};
use super::theme::{Typography as _, theme, tr, trf};
use super::widgets::{ButtonKind, button, dialog_actions, dialog_title};
use crate::domain::{Activity, Issue, Project};
use crate::lucca::import::AbsenceTarget;
use crate::redmine::RedmineClient;

pub enum AbsenceMappingEvent {
    Saved(AbsenceTarget),
    Dismissed,
}

pub struct AbsenceMapping {
    leave_type: String,
    client: Arc<RedmineClient>,
    projects: Vec<Project>,
    issues: Vec<Issue>,
    activities: Vec<Activity>,
    project_choice: ChoiceField<Project>,
    issue_choice: ChoiceField<Issue>,
    activity_choice: ChoiceField<Activity>,
    project: Option<Project>,
    issue: Option<Issue>,
    activity: Option<Activity>,
    loading_projects: bool,
    loading_details: bool,
    error: Option<SharedString>,
    details_task: Option<Task<()>>,
}

impl EventEmitter<AbsenceMappingEvent> for AbsenceMapping {}

impl AbsenceMapping {
    pub fn new(
        leave_type: String,
        initial: Option<AbsenceTarget>,
        client: Arc<RedmineClient>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AbsenceMapping {
        let project_choice =
            ChoiceField::new(window, cx, |this: &mut Self, project: Project, cx| {
                if this
                    .project
                    .as_ref()
                    .is_some_and(|kept| kept.id == project.id)
                {
                    return;
                }
                this.project = Some(project);
                this.issue = None;
                this.activity = None;
                this.load_details(cx);
            });
        let issue_choice = ChoiceField::new(window, cx, |this: &mut Self, issue, cx| {
            this.issue = Some(issue);
            cx.notify();
        });
        let activity_choice = ChoiceField::new(window, cx, |this: &mut Self, activity, cx| {
            this.activity = Some(activity);
            cx.notify();
        });
        let mut mapping = AbsenceMapping {
            leave_type,
            client,
            projects: Vec::new(),
            issues: Vec::new(),
            activities: Vec::new(),
            project_choice,
            issue_choice,
            activity_choice,
            project: initial.as_ref().map(AbsenceTarget::project),
            issue: initial.as_ref().map(AbsenceTarget::issue),
            activity: initial.as_ref().map(AbsenceTarget::activity),
            loading_projects: true,
            loading_details: false,
            error: None,
            details_task: None,
        };
        mapping.load_projects(cx);
        if mapping.project.is_some() {
            mapping.load_details(cx);
        }
        mapping
    }

    fn load_projects(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let projects = cx
                .background_spawn(async move { client.projects_with_open_issues() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading_projects = false;
                match projects {
                    Ok(projects) => this.projects = projects,
                    Err(_) => this.error = Some(tr(cx, "error_loading_projects")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Never lets the lists of the previously selected project pair with this one.
    fn load_details(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        self.issues.clear();
        self.activities.clear();
        self.error = None;
        self.loading_details = true;
        let client = self.client.clone();
        self.details_task = Some(cx.spawn(async move |this, cx| {
            let details = cx
                .background_spawn(async move {
                    let activities = client.activities_for_project(project.id)?;
                    Ok::<_, crate::redmine::ApiError>((activities, client.issues(project.id)))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading_details = false;
                match details {
                    Ok((activities, issues)) => {
                        // A remembered issue may have been closed since; only keep choices that still exist.
                        this.issue = this
                            .issue
                            .take()
                            .and_then(|kept| issues.iter().find(|i| i.id == kept.id).cloned());
                        this.activity = this
                            .activity
                            .take()
                            .and_then(|kept| activities.iter().find(|a| a.id == kept.id).cloned());
                        this.issues = issues;
                        this.activities = activities;
                    }
                    Err(_) => {
                        this.issue = None;
                        this.activity = None;
                        this.error = Some(tr(cx, "error_loading_issues_activities"));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// A remembered project keeps showing even when it has no open issue left.
    fn show_choices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.as_ref();
        self.project_choice
            .show(&self.projects, project, project.map(|p| p.id), window, cx);
        let issue = self.issue.as_ref().map(|i| i.id);
        self.issue_choice
            .show(&self.issues, None, issue, window, cx);
        let activity = self.activity.as_ref().map(|a| a.id);
        self.activity_choice
            .show(&self.activities, None, activity, window, cx);
    }

    fn choice_looks(&self, cx: &Context<Self>) -> [ChoiceLook; 3] {
        let no_project = self.project.is_none();
        let look =
            |label: &str, prompt: &str, loading: bool, empty: &'static str, disabled: bool| {
                ChoiceLook {
                    label: tr(cx, label),
                    placeholder: choice_placeholder(loading, prompt, cx),
                    empty,
                    disabled,
                    error: false,
                    loading,
                }
            };
        [
            look(
                "project_label",
                "select_project_placeholder",
                self.loading_projects,
                "no_projects",
                false,
            ),
            look(
                "issue_label",
                "select_issue_placeholder",
                self.loading_details,
                "no_issues_available",
                no_project,
            ),
            look(
                "activity_label",
                "select_activity_placeholder",
                self.loading_details,
                "no_activities",
                no_project,
            ),
        ]
    }

    pub(crate) fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.savable_target() {
            cx.emit(AbsenceMappingEvent::Saved(target));
        }
    }

    #[cfg(test)]
    pub(crate) fn project_dropdown(&self) -> gpui::Entity<super::kit::Choice<Project>> {
        self.project_choice.state.clone()
    }

    fn savable_target(&self) -> Option<AbsenceTarget> {
        self.target().filter(|_| !self.loading_details)
    }

    fn target(&self) -> Option<AbsenceTarget> {
        let (project, issue, activity) = (
            self.project.as_ref()?,
            self.issue.as_ref()?,
            self.activity.as_ref()?,
        );
        Some(AbsenceTarget {
            project_id: project.id,
            project_name: project.name.clone(),
            issue_id: issue.id,
            issue_subject: issue.subject.clone(),
            activity_id: activity.id,
            activity_name: activity.name.clone(),
        })
    }
}

impl Render for AbsenceMapping {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.show_choices(window, cx);
        let palette = theme(cx);
        let target = self.savable_target();
        let [project, issue, activity] = self.choice_looks(cx);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(dialog_title(trf(
                cx,
                "absence_mapping_title",
                &[self.leave_type.clone().into()],
            )))
            .child(div().body().child(tr(cx, "absence_mapping_hint")))
            .child(choice_field(
                "mapping-project",
                &self.project_choice,
                project,
                &palette,
                window,
                cx,
            ))
            .child(choice_field(
                "mapping-issue",
                &self.issue_choice,
                issue,
                &palette,
                window,
                cx,
            ))
            .child(choice_field(
                "mapping-activity",
                &self.activity_choice,
                activity,
                &palette,
                window,
                cx,
            ))
            .children(
                self.error
                    .clone()
                    .map(|error| div().caption().text_color(palette.danger).child(error)),
            )
            .child(dialog_actions([
                button(
                    "mapping-cancel",
                    tr(cx, "cancel"),
                    ButtonKind::Outlined,
                    true,
                    cx.listener(|_, _, _, cx| cx.emit(AbsenceMappingEvent::Dismissed)),
                )
                .into_any_element(),
                button(
                    "mapping-save",
                    tr(cx, "save"),
                    ButtonKind::Filled,
                    target.is_some(),
                    cx.listener(|this, _, _, cx| this.save(cx)),
                )
                .into_any_element(),
            ]))
    }
}
