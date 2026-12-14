//! A small in-memory Redmine for trying the app without a real server.
//!
//! `cargo run --example fake_redmine -- 8089` serves http://127.0.0.1:8089 and logs every request.
//! Like the real server, it truncates an entry that would take a day past its daily hours (7.5 h).
//! `FAKE_REDMINE_DELAY_MS=800` delays every answer, to see the app's loading states.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use jiff::ToSpan;
use jiff::civil::Date;
use serde_json::{Value, json};

const DAILY_HOURS: f64 = 7.5;

struct Entry {
    id: i64,
    date: Date,
    hours: f64,
    project: i64,
    issue: i64,
    activity: i64,
    comments: String,
}

struct State {
    entries: BTreeMap<i64, Entry>,
    next_id: i64,
}

const PROJECTS: [(i64, &str); 2] = [(1, "Projet Démo"), (2, "Support Client")];
const ACTIVITIES: [(i64, &str); 3] = [(8, "Développement"), (9, "Réunion"), (10, "Support")];
const ISSUES: [(i64, i64, &str); 4] = [
    (101, 1, "Écran de saisie des temps"),
    (102, 1, "Export mensuel"),
    (201, 2, "Ticket client urgent"),
    (202, 2, "Astreinte"),
];

fn project_name(id: i64) -> &'static str {
    PROJECTS.iter().find(|p| p.0 == id).map_or("?", |p| p.1)
}

fn activity_name(id: i64) -> &'static str {
    ACTIVITIES.iter().find(|a| a.0 == id).map_or("?", |a| a.1)
}

fn issue_json(id: i64) -> Value {
    let subject = ISSUES.iter().find(|i| i.0 == id).map_or("?", |i| i.2);
    let project = ISSUES.iter().find(|i| i.0 == id).map_or(0, |i| i.1);
    json!({ "id": id, "subject": subject, "project": { "id": project } })
}

fn entry_json(entry: &Entry) -> Value {
    json!({
        "id": entry.id,
        "spent_on": entry.date.to_string(),
        "hours": entry.hours,
        "project": { "id": entry.project, "name": project_name(entry.project) },
        "issue": { "id": entry.issue },
        "activity": { "id": entry.activity, "name": activity_name(entry.activity) },
        "comments": entry.comments,
    })
}

/// Full working days from the first of the month up to yesterday, with one day left short.
fn seed() -> State {
    let today = jiff::Zoned::now().date();
    let mut state = State {
        entries: BTreeMap::new(),
        next_id: 1000,
    };
    let mut day = today.first_of_month();
    while day < today {
        let weekday = day.weekday().to_monday_one_offset();
        if weekday <= 5 {
            let short = day.day() == 3;
            add(
                &mut state,
                day,
                if short { 4.0 } else { 5.5 },
                1,
                101,
                8,
                "Développement de l'écran",
            );
            if !short {
                add(&mut state, day, 2.0, 2, 201, 10, "Support niveau 2");
            }
        }
        day = day.checked_add(1.day()).expect("date in range");
    }
    state
}

fn add(
    state: &mut State,
    date: Date,
    hours: f64,
    project: i64,
    issue: i64,
    activity: i64,
    comments: &str,
) -> i64 {
    let id = state.next_id;
    state.next_id += 1;
    let logged: f64 = state
        .entries
        .values()
        .filter(|e| e.date == date)
        .map(|e| e.hours)
        .sum();
    let kept = hours.min((DAILY_HOURS - logged).max(0.0));
    state.entries.insert(
        id,
        Entry {
            id,
            date,
            hours: kept,
            project,
            issue,
            activity,
            comments: comments.to_owned(),
        },
    );
    id
}

fn query(path: &str, name: &str) -> Option<String> {
    let query = path.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then(|| value.replace("%2C", ",").replace("%3A", ":"))
    })
}

