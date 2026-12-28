//! The entry and absence journeys driven through the real views and key bindings, against a fake Redmine and Lucca.

use std::sync::{Arc, Mutex};

use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::*;
use crate::config::prefs::MemoryStore;
use crate::domain::calendar::{is_business_day, iso_day};
use crate::domain::{Activity, Issue, Project};
use crate::http::fake::{FakeTransport, ok, status};
use crate::http::{Method, Request, Response, TransportError};
use crate::lucca::LuccaClient;
use crate::lucca::import::{AbsenceTarget, AbsenceTargets};
use crate::lucca::model::{LuccaCookie, LuccaSession};
use crate::lucca::session::SessionStore;
use crate::lucca::targets::{load_targets, save_targets};
use crate::ui::absences::AbsencesDialog;

#[derive(Default)]
struct Server {
    entries: Vec<Value>,
    next_id: i64,
    refuse_writes: bool,
    refused_day: Option<String>,
    month_reads_fail: bool,
    unreachable: bool,
}

fn entries_page(server: &Server, request: &Request) -> String {
    let (from, to) = (request.query("from").unwrap(), request.query("to").unwrap());
    let entries: Vec<&Value> = server
        .entries
        .iter()
        .filter(|entry| {
            let day = entry["spent_on"].as_str().unwrap();
            from.as_str() <= day && day <= to.as_str()
        })
        .collect();
    json!({ "time_entries": entries, "total_count": entries.len() }).to_string()
}

