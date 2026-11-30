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
    /// A number (story points, say).
    Number,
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
        ("number", ..) => Input::Number,
        ("option" | "priority" | "resolution", ..) => {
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
    out.extend(values_of(fields, values, me)?);
    Ok(json!({ "fields": out, "properties": [{ "key": PROPERTY, "value": draft }] }))
}

/// `fields`' values as Jira takes them (by field id), or what's missing or wrong in `values`
/// (the form's, by field id). Fields left empty that Jira fills, or only Jira's form fills,
/// aren't sent. `me`: my account id.
pub fn values_of(fields: &[Field], values: &BTreeMap<String, String>, me: &str) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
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
            Input::Number => match v.replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite()).and_then(serde_json::Number::from_f64) {
                Some(n) => Value::Number(n),
                None => return Err(format!("{}: escreva um número.", f.name)),
            },
            Input::Unsupported => continue,
        };
        out.insert(f.id.clone(), value);
    }
    Ok(out)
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
    fn field_metadata_selects_form_inputs() {
        for (name, id, schema, required, input) in [
            ("summary", "summary", json!({ "type": "string", "system": "summary" }), true, Input::Text),
            ("description", "description", json!({ "type": "string", "system": "description" }), false, Input::LongText),
            ("environment", "environment", json!({ "type": "string", "system": "environment" }), false, Input::LongText),
            ("parent", "parent", json!({ "type": "issuelink", "system": "parent" }), true, Input::Parent),
            ("assignee", "assignee", json!({ "type": "user", "system": "assignee" }), false, Input::User),
            ("due date", "duedate", json!({ "type": "date", "system": "duedate" }), false, Input::Date),
            ("custom text", "customfield_1", json!({ "type": "string", "custom": "com.atlassian.jira.plugin.system.customfieldtypes:textfield" }), true, Input::Text),
            ("custom Markdown", "customfield_2", json!({ "type": "string", "custom": "x:textarea" }), true, Input::LongText),
            ("custom URL", "customfield_3", json!({ "type": "string", "custom": "x:url" }), false, Input::Text),
            ("number", "customfield_4", json!({ "type": "number", "custom": "x:float" }), true, Input::Number),
            ("unsupported array", "components", json!({ "type": "array", "items": "component" }), true, Input::Unsupported),
        ] {
            assert_eq!(field(&meta(id, schema, required)), Some(f(id, input, required)), "{name}");
        }
    }

    #[test]
    fn field_metadata_keeps_only_usable_choices() {
        for (name, kind, allowed, expected) in [
            ("enabled choices keep Jira order", "option", Some(json!([
                { "id": "3", "value": "Alta" }, { "id": "2", "value": "Velha", "disabled": true },
                { "id": "1", "value": "Média", "disabled": false }, { "value": "Sem ID" }, { "id": "4" },
            ])), Input::Choice(vec![("3".into(), "Alta".into()), ("1".into(), "Média".into())])),
            ("priority uses name", "priority", Some(json!([{ "id": "3", "name": "Média" }])), Input::Choice(vec![("3".into(), "Média".into())])),
            ("options null", "option", Some(Value::Null), Input::Unsupported),
            ("options absent", "option", None, Input::Unsupported),
            ("all options disabled", "option", Some(json!([{ "id": "2", "value": "Velha", "disabled": true }])), Input::Unsupported),
        ] {
            let mut v = meta("choice", json!({ "type": kind }), true);
            if let Some(allowed) = allowed {
                v["allowedValues"] = allowed;
            }
            assert_eq!(field(&v), Some(f("choice", expected, true)), "{name}");
        }
    }

    #[test]
    fn field_metadata_resolves_ids_and_jira_defaults() {
        for (name, value, expected) in [
            ("project is set by capture", json!({ "fieldId": "project" }), None),
            ("issue type is set by capture", json!({ "key": "issuetype" }), None),
            ("missing identifier", json!({ "name": "Unknown" }), None),
            ("fieldId takes precedence", json!({ "fieldId": "assignee", "key": "old", "name": "Pessoa", "required": true, "hasDefaultValue": true, "schema": { "type": "user" } }),
                Some(Field { id: "assignee".into(), name: "Pessoa".into(), input: Input::User, required: true, default: true })),
            ("key and name fallback", json!({ "key": "duedate", "schema": { "type": "date" } }),
                Some(Field { id: "duedate".into(), name: "duedate".into(), input: Input::Date, required: false, default: false })),
        ] {
            assert_eq!(field(&value), expected, "{name}");
        }
    }

    fn f(id: &str, input: Input, required: bool) -> Field {
        Field { id: id.into(), name: id.to_uppercase(), input, required, default: false }
    }

    #[test]
    fn the_form_leads_with_what_a_card_needs_then_what_jira_requires() {
        let summary = f("summary", Input::Text, true);
        let description = f("description", Input::LongText, false);
        let parent = f("parent", Input::Parent, false);
        let assignee = f("assignee", Input::User, false);
        let date = f("customfield_9", Input::Date, true);
        let text = f("customfield_8", Input::Text, true);
        let defaulted = Field { default: true, ..f("reporter", Input::User, true) };
        let all = vec![f("labels", Input::Unsupported, false), date.clone(), assignee.clone(), defaulted, parent.clone(), description.clone(), summary.clone(), text.clone()];
        assert_eq!(form(all), [summary, description, parent, assignee, date, text]);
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
        assert_eq!(b, json!({
            "fields": {
                "project": { "id": "100" }, "issuetype": { "id": "10001" }, "summary": "Pix falha",
                "parent": { "key": "PAG-12" }, "assignee": { "accountId": "acc-1" },
                "customfield_3": { "id": "1" }, "duedate": "2028-02-29",
            },
            "properties": [{ "key": PROPERTY, "value": "d-1" }],
        }));
    }

    #[test]
    fn the_body_distinguishes_assignee_defaults_from_explicit_choices() {
        for (name, required, default, value, expected) in [
            ("empty without a default clears assignee", false, false, "", Ok(Some(Value::Null))),
            ("empty with a default omits assignee", false, true, "", Ok(None)),
            ("nobody overrides a default", false, true, NOBODY, Ok(Some(Value::Null))),
            ("me overrides a default", true, true, ME, Ok(Some(json!({ "accountId": "acc-1" })))),
            ("required field can use its default", true, true, "", Ok(None)),
            ("required field cannot choose nobody", true, true, NOBODY, Err("Escolha alguém em ASSIGNEE.")),
            ("required field without a default cannot be blank", true, false, " ", Err("Escolha alguém em ASSIGNEE.")),
            ("unrecognized user requires a new choice", false, false, "ana", Err("Escolha ASSIGNEE de novo.")),
        ] {
            let fields = [Field { default, ..f("assignee", Input::User, required) }];
            let values = BTreeMap::from([("assignee".into(), value.into())]);
            let result = body("100", "101", &fields, &values, "acc-1", "draft");
            assert_eq!(result.as_ref().map(|b| b["fields"].get("assignee").cloned()).map_err(String::as_str), expected, "{name}");
        }
    }

    #[test]
    fn numbers_go_as_numbers_with_a_comma_or_a_point() {
        let fields = [f("points", Input::Number, true)];
        for (typed, expected) in [("3", json!(3.0)), ("1,5", json!(1.5)), (" 0.5 ", json!(0.5))] {
            let values = BTreeMap::from([("points".into(), typed.into())]);
            assert_eq!(values_of(&fields, &values, "me").unwrap()["points"], expected, "{typed}");
        }
    }

    #[test]
    fn invalid_form_values_identify_the_field() {
        for (name, field, value, error) in [
            ("blank required text", f("summary", Input::Text, true), "  ", "Preencha SUMMARY."),
            ("invalid issue key", f("parent", Input::Parent, false), "pix", "PARENT: “pix” não é uma chave de card (ex.: ABC-123)."),
            ("invalid leap day", f("duedate", Input::Date, false), "2027-02-29", "DUEDATE: escreva a data como AAAA-MM-DD."),
            ("invalid date format", f("duedate", Input::Date, false), "29/02/2028", "DUEDATE: escreva a data como AAAA-MM-DD."),
            ("invalid choice", f("customfield_3", Input::Choice(vec![("1".into(), "Alta".into())]), true), "9", "Escolha CUSTOMFIELD_3 de novo."),
            ("not a number", f("customfield_4", Input::Number, true), "três", "CUSTOMFIELD_4: escreva um número."),
        ] {
            let values = BTreeMap::from([(field.id.clone(), value.into())]);
            assert_eq!(body("100", "101", &[field], &values, "acc-1", "draft"), Err(error.into()), "{name}");
        }
    }

    #[test]
    fn capture_serializes_markdown_and_lets_jira_fill_a_required_unsupported_field() {
        let description = field(&meta("description", json!({ "type": "string", "system": "description" }), false)).unwrap();
        let mut components = meta("components", json!({ "type": "array", "items": "component" }), true);
        let values = BTreeMap::from([("description".into(), "O **Pix** falha".into())]);
        let submit = |components: &Value| body("100", "101", &[description.clone(), field(components).unwrap()], &values, "me", "draft");
        assert_eq!(submit(&components), Err("Este tipo pede COMPONENTS; crie no Jira.".into()));
        components["hasDefaultValue"] = json!(true);
        assert_eq!(submit(&components).unwrap(), json!({
            "fields": {
                "project": { "id": "100" }, "issuetype": { "id": "101" },
                "description": { "version": 1, "type": "doc", "content": [{ "type": "paragraph", "content": [
                    { "type": "text", "text": "O " },
                    { "type": "text", "text": "Pix", "marks": [{ "type": "strong" }] },
                    { "type": "text", "text": " falha" },
                ] }] },
            },
            "properties": [{ "key": PROPERTY, "value": "draft" }],
        }));
    }

    #[test]
    fn only_an_answer_lost_or_failed_on_jiras_side_leaves_the_card_unsure() {
        for (error, expected) in [
            (jira::Error::Network("timeout".into()), true),
            (jira::Error::Http(500, String::new()), true),
            (jira::Error::Parse("sem key".into()), true),
            (jira::Error::Http(499, String::new()), false),
            (jira::Error::Http(429, String::new()), false),
            (jira::Error::RateLimited { status: 429, retry_after: None }, false),
            (jira::Error::Budget { retry_after: 3 }, false),
            (jira::Error::Ended, false),
        ] {
            assert_eq!(unsure(&error), expected, "{error:?}");
        }
    }

    #[test]
    fn the_search_for_a_lost_answer_starts_a_minute_before_the_sending() {
        let q = recent("PAG", 1_000_000, 1_000_000 + 61_000);
        assert_eq!(q, "project = \"PAG\" AND reporter = currentUser() AND created >= \"-3m\" ORDER BY created DESC");
        assert_eq!(recent("PAG", 5, 5), "project = \"PAG\" AND reporter = currentUser() AND created >= \"-1m\" ORDER BY created DESC");
    }
}
