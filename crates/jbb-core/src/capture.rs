//! Quick capture: the fields Jira asks for to create a card of a type, and the body that creates
//! it. Each card goes with the id of the draft it came from ([`PROPERTY`]), so a creation whose
//! answer got lost can be told from anyone else's card.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::{adf, jira, model::looks_like_key};

/// The issue property holding the draft's id.
pub const PROPERTY: &str = "jbb.capture";

/// A user field's value meaning "me".
pub const ME: &str = "me";
/// A user field's value meaning "nobody" (empty: the field's default, or nobody without one).
pub const NOBODY: &str = "nobody";

/// How far before the sending the search for an unanswered creation starts, in minutes (clocks
/// apart, and Jira's own stamp).
const MARGIN_MIN: i64 = 1;

/// An issue type the project allows creating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kind {
    pub id: String,
    pub name: String,
    pub subtask: bool,
}

/// What the form offers for a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Text,
    /// Markdown, sent as ADF.
    LongText,
    /// One of these `(id, name)`.
    Choice(Vec<(String, String)>),
    /// Me ([`ME`]), nobody ([`NOBODY`], sent as `null`) or, left empty, the field's default.
    User,
    /// A card, by key.
    Parent,
    /// `AAAA-MM-DD`.
    Date,
    /// Only Jira's own form fills it.
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub id: String,
    pub name: String,
    pub input: Input,
    /// Jira refuses the card without it.
    pub required: bool,
    /// Jira fills it when the card is created without it.
    pub default: bool,
}

impl Field {
    /// Whether the form must fill it: required, and Jira won't.
    pub fn needed(&self) -> bool {
        self.required && !self.default
    }
}

/// The answer to a creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    /// The card's key.
    Created(String),
    /// Jira said no, or nothing was sent: the draft stays, with this message.
    Refused(String),
    /// Nobody can tell whether the card was created (and no search found it).
    Unsure(String),
}

/// A type from `createmeta/{project}/issuetypes`.
pub fn kind(v: &Value) -> Option<Kind> {
    Some(Kind { id: v["id"].as_str()?.to_owned(), name: v["name"].as_str()?.to_owned(), subtask: v["subtask"].as_bool().unwrap_or(false) })
}

/// A field from `createmeta/{project}/issuetypes/{id}`; `None` for the project and the type,
/// which the form sets itself.
pub fn field(v: &Value) -> Option<Field> {
    let id = v["fieldId"].as_str().or(v["key"].as_str())?;
    if matches!(id, "project" | "issuetype") {
        return None;
    }
    let schema = &v["schema"];
    let text = |k: &str| schema[k].as_str().unwrap_or_default();
    let custom = text("custom").rsplit(':').next().unwrap_or_default();
    let input = match (text("type"), text("system"), custom) {
        (_, "summary", _) => Input::Text,
        (_, "description" | "environment", _) => Input::LongText,
        (_, "parent", _) => Input::Parent,
        ("string", "", "textfield" | "url") => Input::Text,
        ("string", "", "textarea") => Input::LongText,
        ("user", ..) => Input::User,
        ("date", ..) => Input::Date,
        ("option" | "priority", ..) => {
            let options: Vec<_> = v["allowedValues"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|o| !o["disabled"].as_bool().unwrap_or(false))
                .filter_map(|o| Some((o["id"].as_str()?.to_owned(), o["value"].as_str().or(o["name"].as_str())?.to_owned())))
                .collect();
            if options.is_empty() { Input::Unsupported } else { Input::Choice(options) }
        }
        _ => Input::Unsupported,
    };
    let (required, default) = (v["required"].as_bool().unwrap_or(false), v["hasDefaultValue"].as_bool().unwrap_or(false));
    Some(Field { id: id.to_owned(), name: v["name"].as_str().unwrap_or(id).to_owned(), input, required, default })
}