fn answer(server: &Mutex<Server>, request: &Request) -> Result<Response, TransportError> {
    let mut server = server.lock().unwrap();
    if server.unreachable {
        return Err(TransportError::Connection("connection refused".into()));
    }
    match (request.method, request.path()) {
        (Method::Get, "/my/account.json") => ok(r#"{"user":{"id":7,"login":"demo","firstname":"Camille","lastname":"Démo"}}"#),
        (Method::Get, "/projects.json") => ok(json!({ "projects": [
            { "id": 1, "name": "Projet Démo", "time_entry_activities": [{ "id": 8, "name": "Développement" }, { "id": 9, "name": "Réunion" }] },
            { "id": 2, "name": "Support Client", "time_entry_activities": [{ "id": 8, "name": "Développement" }, { "id": 9, "name": "Réunion" }] },
        ], "total_count": 2 }).to_string()),
        (Method::Get, "/issues.json") if request.query("project_id").is_none() && request.query("issue_id").is_none() => ok(json!({ "issues": [
            { "id": 101, "subject": "Écran", "project": { "id": 1 } },
            { "id": 201, "subject": "Ticket urgent", "project": { "id": 2 } },
            { "id": 202, "subject": "Astreinte", "project": { "id": 2 } },
        ], "total_count": 3 }).to_string()),
        (Method::Get, "/issues.json") => {
            let issues = match request.query("project_id").as_deref() {
                Some("1") => json!([{ "id": 101, "subject": "Écran" }]),
                Some("2") => json!([{ "id": 201, "subject": "Ticket urgent" }, { "id": 202, "subject": "Astreinte" }]),
                _ => json!([{ "id": 202, "subject": "Astreinte" }]),
            };
            ok(json!({ "issues": issues, "total_count": issues.as_array().unwrap().len() }).to_string())
        }
        (Method::Get, "/issues/202.json") => ok(r#"{"issue":{"id":202,"subject":"Astreinte"}}"#),
        (Method::Get, "/time_entries.json") if server.month_reads_fail => status(500, "boom"),
        (Method::Get, "/time_entries.json") => ok(entries_page(&server, request)),
        (Method::Post, "/time_entries.json") if server.refuse_writes => status(422, r#"{"errors":["Ticket is closed"]}"#),
        (Method::Post, "/time_entries.json") => {
            let sent: Value = serde_json::from_str(request.body.as_deref().unwrap()).unwrap();
            let e = &sent["time_entry"];
            if server.refused_day.as_deref() == e["spent_on"].as_str() {
                return status(422, r#"{"errors":["Ticket is closed"]}"#);
            }
            server.next_id += 1;
            let entry = json!({
                "id": server.next_id, "spent_on": e["spent_on"], "hours": e["hours"], "comments": e["comments"],
                "project": { "id": e["project_id"], "name": "Support Client" },
                "issue": { "id": e["issue_id"], "subject": "Astreinte" },
                "activity": { "id": e["activity_id"], "name": "Réunion" },
            });
            server.entries.push(entry.clone());
            status(201, json!({ "time_entry": entry }).to_string())
        }
        (Method::Put, path) => {
            let id = entry_id(path);
            let sent: Value = serde_json::from_str(request.body.as_deref().unwrap()).unwrap();
            if let Some(entry) = server.entries.iter_mut().find(|entry| entry["id"] == id) {
                entry["hours"] = sent["time_entry"]["hours"].clone();
                entry["comments"] = sent["time_entry"]["comments"].clone();
            }
            status(204, "")
        }
        (Method::Delete, path) => {
            let id = entry_id(path);
            server.entries.retain(|entry| entry["id"] != id);
            status(204, "")
        }
        other => panic!("unexpected request {other:?}"),
    }
}

fn entry_id(path: &str) -> i64 {
    path.trim_start_matches("/time_entries/")
        .trim_end_matches(".json")
        .parse()
        .unwrap()
}

struct Journey {
    view: Entity<MainView>,
    transport: Arc<FakeTransport>,
    server: Arc<Mutex<Server>>,
}

fn open(cx: &mut TestAppContext) -> (Journey, &mut VisualTestContext) {
    open_with(
        cx,
        LuccaClient::new(),
        SessionStore::in_memory(),
        &AbsenceTargets::new(),
    )
}

fn open_with<'a>(
    cx: &'a mut TestAppContext,
    lucca: LuccaClient,
    sessions: SessionStore,
    targets: &AbsenceTargets,
) -> (Journey, &'a mut VisualTestContext) {
    open_on(cx, Server::default(), lucca, sessions, targets)
}

fn open_on<'a>(
    cx: &'a mut TestAppContext,
    server: Server,
    lucca: LuccaClient,
    sessions: SessionStore,
    targets: &AbsenceTargets,
) -> (Journey, &'a mut VisualTestContext) {
    let server = Arc::new(Mutex::new(Server {
        next_id: 500,
        ..server
    }));
    let handler_state = server.clone();
    let transport = Arc::new(FakeTransport::new(move |request| {
        answer(&handler_state, request)
    }));
    let client = Arc::new(RedmineClient::with_transport(
        "http://redmine.test",
        "key",
        transport.clone(),
    ));
    let preferences = MemoryStore::with(&[
        ("redmine.uri", "http://redmine.test"),
        ("redmine.apiKey", "key"),
    ]);
    save_targets(&preferences, targets).unwrap();
    let store = Arc::new(ConfigStore::new(Box::new(preferences), Box::new(|_| None)));
    let (view, cx) = crate::ui::open_in_window(cx, |window, cx| {
        MainView::new(
            store,
            client,
            Arc::new(lucca),
            Arc::new(sessions),
            window,
            cx,
        )
    });
    (
        Journey {
            view,
            transport,
            server,
        },
        cx,
    )
}

fn first_working_day() -> Date {
    let month = YearMonth::current();
    crate::domain::calendar::days(month.first_day(), month.last_day())
        .find(|day| is_business_day(*day, &[]))
        .unwrap()
}

fn posted(journey: &Journey) -> Vec<Value> {
    journey
        .transport
        .recorded()
        .iter()
        .filter(|request| request.method == Method::Post)
        .map(|request| serde_json::from_str(request.body.as_deref().unwrap()).unwrap())
        .collect()
}

fn type_new_entry(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("supp");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("tab down enter");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("réu");
    cx.simulate_keystrokes("enter tab");
    cx.simulate_input("7,5");
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("Point d'équipe");
    cx.run_until_parked();
}

fn save_keystroke() -> &'static str {
    crate::ui::secondary("s")
}

#[gpui::test]
fn a_new_entry_typed_from_the_keyboard_is_created_on_the_first_incomplete_day(
    cx: &mut TestAppContext,
) {
    let (journey, cx) = open(cx);
    let day = first_working_day();
    let form = journey.view.read_with(cx, |view, _| view.form.clone());
    assert_eq!(
        day,
        form.read_with(cx, |form, _| form.draft().date),
        "the form opens on the first incomplete day"
    );

    type_new_entry(cx);
    let draft = form.read_with(cx, |form, _| form.draft().clone());
    assert_eq!(Some(2), draft.project.map(|p| p.id));
    assert_eq!(Some(202), draft.issue.map(|i| i.id));
    assert_eq!(Some(9), draft.activity.map(|a| a.id));
    assert_eq!(
        ("7,5", "Point d'équipe"),
        (draft.hours.as_str(), draft.comments.as_str())
    );

    cx.simulate_keystrokes(save_keystroke());
    cx.run_until_parked();

    assert_eq!(
        vec![json!({ "time_entry": {
            "id": null, "spent_on": day.to_string(), "hours": 7.5, "activity_id": 9, "project_id": 2,
            "issue_id": 202, "comments": "Point d'équipe"
        }})],
        posted(&journey)
    );
    journey.view.read_with(cx, |view, cx| {
        assert_eq!(
            1,
            view.entries.len(),
            "the month is read again after the save"
        );
        assert_eq!(
            day, view.selected_date,
            "the day just filled stays selected"
        );
        assert_eq!(
            Some(501),
            view.form.read(cx).editing_id(),
            "the form opens the created entry"
        );
        assert!(
            view.toasts
                .iter()
                .any(|toast| toast.kind == ToastKind::Success
                    && toast.text == "Saisie de temps créée avec succès")
        );
    });
}

#[gpui::test]
fn the_month_view_shows_an_entry_whose_details_close_on_escape(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    type_new_entry(cx);
    cx.simulate_keystrokes(save_keystroke());
    cx.run_until_parked();

    journey.view.update(cx, |view, cx| {
        view.view_mode = ViewMode::Month;
        let entry = view.entries[0].clone();
        view.dialog = Some(Dialog::EntryDetails(entry));
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    journey.view.read_with(cx, |view, _| {
        assert!(view.dialog.is_none(), "Escape closes the details");
        assert_eq!(ViewMode::Month, view.view_mode, "the month view stays");
    });
}

#[gpui::test]
fn days_picked_in_the_month_view_get_one_entry_per_working_day(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    type_new_entry(cx);
    let month = YearMonth::current();
    let working: Vec<Date> = crate::domain::calendar::days(month.first_day(), month.last_day())
        .filter(|day| is_business_day(*day, &[]))
        .collect();
    let (from, to) = (working[0], working[3]);

    journey.view.update(cx, |view, cx| {
        view.view_mode = ViewMode::Month;
        view.start_day_selection(to, false, cx);
        view.extend_day_selection(from, true, cx);
        view.finish_day_selection(cx);
    });
    cx.run_until_parked();
    journey.view.read_with(cx, |view, _| {
        assert_eq!(
            Some((from, to)),
            view.days_panel,
            "dragging backwards still orders the days"
        );
    });

    cx.simulate_keystrokes(save_keystroke());
    cx.run_until_parked();

    let mut dates: Vec<String> = posted(&journey)
        .iter()
        .map(|body| body["time_entry"]["spent_on"].as_str().unwrap().to_owned())
        .collect();
    dates.sort();
    assert_eq!(
        working[0..=3]
            .iter()
            .map(|day| day.to_string())
            .collect::<Vec<_>>(),
        dates
    );
    journey.view.read_with(cx, |view, _| {
        assert_eq!(
            None, view.days_panel,
            "the form closes once the range is saved"
        );
        assert_eq!(4, view.entries.len());
    });
}

#[gpui::test]
fn weekends_cannot_be_picked_in_the_month_view(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let month = YearMonth::current();
    let all: Vec<Date> =
        crate::domain::calendar::days(month.first_day(), month.last_day()).collect();
    let saturday = *all.iter().find(|day| iso_day(**day) == 6).unwrap();
    let working = first_working_day();

    journey.view.update(cx, |view, cx| {
        view.view_mode = ViewMode::Month;
        view.start_day_selection(saturday, false, cx);
        assert!(!view.selecting_days, "a weekend day starts nothing");
        view.start_day_selection(working, false, cx);
        view.extend_day_selection(saturday, true, cx);
        view.finish_day_selection(cx);
    });
    cx.run_until_parked();

    journey.view.read_with(cx, |view, _| {
        assert_eq!(
            Some((working, working)),
            view.days_panel,
            "dragging onto a weekend keeps the last working day reached"
        );
    });
}

#[gpui::test]
fn the_details_of_a_day_close_on_escape(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    type_new_entry(cx);
    cx.simulate_keystrokes(save_keystroke());
    cx.run_until_parked();

    journey.view.update(cx, |view, cx| {
        view.view_mode = ViewMode::Month;
        view.dialog = Some(Dialog::DayDetails(view.entries[0].date));
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    journey
        .view
        .read_with(cx, |view, _| assert!(view.dialog.is_none()));
}

#[gpui::test]
fn editing_the_created_entry_sends_an_update(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    type_new_entry(cx);
    cx.simulate_keystrokes(save_keystroke());
    cx.run_until_parked();

    // The date field has the focus again; Tab passes its Today button. Each dropdown opens as it is reached, and
    // Escape closes it.
    cx.simulate_keystrokes("tab tab escape tab escape tab escape tab");
    cx.simulate_keystrokes(crate::ui::secondary("a"));
    cx.simulate_input("6");
    cx.run_until_parked();
    let form = journey.view.read_with(cx, |view, _| view.form.clone());
    assert!(form.read_with(cx, |form, _| form.has_changes()));
    cx.simulate_keystrokes(save_keystroke());
    cx.run_until_parked();

    let put = journey
        .transport
        .recorded()
        .into_iter()
        .find(|request| request.method == Method::Put)
        .expect("an update");
    assert_eq!("/time_entries/501.json", put.path());
    let body: Value = serde_json::from_str(put.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        (json!(501), json!(6.0)),
        (
            body["time_entry"]["id"].clone(),
            body["time_entry"]["hours"].clone()
        )
    );
    assert_eq!(
        json!(6.0),
        journey.server.lock().unwrap().entries[0]["hours"]
    );
    journey.view.read_with(cx, |view, cx| {
        assert_eq!(Hours::of(6.0), view.entries[0].hours);
        assert!(
            view.toasts
                .iter()
                .any(|toast| toast.text == "Saisie de temps mise à jour avec succès")
        );
        assert!(!view.form.read(cx).has_changes());
    });
}

#[gpui::test]
fn a_refused_entry_is_a_toast_and_the_form_keeps_what_was_typed(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    journey.server.lock().unwrap().refuse_writes = true;
    type_new_entry(cx);
    cx.simulate_keystrokes(save_keystroke());
    cx.run_until_parked();

    journey.view.read_with(cx, |view, cx| {
        assert!(
            view.dialog.is_none(),
            "a validation error is not a connection error"
        );
        assert!(
            view.toasts
                .iter()
                .any(|toast| toast.kind == ToastKind::Error
                    && toast.text.contains("Validation error"))
        );
        let form = view.form.read(cx);
        assert!(form.has_changes());
        assert_eq!("Point d'équipe", form.draft().comments);
    });
}

#[gpui::test]
fn escape_on_a_typed_entry_asks_before_dropping_it(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    type_new_entry(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let form = journey.view.read_with(cx, |view, _| view.form.clone());
    assert!(
        form.read_with(cx, |form, _| form.has_pending_switch()),
        "the discard dialog is shown"
    );
    assert!(form.read_with(cx, |form, _| form.has_changes()));
    form.update(cx, |form, cx| form.discard_and_continue(cx));
    assert!(!form.read_with(cx, |form, _| form.has_changes()));
    assert!(posted(&journey).is_empty());
}

fn fake_lucca(day: Date) -> LuccaClient {
    let items = [true, false].map(|is_am| json!({
        "date": day.to_string(), "isAM": is_am,
        "leaveAccount": { "id": 1, "name": "CP" }, "leavePeriod": { "id": 1, "isConfirmed": true },
    }));
    let leaves = json!({ "data": { "items": items } }).to_string();
    LuccaClient::with_transport(
        "http://lucca.test",
        Arc::new(FakeTransport::new(move |request| match request.path() {
            "/api/v3/leaves" => ok(leaves.clone()),
            "/timmi-absences/api/planning/v1.0/userDates" => ok("[]"),
            other => panic!("unexpected Lucca request {other}"),
        })),
    )
}

fn signed_in() -> SessionStore {
    let sessions = SessionStore::in_memory();
    sessions
        .save(&LuccaSession {
            user_id: 42,
            cookies: vec![LuccaCookie {
                name: "authToken".into(),
                value: "abc".into(),
            }],
        })
        .unwrap();
    sessions
}

fn leave_targets() -> AbsenceTargets {
    AbsenceTargets::from([(
        "CP".to_owned(),
        AbsenceTarget {
            project_id: 2,
            project_name: "Support Client".into(),
            issue_id: 202,
            issue_subject: "Astreinte".into(),
            activity_id: 9,
            activity_name: "Réunion".into(),
        },
    )])
}

fn absences_dialog(journey: &Journey, cx: &mut VisualTestContext) -> Entity<AbsencesDialog> {
    journey.view.read_with(cx, |view, _| match &view.dialog {
        Some(Dialog::Absences(dialog)) => dialog.clone(),
        _ => panic!("the absences dialog is not open"),
    })
}

#[gpui::test]
fn a_lucca_leave_mapped_to_an_issue_is_imported_as_a_full_day(cx: &mut TestAppContext) {
    let day = first_working_day();
    let (journey, cx) = open_with(cx, fake_lucca(day), signed_in(), &leave_targets());

    journey
        .view
        .update_in(cx, |view, window, cx| view.open_absences(window, cx));
    cx.run_until_parked();
    let dialog = absences_dialog(&journey, cx);
    dialog.read_with(cx, |dialog, _| {
        let keys: Vec<String> = dialog.selected_keys();
        assert_eq!(
            vec![format!("{day}|issue:202/activity:9")],
            keys,
            "a new absence is ticked by default"
        );
    });

    dialog.update(cx, |dialog, cx| dialog.import(cx));
    cx.run_until_parked();

    assert_eq!(
        vec![json!({ "time_entry": {
            "id": null, "spent_on": day.to_string(), "hours": 7.5, "activity_id": 9, "project_id": 2,
            "issue_id": 202, "comments": "CP — Journée"
        }})],
        posted(&journey)
    );
    journey.view.read_with(cx, |view, _| {
        assert_eq!(
            1,
            view.entries.len(),
            "the month is read again after the import"
        );
    });
    dialog.read_with(cx, |dialog, _| {
        assert!(
            dialog.selected_keys().is_empty(),
            "the imported day is already entered"
        );
    });

    cx.simulate_keystrokes("escape");
    journey.view.read_with(cx, |view, cx| {
        assert!(view.dialog.is_none(), "escape closes the dialog");
        assert_eq!(
            vec![202],
            view.form.read(cx).absence_issue_ids(),
            "the form knows the absence issues"
        );
    });
}

#[gpui::test]
fn without_a_lucca_session_the_dialog_asks_to_sign_in(cx: &mut TestAppContext) {
    let (journey, cx) = open_with(
        cx,
        fake_lucca(first_working_day()),
        SessionStore::in_memory(),
        &leave_targets(),
    );

    journey
        .view
        .update_in(cx, |view, window, cx| view.open_absences(window, cx));
    cx.run_until_parked();

    let dialog = absences_dialog(&journey, cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.is_signed_out());
    });
}

#[gpui::test]
fn a_leave_type_mapped_from_the_dialog_is_saved_and_offered_for_import(cx: &mut TestAppContext) {
    let day = first_working_day();
    let (journey, cx) = open_with(cx, fake_lucca(day), signed_in(), &AbsenceTargets::new());
    journey
        .view
        .update_in(cx, |view, window, cx| view.open_absences(window, cx));
    cx.run_until_parked();
    let dialog = absences_dialog(&journey, cx);
    assert!(
        dialog.read_with(cx, |dialog, _| dialog.selected_keys().is_empty()),
        "an unmapped leave cannot be imported"
    );

    cx.update(|window, cx| {
        dialog.update(cx, |dialog, cx| dialog.edit_target("CP".into(), window, cx))
    });
    cx.run_until_parked();
    let mapping = dialog
        .read_with(cx, |dialog, _| dialog.mapping())
        .expect("the mapping dialog is open");
    let projects = mapping.read_with(cx, |mapping, _| mapping.project_dropdown());
    cx.update(|window, cx| window.focus(&projects.focus_handle(cx), cx));
    cx.simulate_input("supp");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("tab down enter tab");
    cx.simulate_input("réu");
    cx.simulate_keystrokes("enter");
    mapping.update(cx, |mapping, cx| mapping.save(cx));
    cx.run_until_parked();

    assert!(
        dialog.read_with(cx, |dialog, _| dialog.mapping().is_none()),
        "saving closes the mapping dialog"
    );
    assert_eq!(
        vec![format!("{day}|issue:202/activity:9")],
        dialog.read_with(cx, |dialog, _| dialog.selected_keys()),
        "the newly mapped leave is ticked for import"
    );
    let saved = journey
        .view
        .read_with(cx, |view, _| load_targets(view.store.preferences()));
    assert_eq!(leave_targets(), saved);
}

fn support_entry(date: Date) -> TimeEntry {
    TimeEntry {
        id: None,
        date,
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
        comments: Some("Point d'équipe".into()),
    }
}

// Sorted: the test server lists entries in the order their concurrent POSTs reached it.
fn shown_days(journey: &Journey, cx: &mut VisualTestContext) -> Vec<Date> {
    let mut days: Vec<Date> = journey.view.read_with(cx, |view, _| {
        view.entries.iter().map(|entry| entry.date).collect()
    });
    days.sort();
    days
}

#[gpui::test]
fn a_save_finishing_after_a_month_change_leaves_that_month_shown(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let next = YearMonth::current().plus_months(1);
    let next_month_entry = json!({
        "id": 400, "spent_on": next.first_day().to_string(), "hours": 2.0, "comments": "",
        "project": { "id": 1, "name": "Projet Démo" }, "issue": { "id": 101, "subject": "Écran" },
        "activity": { "id": 8, "name": "Développement" },
    });
    journey
        .server
        .lock()
        .unwrap()
        .entries
        .push(next_month_entry);

    journey.view.update(cx, |view, cx| {
        view.save_entry(support_entry(first_working_day()), cx);
        view.change_month(next, cx);
    });
    cx.run_until_parked();

    assert_eq!(1, posted(&journey).len());
    assert_eq!(vec![next.first_day()], shown_days(&journey, cx));
}

#[gpui::test]
fn copies_created_before_one_is_refused_are_listed(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let month = YearMonth::current();
    let days: Vec<Date> = crate::domain::calendar::days(month.first_day(), month.last_day())
        .filter(|day| is_business_day(*day, &[]))
        .take(3)
        .collect();
    journey.server.lock().unwrap().refused_day = Some(days[1].to_string());

    journey.view.update(cx, |view, cx| {
        let target = DuplicateTarget::Range {
            from: days[0],
            to: days[2],
        };
        view.duplicate_entry(support_entry(days[0]), target, cx);
    });
    cx.run_until_parked();

    assert_eq!(vec![days[0], days[2]], shown_days(&journey, cx));
}

#[gpui::test]
fn an_error_while_settings_are_open_keeps_them_open(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    journey
        .view
        .update_in(cx, |view, window, cx| view.open_settings(window, cx));
    journey.server.lock().unwrap().month_reads_fail = true;

    journey
        .view
        .update(cx, |view, cx| view.load_entries(view.month, cx));
    cx.run_until_parked();

    journey.view.read_with(cx, |view, _| {
        assert!(
            matches!(view.dialog, Some(Dialog::Config(_))),
            "the settings stay open"
        );
        assert!(!view.toasts.is_empty(), "the error is still shown");
    });
}

#[gpui::test]
fn in_a_narrow_window_an_entry_picked_from_the_list_opens_in_the_form_pane(
    cx: &mut TestAppContext,
) {
    let (journey, cx) = open(cx);
    cx.simulate_resize(gpui::size(px(600.), px(800.)));
    cx.run_until_parked();
    assert_eq!(Layout::Narrow, cx.update(|window, _| Layout::of(window)));
    let entry = TimeEntry {
        id: Some(42),
        ..support_entry(first_working_day())
    };
    journey
        .view
        .read_with(cx, |view, _| assert_eq!(Pane::List, view.pane));

    journey
        .view
        .update(cx, |view, cx| view.leave(Leave::Select(entry), cx));
    cx.run_until_parked();

    journey.view.read_with(cx, |view, cx| {
        assert_eq!(Pane::Form, view.pane);
        assert_eq!(Some(42), view.form.read(cx).editing_id());
    });
}

#[gpui::test]
fn a_refresh_read_for_another_user_does_not_replace_the_list(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let read_as_self = journey.view.read_with(cx, |view, _| view.list_scope());
    let other = colleague("dautre");
    journey.view.update(cx, |view, cx| {
        view.leave(Leave::Impersonate(Some(other)), cx)
    });
    cx.run_until_parked();
    let shown = shown_days(&journey, cx);

    let saved = TimeEntry {
        id: Some(77),
        ..support_entry(first_working_day())
    };
    journey.view.update(cx, |view, cx| {
        view.entry_saved(saved.clone(), true, read_as_self, Ok(vec![saved]), None, cx)
    });

    assert_eq!(shown, shown_days(&journey, cx));
}

#[gpui::test]
fn the_keyboard_stays_in_a_dialog_until_it_closes(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let month = journey.view.read_with(cx, |view, _| view.month);
    let focused_before = cx.update(|window, cx| window.focused(cx));
    assert!(focused_before.is_some());
    let entry = TimeEntry {
        id: Some(42),
        ..support_entry(first_working_day())
    };
    journey.view.update(cx, |view, cx| {
        view.dialog = Some(Dialog::ConfirmDelete(entry));
        cx.notify();
    });
    cx.run_until_parked();

    cx.simulate_keystrokes("alt-right tab tab tab tab 5");
    cx.run_until_parked();

    let dialog_focus = journey
        .view
        .read_with(cx, |view, _| view.dialog_focus.clone());
    assert!(cx.update(|window, cx| dialog_focus.contains_focused(window, cx)));
    journey.view.read_with(cx, |view, cx| {
        assert_eq!(month, view.month);
        assert!(!view.form.read(cx).has_changes());
    });

    journey.view.update(cx, |view, cx| {
        view.dialog = None;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(focused_before, cx.update(|window, cx| window.focused(cx)));
}

fn colleague(login: &str) -> User {
    User {
        id: 8,
        first_name: "Dominique".into(),
        last_name: "Autre".into(),
        login: login.into(),
        admin: false,
    }
}

#[gpui::test]
fn the_user_does_not_change_while_an_entry_is_being_written(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    journey.view.update(cx, |view, cx| {
        view.leave(Leave::Impersonate(Some(colleague("alice"))), cx)
    });
    cx.run_until_parked();

    journey.view.update(cx, |view, cx| {
        view.save_entry(support_entry(first_working_day()), cx);
        view.leave(Leave::Impersonate(Some(colleague("bob"))), cx);
    });
    cx.run_until_parked();

    let written_as: Vec<Option<String>> = journey
        .transport
        .recorded()
        .iter()
        .filter(|request| request.method == Method::Post)
        .map(|request| {
            request
                .header_value("X-Redmine-Switch-User")
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(vec![Some("alice".to_owned())], written_as);
    let shown_user = journey
        .view
        .read_with(cx, |view, _| view.impersonated_login());
    assert_eq!(Some("alice".to_owned()), shown_user);
}

fn saved_entry(journey: &Journey, cx: &mut VisualTestContext) -> TimeEntry {
    journey.view.update(cx, |view, cx| {
        view.save_entry(support_entry(first_working_day()), cx)
    });
    cx.run_until_parked();
    journey.view.read_with(cx, |view, _| {
        view.entries
            .iter()
            .find(|entry| entry.date == first_working_day())
            .cloned()
            .unwrap()
    })
}

fn checked(journey: &Journey, cx: &mut VisualTestContext) -> Vec<i32> {
    journey
        .view
        .read_with(cx, |view, _| view.selected_ids.iter().copied().collect())
}

#[gpui::test]
fn a_checked_entry_deleted_on_its_own_leaves_the_selection(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let entry = saved_entry(&journey, cx);
    journey.view.update(cx, |view, cx| {
        view.selected_ids.insert(entry.id.unwrap());
        view.delete_entry(entry, cx);
    });
    cx.run_until_parked();

    assert!(checked(&journey, cx).is_empty());
}

#[gpui::test]
fn pointing_the_settings_at_another_redmine_clears_the_selection(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let entry = saved_entry(&journey, cx);
    journey.view.update(cx, |view, cx| {
        view.selected_ids.insert(entry.id.unwrap());
        let config = Config {
            redmine_uri: "http://other.test".into(),
            ..view.config.clone()
        };
        view.config_saved(config, true, cx);
    });

    assert!(checked(&journey, cx).is_empty());
}

#[gpui::test]
fn a_save_after_a_failed_month_load_marks_the_month_as_loaded(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    journey.server.lock().unwrap().month_reads_fail = true;
    journey
        .view
        .update(cx, |view, cx| view.load_entries(view.month, cx));
    cx.run_until_parked();
    journey.server.lock().unwrap().month_reads_fail = false;

    saved_entry(&journey, cx);

    journey.view.read_with(cx, |view, _| {
        assert_eq!(Some(view.month), view.entries_month);
    });
}

#[gpui::test]
fn what_failed_while_redmine_was_unreachable_is_read_once_it_answers(cx: &mut TestAppContext) {
    let unreachable = Server {
        unreachable: true,
        ..Server::default()
    };
    let (journey, cx) = open_on(
        cx,
        unreachable,
        LuccaClient::new(),
        SessionStore::in_memory(),
        &AbsenceTargets::new(),
    );
    journey.server.lock().unwrap().unreachable = false;

    journey.view.update_in(cx, |view, window, cx| {
        view.dialog = None;
        view.next_month(&NextMonth, window, cx);
    });
    cx.run_until_parked();

    journey.view.read_with(cx, |view, cx| {
        assert_eq!(2, view.form.read(cx).projects().len());
        assert!(view.current_user.is_some());
    });
}

#[gpui::test]
fn escape_closes_the_help(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    journey
        .view
        .update_in(cx, |view, window, cx| view.open_help(window, cx));
    cx.run_until_parked();

    cx.simulate_keystrokes("escape");

    let shown = journey.view.read_with(cx, |view, _| view.dialog.is_some());
    assert!(!shown);
}

#[gpui::test]
fn escape_clears_a_help_search_before_closing_the_help(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    journey
        .view
        .update_in(cx, |view, window, cx| view.open_help(window, cx));
    cx.run_until_parked();
    let search = |cx: &mut VisualTestContext| {
        journey.view.read_with(cx, |view, cx| match &view.dialog {
            Some(Dialog::Help(help)) => help.read(cx).search_text(cx),
            _ => panic!("the help closed"),
        })
    };
    cx.simulate_input("rtt");
    assert_eq!("rtt", search(cx));

    cx.simulate_keystrokes("escape");

    assert_eq!("", search(cx));
    cx.simulate_keystrokes("escape");
    let shown = journey.view.read_with(cx, |view, _| view.dialog.is_some());
    assert!(!shown);
}

#[gpui::test]
fn escape_closes_the_settings_from_their_first_field(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    journey
        .view
        .update_in(cx, |view, window, cx| view.open_settings(window, cx));
    cx.run_until_parked();

    cx.simulate_keystrokes("escape");

    let shown = journey.view.read_with(cx, |view, _| view.dialog.is_some());
    assert!(!shown);
}

#[gpui::test]
fn a_duplicate_is_listed_even_when_the_list_cannot_be_read_again(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let entry = saved_entry(&journey, cx);
    journey.server.lock().unwrap().month_reads_fail = true;

    journey.view.update(cx, |view, cx| {
        view.duplicate_entry(entry, DuplicateTarget::SameDay, cx)
    });
    cx.run_until_parked();

    let on_the_day = journey.view.read_with(cx, |view, _| {
        let day = first_working_day();
        view.entries
            .iter()
            .filter(|entry| entry.date == day)
            .count()
    });
    assert_eq!(2, on_the_day);
}

fn team() -> Vec<User> {
    let user = |id, first_name: &str, last_name: &str, login: &str| User {
        id,
        first_name: first_name.into(),
        last_name: last_name.into(),
        login: login.into(),
        admin: id == 7,
    };
    vec![
        user(7, "Camille", "Démo", "demo"),
        user(8, "Dominique", "Autre", "dautre"),
        user(9, "Hélène", "Martin", "hmartin"),
    ]
}

fn open_user_switcher(journey: &Journey, cx: &mut VisualTestContext) {
    journey.view.update_in(cx, |view, window, cx| {
        view.current_user = Some(team()[0].clone());
        view.all_users = team();
        view.toggle_user_switcher(true, window, cx);
    });
    cx.run_until_parked();
}

fn acting_as(journey: &Journey, cx: &mut VisualTestContext) -> Option<String> {
    journey
        .view
        .read_with(cx, |view, _| view.impersonated_login())
}

fn switcher_is_open(journey: &Journey, cx: &mut VisualTestContext) -> bool {
    journey
        .view
        .read_with(cx, |view, _| view.user_switcher.is_some())
}

#[gpui::test]
fn a_colleague_found_without_accents_is_picked_with_enter(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    open_user_switcher(&journey, cx);

    cx.simulate_input("helene");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(Some("hmartin".to_owned()), acting_as(&journey, cx));
    assert!(!switcher_is_open(&journey, cx));
}

#[gpui::test]
fn the_arrows_move_through_the_users_and_back_to_oneself(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    open_user_switcher(&journey, cx);
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(Some("hmartin".to_owned()), acting_as(&journey, cx));

    open_user_switcher(&journey, cx);
    cx.simulate_keystrokes("down up enter");
    cx.run_until_parked();
    assert_eq!(None, acting_as(&journey, cx));
}

#[gpui::test]
fn enter_picks_nobody_when_the_search_finds_nobody(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    open_user_switcher(&journey, cx);

    cx.simulate_input("zzz");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(switcher_is_open(&journey, cx));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!switcher_is_open(&journey, cx));
    assert_eq!(None, acting_as(&journey, cx));
}

#[gpui::test]
fn a_bulk_edit_writes_its_change_to_every_checked_entry_only(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let first = saved_entry(&journey, cx);
    let second_day = next_weekday(first.date);
    journey.view.update(cx, |view, cx| {
        view.save_entry(support_entry(second_day), cx)
    });
    cx.run_until_parked();
    journey.view.update(cx, |view, cx| {
        view.save_entry(support_entry(next_weekday(second_day)), cx)
    });
    cx.run_until_parked();
    let second = journey.view.read_with(cx, |view, _| {
        view.entries
            .iter()
            .find(|entry| entry.date == second_day)
            .cloned()
            .unwrap()
    });

    journey.view.update(cx, |view, cx| {
        view.selected_ids
            .extend([first.id.unwrap(), second.id.unwrap()]);
        let change = BulkChange {
            hours: Some(Hours::of(3.5)),
            comments: Some("Revue de code".into()),
            ..BulkChange::default()
        };
        view.bulk_update(change, cx);
    });
    cx.run_until_parked();

    let written: Vec<Value> = journey
        .transport
        .recorded()
        .iter()
        .filter(|request| request.method == Method::Put)
        .map(|request| serde_json::from_str(request.body.as_deref().unwrap()).unwrap())
        .collect();
    assert_eq!(2, written.len());
    for body in &written {
        assert_eq!(json!(3.5), body["time_entry"]["hours"]);
        assert_eq!(json!("Revue de code"), body["time_entry"]["comments"]);
        assert_eq!(json!(202), body["time_entry"]["issue_id"]);
    }
    assert!(checked(&journey, cx).is_empty());
    let comments: Vec<Option<String>> = journey.view.read_with(cx, |view, _| {
        view.entries
            .iter()
            .map(|entry| entry.comments.clone())
            .collect()
    });
    assert_eq!(
        2,
        comments
            .iter()
            .filter(|c| c.as_deref() == Some("Revue de code"))
            .count()
    );
    assert_eq!(
        1,
        comments
            .iter()
            .filter(|c| c.as_deref() == Some("Point d'équipe"))
            .count()
    );
}

#[gpui::test]
fn a_found_update_stays_offered_when_a_later_check_fails(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let release = r#"{"tag_name":"v99.0.0","html_url":"https://example.test/releases/v99.0.0","body":"Notes","assets":[]}"#;
    let transport: Arc<dyn crate::http::Transport> =
        Arc::new(FakeTransport::new(move |_| ok(release)));
    journey
        .view
        .update(cx, |view, cx| view.start_update_checks(transport, cx));
    cx.run_until_parked();
    let offered = |cx: &mut VisualTestContext| {
        journey.view.read_with(cx, |view, _| {
            view.update.as_ref().map(|update| update.version.clone())
        })
    };
    assert_eq!(Some("99.0.0".to_owned()), offered(cx));

    journey.view.update(cx, |view, cx| {
        view.update_checked(Err(crate::update::CheckError::Status(403)), cx)
    });

    assert_eq!(Some("99.0.0".to_owned()), offered(cx));
    let warned = journey.view.read_with(cx, |view, _| {
        view.toasts
            .iter()
            .any(|toast| toast.kind == ToastKind::Warning)
    });
    assert!(warned);
}

#[gpui::test]
fn manual_update_checks_report_results_in_settings(cx: &mut TestAppContext) {
    let (journey, cx) = open(cx);
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let transport: Arc<dyn Transport> = Arc::new(FakeTransport::new(move |_| {
        match count.fetch_add(1, Ordering::SeqCst) {
            0 => ok(
                r#"{"tag_name":"v99.0.0","html_url":"https://example.test/release","assets":[]}"#,
            ),
            1 => status(403, "rate limited"),
            _ => status(404, "no releases"),
        }
    }));
    journey.view.update_in(cx, |view, window, cx| {
        view.start_update_checks(transport, cx);
        view.open_settings(window, cx);
    });
    let dialog = journey.view.read_with(cx, |view, _| match &view.dialog {
        Some(Dialog::Config(dialog)) => dialog.clone(),
        _ => panic!("settings are not open"),
    });
    let check = |cx: &mut VisualTestContext| {
        dialog.update(cx, |_, cx| cx.emit(ConfigDialogEvent::CheckForUpdates));
    };
    let status = |cx: &mut VisualTestContext| {
        dialog.read_with(cx, |dialog, _| dialog.update_check_status().clone())
    };

    check(cx);
    assert_eq!(UpdateCheckStatus::Checking, status(cx));
    cx.run_until_parked();
    assert_eq!(UpdateCheckStatus::Available("99.0.0".into()), status(cx));
    assert_eq!(1, calls.load(Ordering::SeqCst));

    check(cx);
    cx.run_until_parked();
    assert_eq!(UpdateCheckStatus::Failed, status(cx));
    assert_eq!(
        Some("99.0.0".to_owned()),
        journey.view.read_with(cx, |view, _| view
            .update
            .as_ref()
            .map(|u| u.version.clone()))
    );

    check(cx);
    cx.run_until_parked();
    assert_eq!(UpdateCheckStatus::NoUpdate, status(cx));
    assert_eq!(3, calls.load(Ordering::SeqCst));
}