fn route(state: &Mutex<State>, method: &str, target: &str, body: &str) -> (u16, String) {
    let path = target.split('?').next().unwrap_or("");
    let mut state = state.lock().unwrap();
    match (method, path) {
        ("GET", "/my/account.json") => (200, json!({ "user": {
            "id": 7, "login": "demo", "firstname": "Camille", "lastname": "Démo", "admin": false,
            "custom_fields": [{ "id": 27, "name": "Heures hebdo", "value": "37.5" }]
        }}).to_string()),
        ("GET", "/projects.json") => {
            let activities: Vec<Value> = ACTIVITIES.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect();
            let projects: Vec<Value> = PROJECTS
                .iter()
                .map(|(id, name)| json!({ "id": id, "name": name, "time_entry_activities": activities }))
                .collect();
            (200, json!({ "projects": projects, "total_count": projects.len() }).to_string())
        }
        ("GET", "/issues.json") => {
            let issues: Vec<Value> = if let Some(ids) = query(target, "issue_id") {
                ids.split(',').filter_map(|id| id.parse().ok()).map(issue_json).collect()
            } else if let Some(project) = query(target, "project_id").and_then(|p| p.parse::<i64>().ok()) {
                ISSUES.iter().filter(|i| i.1 == project).map(|i| issue_json(i.0)).collect()
            } else {
                ISSUES.iter().map(|i| issue_json(i.0)).collect()
            };
            (200, json!({ "issues": issues, "total_count": issues.len() }).to_string())
        }
        ("GET", p) if p.starts_with("/issues/") => {
            let id: i64 = p.trim_start_matches("/issues/").trim_end_matches(".json").parse().unwrap_or(0);
            (200, json!({ "issue": issue_json(id) }).to_string())
        }
        ("GET", "/time_entries.json") => {
            let from: Date = query(target, "from").and_then(|d| d.parse().ok()).unwrap_or(Date::MIN);
            let to: Date = query(target, "to").and_then(|d| d.parse().ok()).unwrap_or(Date::MAX);
            let entries: Vec<Value> =
                state.entries.values().filter(|e| e.date >= from && e.date <= to).map(entry_json).collect();
            (200, json!({ "time_entries": entries, "total_count": entries.len(), "offset": 0, "limit": 100 }).to_string())
        }
        ("POST", "/time_entries.json") => {
            let Ok(request) = serde_json::from_str::<Value>(body) else { return (400, String::new()) };
            let e = &request["time_entry"];
            let Some(date) = e["spent_on"].as_str().and_then(|d| d.parse::<Date>().ok()) else {
                return (422, json!({ "errors": ["Date is invalid"] }).to_string());
            };
            let sent = e["hours"].as_f64().unwrap_or(0.0);
            let id = add(&mut state, date, sent, e["project_id"].as_i64().unwrap_or(0), e["issue_id"].as_i64().unwrap_or(0),
                e["activity_id"].as_i64().unwrap_or(0), e["comments"].as_str().unwrap_or(""));
            // Redmine answers with the hours sent, even when it kept fewer.
            let mut answer = entry_json(&state.entries[&id]);
            answer["hours"] = json!(sent);
            (201, json!({ "time_entry": answer }).to_string())
        }
        ("PUT", p) if p.starts_with("/time_entries/") => {
            let id: i64 = p.trim_start_matches("/time_entries/").trim_end_matches(".json").parse().unwrap_or(0);
            let Ok(request) = serde_json::from_str::<Value>(body) else { return (400, String::new()) };
            let e = &request["time_entry"];
            let Some(entry) = state.entries.get_mut(&id) else { return (404, String::new()) };
            entry.hours = e["hours"].as_f64().unwrap_or(entry.hours);
            entry.comments = e["comments"].as_str().unwrap_or("").to_owned();
            entry.issue = e["issue_id"].as_i64().unwrap_or(entry.issue);
            entry.activity = e["activity_id"].as_i64().unwrap_or(entry.activity);
            entry.project = e["project_id"].as_i64().unwrap_or(entry.project);
            entry.date = e["spent_on"].as_str().and_then(|d| d.parse().ok()).unwrap_or(entry.date);
            (204, String::new())
        }
        ("DELETE", p) if p.starts_with("/time_entries/") => {
            let id: i64 = p.trim_start_matches("/time_entries/").trim_end_matches(".json").parse().unwrap_or(0);
            match state.entries.remove(&id) {
                Some(_) => (204, String::new()),
                None => (404, String::new()),
            }
        }
        _ => (404, String::new()),
    }
}

fn serve(stream: TcpStream, state: Arc<Mutex<State>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut parts = request_line.split_whitespace();
    let (method, target) = (
        parts.next().unwrap_or("").to_owned(),
        parts.next().unwrap_or("").to_owned(),
    );
    let mut length = 0;
    let mut has_key = false;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(value) = lower.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
        has_key |= lower.starts_with("x-redmine-api-key:");
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let body = String::from_utf8_lossy(&body);
    if let Some(delay) = std::env::var("FAKE_REDMINE_DELAY_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
    {
        std::thread::sleep(std::time::Duration::from_millis(delay));
    }
    let (status, answer) = if has_key {
        route(&state, &method, &target, &body)
    } else {
        (401, String::new())
    };
    println!(
        "{method} {target} -> {status}{}",
        if body.is_empty() {
            String::new()
        } else {
            format!(" {body}")
        }
    );
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
        answer.len()
    )?;
    stream.flush()
}

fn main() {
    let port = std::env::args().nth(1).unwrap_or_else(|| "8089".to_owned());
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).expect("port free");
    println!("fake Redmine on http://127.0.0.1:{port}");
    let state = Arc::new(Mutex::new(seed()));
    for stream in listener.incoming().flatten() {
        let state = state.clone();
        std::thread::spawn(move || {
            if let Err(error) = serve(stream, state) {
                eprintln!("connection failed: {error}");
            }
        });
    }
}