/// The fields the form shows, in its order: the summary, the description, the parent and the
/// assignee when the type has them, then every other one Jira requires and won't fill.
pub fn form(all: Vec<Field>) -> Vec<Field> {
    const FIRST: [&str; 4] = ["summary", "description", "parent", "assignee"];
    let rank = |f: &Field| FIRST.iter().position(|id| *id == f.id).unwrap_or(FIRST.len());
    let mut shown: Vec<Field> = all.into_iter().filter(|f| FIRST.contains(&f.id.as_str()) || f.needed()).collect();
    shown.sort_by_key(rank); // stable: Jira's order among the rest
    shown
}

/// The first field Jira requires that only its own form fills.
pub fn blocker(fields: &[Field]) -> Option<&Field> {
    fields.iter().find(|f| f.needed() && f.input == Input::Unsupported)
}

/// The body of `POST /rest/api/3/issue`, or what's missing or wrong in `values` (by field id).
/// `me`: my account id; `draft`: the draft's id, kept in [`PROPERTY`].
pub fn body(project_id: &str, type_id: &str, fields: &[Field], values: &BTreeMap<String, String>, me: &str, draft: &str) -> Result<Value, String> {
    if let Some(f) = blocker(fields) {
        return Err(format!("Este tipo pede {}; crie no Jira.", f.name));
    }
    let mut out = Map::new();
    out.insert("project".into(), json!({ "id": project_id }));
    out.insert("issuetype".into(), json!({ "id": type_id }));
    for f in fields {
        let v = values.get(&f.id).map_or("", |v| v.trim());
        // A user field without a default, left empty, is nobody's: said so, since Jira may still
        // put someone there (a project lead it doesn't call a default).
        let nobody = v == NOBODY || (v.is_empty() && f.input == Input::User && !f.default);
        if f.input == Input::User && nobody {
            if f.required {
                return Err(format!("Escolha alguém em {}.", f.name));
            }
            out.insert(f.id.clone(), Value::Null);
            continue;
        }
        if v.is_empty() {
            if f.needed() {
                return Err(format!("Preencha {}.", f.name));
            }
            continue; // Jira's default, if it has one
        }
        let value = match &f.input {
            Input::Text => json!(v),
            Input::LongText => adf::from_markdown(v),
            Input::Choice(options) if options.iter().any(|(id, _)| id == v) => json!({ "id": v }),
            Input::Choice(_) => return Err(format!("Escolha {} de novo.", f.name)),
            Input::User if v == ME => json!({ "accountId": me }),
            Input::User => return Err(format!("Escolha {} de novo.", f.name)),
            Input::Parent => {
                let key = v.to_uppercase();
                if !looks_like_key(&key) {
                    return Err(format!("{}: “{v}” não é uma chave de card (ex.: ABC-123).", f.name));
                }
                json!({ "key": key })
            }
            Input::Date if date(v) => json!(v),
            Input::Date => return Err(format!("{}: escreva a data como AAAA-MM-DD.", f.name)),
            Input::Unsupported => continue,
        };
        out.insert(f.id.clone(), value);
    }
    Ok(json!({ "fields": out, "properties": [{ "key": PROPERTY, "value": draft }] }))
}

/// `AAAA-MM-DD`, a day that exists.
fn date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let num = |r: std::ops::Range<usize>| s.get(r).filter(|p| p.bytes().all(|c| c.is_ascii_digit())).and_then(|p| p.parse::<u32>().ok());
    let (Some(y), Some(m), Some(d)) = (num(0..4), num(5..7), num(8..10)) else { return false };
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&d)
}

/// Whether a creation that failed so may still have created the card: the connection broke, Jira
/// failed on its side, or it answered without saying which card.
pub fn unsure(e: &jira::Error) -> bool {
    matches!(e, jira::Error::Network(_) | jira::Error::Parse(_)) || matches!(e, jira::Error::Http(code, _) if *code >= 500)
}

/// The cards I created in `project` since `sent_ms` (less a margin), newest first, as of `now_ms`.
pub fn recent(project: &str, sent_ms: i64, now_ms: i64) -> String {
    let minutes = ((now_ms - sent_ms).max(0) + 59_999) / 60_000 + MARGIN_MIN;
    format!("project = {} AND reporter = currentUser() AND created >= \"-{minutes}m\" ORDER BY created DESC", jira::jql_quote(project))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(id: &str, schema: Value, required: bool) -> Value {
        json!({ "fieldId": id, "name": id.to_uppercase(), "required": required, "hasDefaultValue": false, "schema": schema })
    }

    #[test]
    fn fields_take_the_inputs_the_form_has() {
        let input = |v: Value| field(&v).map(|f| f.input);
        assert_eq!(input(meta("summary", json!({ "type": "string", "system": "summary" }), true)), Some(Input::Text));
        assert_eq!(input(meta("description", json!({ "type": "string", "system": "description" }), false)), Some(Input::LongText));
        assert_eq!(input(meta("parent", json!({ "type": "issuelink", "system": "parent" }), true)), Some(Input::Parent));
        assert_eq!(input(meta("assignee", json!({ "type": "user", "system": "assignee" }), false)), Some(Input::User));
        assert_eq!(input(meta("duedate", json!({ "type": "date", "system": "duedate" }), false)), Some(Input::Date));
        let tf = "com.atlassian.jira.plugin.system.customfieldtypes:textfield";
        assert_eq!(input(meta("customfield_1", json!({ "type": "string", "custom": tf }), true)), Some(Input::Text));
        let ta = "com.atlassian.jira.plugin.system.customfieldtypes:textarea";
        assert_eq!(input(meta("customfield_2", json!({ "type": "string", "custom": ta }), true)), Some(Input::LongText));
        let mut select = meta("customfield_3", json!({ "type": "option", "custom": "x:select" }), true);
        select["allowedValues"] = json!([{ "id": "1", "value": "Alta" }, { "id": "2", "value": "Velha", "disabled": true }]);
        assert_eq!(input(select), Some(Input::Choice(vec![("1".into(), "Alta".into())])));
        let mut priority = meta("priority", json!({ "type": "priority", "system": "priority" }), false);
        priority["allowedValues"] = json!([{ "id": "3", "name": "Média" }]);
        assert_eq!(input(priority), Some(Input::Choice(vec![("3".into(), "Média".into())])));
        assert_eq!(input(meta("components", json!({ "type": "array", "items": "component" }), true)), Some(Input::Unsupported));
        assert_eq!(input(meta("customfield_4", json!({ "type": "option" }), true)), Some(Input::Unsupported), "no option to choose");
        assert_eq!(input(meta("project", json!({ "type": "project", "system": "project" }), true)), None);
        // A default makes a required field one Jira fills itself.
        let mut defaulted = meta("reporter", json!({ "type": "user", "system": "reporter" }), true);
        defaulted["hasDefaultValue"] = json!(true);
        let defaulted = field(&defaulted).expect("a field");
        assert!(defaulted.required && defaulted.default && !defaulted.needed());
    }

    fn f(id: &str, input: Input, required: bool) -> Field {
        Field { id: id.into(), name: id.to_uppercase(), input, required, default: false }
    }

    #[test]
    fn the_form_leads_with_what_a_card_needs_then_what_jira_requires() {
        let all = vec![
            f("labels", Input::Unsupported, false),
            f("customfield_9", Input::Date, true),
            f("assignee", Input::User, false),
            f("description", Input::LongText, false),
            f("summary", Input::Text, true),
            f("customfield_8", Input::Text, true),
        ];
        let ids: Vec<_> = form(all).into_iter().map(|f| f.id).collect();
        assert_eq!(ids, ["summary", "description", "assignee", "customfield_9", "customfield_8"]);
    }

    #[test]
    fn the_body_creates_by_ids_and_keeps_the_drafts_id() {
        let fields = vec![
            f("summary", Input::Text, true),
            f("description", Input::LongText, false),
            f("parent", Input::Parent, false),
            f("assignee", Input::User, false),
            f("customfield_3", Input::Choice(vec![("1".into(), "Alta".into())]), true),
            f("duedate", Input::Date, false),
        ];
        let values: BTreeMap<String, String> =
            [("summary", " Pix falha "), ("description", ""), ("parent", "pag-12"), ("assignee", ME), ("customfield_3", "1"), ("duedate", "2028-02-29")].map(|(k, v)| (k.to_owned(), v.to_owned())).into();
        let b = body("100", "10001", &fields, &values, "acc-1", "d-1").expect("a body");
        assert_eq!(b["fields"]["project"], json!({ "id": "100" }));
        assert_eq!(b["fields"]["issuetype"], json!({ "id": "10001" }));
        assert_eq!(b["fields"]["summary"], json!("Pix falha"));
        assert!(b["fields"].get("description").is_none(), "an empty optional field isn't sent");
        assert_eq!(b["fields"]["parent"], json!({ "key": "PAG-12" }));
        assert_eq!(b["fields"]["assignee"], json!({ "accountId": "acc-1" }));
        assert_eq!(b["fields"]["customfield_3"], json!({ "id": "1" }));
        assert_eq!(b["fields"]["duedate"], json!("2028-02-29"));
        assert_eq!(b["properties"], json!([{ "key": PROPERTY, "value": "d-1" }]));

        let with = |id: &str, v: &str| {
            let mut values = values.clone();
            values.insert(id.into(), v.into());
            body("100", "10001", &fields, &values, "acc-1", "d-1")
        };
        assert_eq!(with("summary", "  "), Err("Preencha SUMMARY.".into()));
        let nobody = with("assignee", "").expect("a body");
        assert_eq!(nobody["fields"]["assignee"], Value::Null, "nobody, not a lead Jira puts there");
        // With a default: left empty, Jira's; nobody only when chosen, and never when required.
        let mut defaulted = fields.clone();
        defaulted[3].default = true;
        let pick = |fields: &[Field], v: &str| {
            let mut values = values.clone();
            values.insert("assignee".into(), v.into());
            body("100", "10001", fields, &values, "acc-1", "d-1")
        };
        assert!(pick(&defaulted, "").expect("a body")["fields"].get("assignee").is_none(), "the default");
        assert_eq!(pick(&defaulted, NOBODY).expect("a body")["fields"]["assignee"], Value::Null);
        defaulted[3].required = true;
        assert!(pick(&defaulted, NOBODY).is_err(), "Jira requires someone");
        assert!(pick(&defaulted, "").expect("a body")["fields"].get("assignee").is_none());
        assert!(with("parent", "pix").is_err());
        assert!(with("duedate", "2027-02-29").is_err(), "not a leap year");
        assert!(with("duedate", "29/02/2028").is_err());
        assert!(with("customfield_3", "9").is_err(), "an option the type doesn't have");
        let blocked = [fields.clone(), vec![f("components", Input::Unsupported, true)]].concat();
        assert_eq!(body("100", "10001", &blocked, &values, "acc-1", "d-1"), Err("Este tipo pede COMPONENTS; crie no Jira.".into()));
    }

    #[test]
    fn only_an_answer_lost_or_failed_on_jiras_side_leaves_the_card_unsure() {
        assert!(unsure(&jira::Error::Network("timeout".into())));
        assert!(unsure(&jira::Error::Http(502, String::new())));
        assert!(unsure(&jira::Error::Parse("sem key".into())));
        assert!(!unsure(&jira::Error::Http(400, "summary: obrigatório".into())));
        assert!(!unsure(&jira::Error::RateLimited { status: 429, retry_after: None }));
        assert!(!unsure(&jira::Error::Budget { retry_after: 3 }));
    }

    #[test]
    fn the_search_for_a_lost_answer_starts_a_minute_before_the_sending() {
        let q = recent("PAG", 1_000_000, 1_000_000 + 61_000);
        assert_eq!(q, "project = \"PAG\" AND reporter = currentUser() AND created >= \"-3m\" ORDER BY created DESC");
        assert!(recent("PAG", 5, 5).contains("\"-1m\""));
    }
}
