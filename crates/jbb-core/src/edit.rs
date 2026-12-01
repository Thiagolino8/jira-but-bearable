//! Changing a card where it's read: every field Jira lets the person edit (its edit metadata),
//! with what it holds now, what a change of one sends, and whether someone changed it meanwhile.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::adf;
use crate::capture::{self, ACCOUNT, CHILD, Field, Input, NOBODY};
use crate::jira::FieldIds;

/// The fields read with the edit metadata: every one but what a card's reading has elsewhere.
pub const READ: &str = "*all,-comment,-attachment,-worklog,-issuelinks,-subtasks";

/// Fields edited elsewhere (or never): the status goes by transitions, the type and the project
/// by Jira's own move.
const ELSEWHERE: [&str; 6] = ["comment", "attachment", "issuelinks", "worklog", "timetracking", "status"];

/// A field the person may change, and what it holds now.
#[derive(Debug, Clone, PartialEq)]
pub struct Editable {
    pub field: Field,
    /// As Jira has it (`null` when empty).
    pub value: Value,
    /// Long text holding what Markdown can't carry back (a mention, an image…): replacing it
    /// from here would lose that, so only Jira edits it.
    pub lossy: Option<String>,
}

impl Editable {
    /// What it holds, as read ("" when empty).
    pub fn text(&self) -> String {
        match &self.field.input {
            Input::Choice(options) | Input::Multi(options) => named(&self.value, options),
            Input::DateTime => self.initial(),
            // By the option's name and its child's, as offered.
            Input::Cascade(options) => {
                let picked = self.initial();
                options.iter().find(|(id, _)| *id == picked).map_or_else(|| shown(&self.value), |(_, name)| name.clone())
            }
            // The open one it's in (closed ones are history).
            Input::Sprint(options) => {
                let picked = self.initial();
                options.iter().find(|(id, _)| *id == picked).map(|(_, name)| name.clone()).unwrap_or_default()
            }
            _ => shown(&self.value),
        }
    }

    /// What its editor starts with: the text typed, or the choice made (see `capture::values_of`).
    pub fn initial(&self) -> String {
        initial(&self.field.input, &self.value)
    }

    /// Whether the app can edit it (a sprint with none open to choose: only Jira).
    pub fn editable(&self) -> bool {
        let none = match &self.field.input {
            Input::Unsupported => true,
            Input::Sprint(open) => open.is_empty(),
            _ => false,
        };
        !none && self.lossy.is_none()
    }
}

/// The fields of `issue` (an issue read with `expand=editmeta`) the person may change, in the
/// order Jira's issue view lists them: people, priority, labels, the parent, the sprint and the
/// points (`ids`), components, versions, the due date; the rest by name.
/// `sprints`: the open sprints of the issue's project, when read (the sprint is chosen among
/// them; else only Jira edits it). The assignee is there even outside the form: assigning takes
/// its own permission.
pub fn editables(issue: &Value, ids: &FieldIds, sprints: Option<&[(String, String)]>) -> Vec<Editable> {
    let values = &issue["fields"];
    let mut all: Vec<Editable> = issue["editmeta"]["fields"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(id, _)| !ELSEWHERE.contains(&id.as_str()))
        .filter_map(|(id, meta)| {
            let mut meta = meta.clone();
            meta["fieldId"] = json!(id);
            let mut field = capture::field(&meta)?;
            let value = values.get(id).cloned().unwrap_or(Value::Null);
            // Choices none of which Jira offers anymore: those held can still be taken out.
            let choices = meta["schema"]["type"] == "array" && matches!(meta["schema"]["items"].as_str(), Some("option" | "component" | "version"));
            if field.input == Input::Unsupported && choices {
                field.input = Input::Multi(Vec::new());
            }
            held(&mut field.input, &value);
            if field.input == Input::Multi(Vec::new()) {
                field.input = Input::Unsupported;
            }
            // The sprint: what it holds shows as the open one it's in, chosen among those open.
            if ids.sprint.as_deref() == Some(id.as_str()) {
                let mut options = sprints.unwrap_or_default().to_vec();
                // The open one it's in, from another project's board, say: it can be left.
                for s in value.as_array().into_iter().flatten().filter(|s| s["state"] != "closed") {
                    let Some(n) = s["id"].as_u64().map(|n| n.to_string()).filter(|n| !options.iter().any(|(o, _)| o == n)) else { continue };
                    options.push((n, s["name"].as_str().unwrap_or_default().to_owned()));
                }
                field.input = Input::Sprint(options);
            }
            let lossy = (field.input == Input::LongText).then(|| adf::lossy(&value)).flatten();
            Some(Editable { field, value, lossy })
        })
        .collect();
    if !all.iter().any(|e| e.field.id == "assignee")
        && let Some(value) = values.get("assignee")
    {
        let field = Field { id: "assignee".into(), name: "Responsável".into(), input: Input::User, required: false, default: false };
        all.push(Editable { field, value: value.clone(), lossy: None });
    }
    let first: Vec<&str> = ["summary", "description", "assignee", "reporter", "priority", "labels", "parent"]
        .into_iter()
        .chain(ids.sprint.as_deref())
        .chain(ids.points.as_deref())
        .chain(["components", "fixVersions", "versions", "duedate"])
        .collect();
    let rank = |e: &Editable| first.iter().position(|id| *id == e.field.id).unwrap_or(first.len());
    all.sort_by_cached_key(|e| (rank(e), e.field.name.to_lowercase()));
    all
}

/// Choices field `input` holds that Jira no longer offers (an archived version, a disabled
/// option) join its options, marked, so they show and can be taken out.
fn held(input: &mut Input, value: &Value) {
    let Input::Multi(options) = input else { return };
    for x in value.as_array().into_iter().flatten() {
        let Some(id) = x["id"].as_str().filter(|id| !options.iter().any(|(o, _)| o == id)) else { continue };
        let name = x["name"].as_str().or(x["value"].as_str()).unwrap_or(id);
        options.push((id.to_owned(), format!("{name} (indisponível)")));
    }
}

/// What setting field `f` to the form's value `typed` sends (`null`, or no items, clears it), or
/// what's wrong with it. `me`: my account id.
pub fn value(f: &Field, typed: &str, me: &str) -> Result<Value, String> {
    let t = typed.trim();
    if t.is_empty() || (f.input == Input::User && t == NOBODY) {
        if f.required {
            return Err(format!("{} não pode ficar vazio.", f.name));
        }
        return Ok(match f.input {
            Input::Multi(_) | Input::Labels | Input::Users => json!([]),
            _ => Value::Null,
        });
    }
    if f.input == Input::Unsupported {
        return Err(format!("{} só pode ser editado no Jira.", f.name));
    }
    let one = Field { required: true, default: false, ..f.clone() };
    // Long text as typed: leading spaces may make a code block.
    let typed = if f.input == Input::LongText { typed } else { t };
    let mut sent = capture::values_of(std::slice::from_ref(&one), &BTreeMap::from([(f.id.clone(), typed.to_owned())]), me)?;
    sent.remove(&f.id).ok_or_else(|| format!("{} só pode ser editado no Jira.", f.name))
}

/// What `v` reads as: names over ids, a document as its Markdown ("" when empty).
pub fn shown(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "Sim" } else { "Não" }.to_owned(),
        Value::Number(n) => number(n),
        Value::Array(items) => items.iter().map(shown).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("doc") => adf::to_markdown(v).trim().to_owned(),
        Value::Object(o) => {
            let text = |k: &str| o.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
            if let Some(key) = text("key")
                && let Some(summary) = v["fields"]["summary"].as_str()
            {
                return format!("{key} · {summary}");
            }
            let own = text("displayName").or(text("name")).or(text("value")).or(text("key")).or(text("id")).unwrap_or_default();
            // A cascading choice: its option, then the child's.
            match o.get("child").map(shown).filter(|c| !c.is_empty()) {
                Some(child) => format!("{own} › {child}"),
                None => own.to_owned(),
            }
        }
    }
}

/// `v` with each id among `options` read by its name.
fn named(v: &Value, options: &[(String, String)]) -> String {
    let one = |x: &Value| {
        let id = x["id"].as_str().unwrap_or_default();
        options.iter().find(|(o, _)| o == id).map_or_else(|| shown(x), |(_, name)| name.clone())
    };
    match v {
        Value::Array(items) => items.iter().map(one).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Null => String::new(),
        x => one(x),
    }
}

fn number(n: &serde_json::Number) -> String {
    match n.as_f64() {
        Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{f:.0}"),
        Some(f) => f.to_string(),
        None => n.to_string(),
    }
}

/// What an editor of `input` starts with, from `v` as Jira has it.
fn initial(input: &Input, v: &Value) -> String {
    let ids = |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().filter_map(|x| x["id"].as_str().map(str::to_owned)).collect() };
    match input {
        Input::Choice(_) => v["id"].as_str().unwrap_or_default().to_owned(),
        // The open one it's in (a card carries closed ones along).
        Input::Sprint(_) => v.as_array().into_iter().flatten().filter(|s| s["state"] != "closed").filter_map(|s| s["id"].as_u64()).next_back().map(|n| n.to_string()).unwrap_or_default(),
        Input::Cascade(_) => match (v["id"].as_str(), v["child"]["id"].as_str()) {
            (Some(id), Some(child)) => format!("{id}{CHILD}{child}"),
            (id, _) => id.unwrap_or_default().to_owned(),
        },
        Input::Users => v.as_array().into_iter().flatten().filter_map(|u| u["accountId"].as_str()).map(|id| format!("{ACCOUNT}{id}")).collect::<Vec<_>>().join(","),
        Input::Multi(_) => ids(v).join(","),
        Input::User => v["accountId"].as_str().map_or_else(String::new, |id| format!("{ACCOUNT}{id}")),
        Input::Parent => v["key"].as_str().unwrap_or_default().to_owned(),
        Input::Labels => v.as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
        Input::LongText if v.is_object() => adf::to_markdown(v).trim().to_owned(),
        Input::DateTime => v.as_str().and_then(|at| capture::local_in(at, &jiff::tz::TimeZone::system())).unwrap_or_default(),
        Input::Text | Input::LongText | Input::Date | Input::Number | Input::Unsupported => shown(v),
    }
}

/// Whether `now` (the field as Jira has it as the change goes) still means what `then` (as the
/// editing started, or the Markdown it started from) did: the same ids, keys, accounts or text.
/// Empty reads the same however Jira says it.
pub fn unchanged(now: &Value, then: &Value) -> bool {
    essence(now) == essence(then)
}

fn essence(v: &Value) -> Value {
    match v {
        Value::Null => Value::Null,
        Value::String(s) if s.trim().is_empty() => Value::Null,
        Value::String(s) => json!(s.trim()),
        Value::Array(items) if items.is_empty() => Value::Null,
        Value::Array(items) => Value::Array(items.iter().map(essence).collect()),
        Value::Number(n) => n.as_f64().map_or_else(|| v.clone(), |f| json!(f)),
        Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("doc") => essence(&json!(adf::to_markdown(v))),
        // A person by account; else whatever names it (id, key, a cascade's child), the text
        // only when nothing does.
        Value::Object(o) if o.contains_key("accountId") => json!(o["accountId"]),
        Value::Object(o) => {
            // An id may be a number (a sprint's).
            let name = |x: &Value| x.as_str().map(str::to_owned).or_else(|| x.as_u64().map(|n| n.to_string()));
            let mut out: serde_json::Map<String, Value> = ["id", "key"].into_iter().filter_map(|k| Some((k.to_owned(), json!(name(o.get(k)?)?)))).collect();
            if let Some(child) = o.get("child").filter(|c| !c.is_null()) {
                out.insert("child".into(), essence(child));
            }
            if out.is_empty() {
                return ["value", "name"].into_iter().find_map(|k| o.get(k).and_then(Value::as_str)).map_or_else(|| v.clone(), |s| json!(s));
            }
            Value::Object(out)
        }
        Value::Bool(_) => v.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> FieldIds {
        FieldIds { sprint: Some("customfield_10020".into()), points: Some("customfield_10016".into()), flagged: None }
    }

    /// An issue as `GET issue/{key}?expand=editmeta` gives it, cut down.
    fn issue() -> Value {
        json!({
            "fields": {
                "summary": "Pix falha",
                "description": { "type": "doc", "version": 1, "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "Falha" }] }] },
                "environment": { "type": "doc", "version": 1, "content": [{ "type": "paragraph", "content": [{ "type": "mention", "attrs": { "id": "a", "text": "@Ana" } }] }] },
                "priority": { "id": "2", "name": "Alta", "self": "https://x" },
                "labels": ["pix", "api"],
                "components": [{ "id": "10", "name": "Backend" }, { "id": "12", "name": "Legado" }],
                "customfield_10060": [{ "accountId": "acc-1", "displayName": "Ana" }, { "accountId": "acc-3", "displayName": "Caio" }],
                "assignee": { "accountId": "acc-1", "displayName": "Ana" },
                "customfield_10016": 3.0,
                "customfield_10020": [{ "id": 7, "name": "Sprint 7", "state": "active" }],
                "duedate": null,
                "customfield_10050": { "value": "BR", "id": "1", "child": { "value": "SP", "id": "2" } },
            },
            "editmeta": { "fields": {
                "summary": { "name": "Resumo", "required": true, "schema": { "type": "string", "system": "summary" } },
                "description": { "name": "Descrição", "required": false, "schema": { "type": "string", "system": "description" } },
                "environment": { "name": "Ambiente", "required": false, "schema": { "type": "string", "system": "environment" } },
                "priority": { "name": "Prioridade", "required": false, "schema": { "type": "priority", "system": "priority" }, "allowedValues": [{ "id": "1", "name": "Altíssima" }, { "id": "2", "name": "Alta" }] },
                "labels": { "name": "Rótulos", "required": false, "schema": { "type": "array", "items": "string", "system": "labels" } },
                "components": { "name": "Componentes", "required": false, "schema": { "type": "array", "items": "component", "system": "components" }, "allowedValues": [{ "id": "10", "name": "Backend" }, { "id": "11", "name": "App" }] },
                "assignee": { "name": "Responsável", "required": false, "schema": { "type": "user", "system": "assignee" } },
                "customfield_10016": { "name": "Story Points", "required": false, "schema": { "type": "number", "custom": "x:float" } },
                "customfield_10020": { "name": "Sprint", "required": false, "schema": { "type": "array", "items": "json", "custom": "com.pyxis.greenhopper.jira:gh-sprint" } },
                "duedate": { "name": "Prazo", "required": false, "schema": { "type": "date", "system": "duedate" } },
                "customfield_10050": { "name": "Região", "required": false, "schema": { "type": "option-with-child", "custom": "x:cascadingselect" }, "allowedValues": [
                    { "id": "1", "value": "BR", "children": [{ "id": "2", "value": "SP" }, { "id": "3", "value": "RJ", "disabled": true }] },
                    { "id": "4", "value": "AR" },
                ] },
                "customfield_10060": { "name": "Revisores", "required": false, "schema": { "type": "array", "items": "user", "custom": "x:multiuserpicker" } },
                "comment": { "name": "Comentário", "schema": { "type": "comments-page", "system": "comment" } },
                "issuetype": { "name": "Tipo", "schema": { "type": "issuetype", "system": "issuetype" } },
            } },
        })
    }

    #[test]
    fn the_fields_come_in_the_issue_views_order_with_what_they_hold() {
        let all = editables(&issue(), &ids(), None);
        let order: Vec<&str> = all.iter().map(|e| e.field.id.as_str()).collect();
        assert_eq!(
            order,
            ["summary", "description", "assignee", "priority", "labels", "customfield_10020", "customfield_10016", "components", "duedate", "environment", "customfield_10050", "customfield_10060"],
            "comments and the type are edited elsewhere"
        );
        let text: Vec<String> = all.iter().map(Editable::text).collect();
        assert_eq!(text, ["Pix falha", "Falha", "Ana", "Alta", "pix, api", "Sprint 7", "3", "Backend, Legado (indisponível)", "", "@Ana", "BR › SP", "Ana, Caio"]);
        let get = |id: &str| all.iter().find(|e| e.field.id == id).unwrap();
        assert!(get("environment").lossy.is_some() && !get("environment").editable(), "a mention can't go back from Markdown");
        assert!(get("description").editable());
        assert!(get("customfield_10020").editable(), "the sprint it's in can be left, others not read");
        assert!(get("customfield_10050").editable() && get("customfield_10060").editable());
        let Input::Cascade(options) = &get("customfield_10050").field.input else { panic!("a cascade") };
        assert_eq!(options.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>(), ["BR", "BR › SP", "AR"], "disabled children left out");
        let Input::Multi(options) = &get("components").field.input else { panic!("a multiple choice") };
        assert!(options.contains(&("12".into(), "Legado (indisponível)".into())), "one held but no longer offered can be taken out");
    }

    #[test]
    fn the_sprint_is_chosen_among_the_open_ones_and_the_assignee_is_there_outside_the_form() {
        let open = [("8".to_owned(), "Sprint 8".to_owned())];
        let mut v = issue();
        v["editmeta"]["fields"].as_object_mut().unwrap().remove("assignee");
        let all = editables(&v, &ids(), Some(&open));
        let get = |id: &str| all.iter().find(|e| e.field.id == id).unwrap();
        let sprint = get("customfield_10020");
        let Input::Sprint(options) = &sprint.field.input else { panic!("a sprint") };
        assert_eq!(options, &[("8".to_owned(), "Sprint 8".to_owned()), ("7".to_owned(), "Sprint 7".to_owned())], "the one it's in, from another board, too");
        assert!(sprint.editable());
        assert_eq!((sprint.initial().as_str(), sprint.text().as_str()), ("7", "Sprint 7"));
        assert_eq!(value(&sprint.field, "8", "me"), Ok(json!(8)));
        assert_eq!(value(&sprint.field, "", "me"), Ok(Value::Null), "out of any sprint");
        assert!(value(&sprint.field, "99", "me").is_err());
        assert!(get("assignee").editable(), "assigning takes its own permission");
        let held = editables(&v, &ids(), Some(&[]));
        let sprint = held.iter().find(|e| e.field.id == "customfield_10020").unwrap();
        assert_eq!(sprint.field.input, Input::Sprint(vec![("7".into(), "Sprint 7".into())]), "none listed: the one it's in can still be left");
        v["fields"]["customfield_10020"] = json!([{ "id": 5, "name": "Sprint 5", "state": "closed" }]);
        let past = editables(&v, &ids(), Some(&open));
        assert_eq!(past.iter().find(|e| e.field.id == "customfield_10020").unwrap().text(), "", "in no open sprint: closed ones are history");
        assert!(!editables(&v, &ids(), Some(&[])).iter().any(|e| e.field.id == "customfield_10020" && e.editable()), "no open sprint at all: only Jira");
        assert!(!unchanged(&json!([{ "id": 7, "name": "Sprint 4" }]), &json!([{ "id": 8, "name": "Sprint 4" }])), "sprints by their number");
    }

    #[test]
    fn each_editor_starts_from_what_the_field_holds() {
        let all = editables(&issue(), &ids(), None);
        let initial = |id: &str| all.iter().find(|e| e.field.id == id).unwrap().initial();
        assert_eq!(initial("summary"), "Pix falha");
        assert_eq!(initial("description"), "Falha");
        assert_eq!(initial("priority"), "2");
        assert_eq!(initial("labels"), "pix api");
        assert_eq!(initial("components"), "10,12");
        assert_eq!(initial("customfield_10050"), "1>2");
        assert_eq!(initial("customfield_10060"), format!("{ACCOUNT}acc-1,{ACCOUNT}acc-3"));
        assert_eq!(initial("assignee"), format!("{ACCOUNT}acc-1"));
        assert_eq!(initial("customfield_10016"), "3");
        assert_eq!(initial("duedate"), "");
    }

    #[test]
    fn a_change_sends_the_value_as_jira_takes_it_and_empty_clears() {
        let all = editables(&issue(), &ids(), None);
        let field = |id: &str| all.iter().find(|e| e.field.id == id).unwrap().field.clone();
        for (id, typed, expected) in [
            ("summary", " Pix volta ", Ok(json!("Pix volta"))),
            ("summary", "  ", Err("Resumo não pode ficar vazio.".to_owned())),
            ("description", "O **Pix**", Ok(adf::from_markdown("O **Pix**"))),
            ("description", "", Ok(Value::Null)),
            ("description", "    echo oi", Ok(adf::from_markdown("    echo oi"))),
            ("customfield_10050", "1>2", Ok(json!({ "id": "1", "child": { "id": "2" } }))),
            ("customfield_10050", "4", Ok(json!({ "id": "4" }))),
            ("customfield_10050", "1>3", Err("Escolha Região de novo.".to_owned())),
            ("customfield_10060", &format!("{ACCOUNT}acc-1,{},{ACCOUNT}acc-1", capture::ME), Ok(json!([{ "accountId": "acc-1" }, { "accountId": "me-1" }]))),
            ("customfield_10060", "", Ok(json!([]))),
            ("components", "10,12", Ok(json!([{ "id": "10" }, { "id": "12" }]))),
            ("priority", "1", Ok(json!({ "id": "1" }))),
            ("priority", "", Ok(Value::Null)),
            ("labels", "pix  api pix novo", Ok(json!(["pix", "api", "novo"]))),
            ("labels", " ", Ok(json!([]))),
            ("components", "10,11", Ok(json!([{ "id": "10" }, { "id": "11" }]))),
            ("components", "", Ok(json!([]))),
            ("components", "99", Err("Escolha Componentes de novo.".to_owned())),
            ("assignee", &format!("{ACCOUNT}acc-2"), Ok(json!({ "accountId": "acc-2" }))),
            ("assignee", capture::ME, Ok(json!({ "accountId": "me-1" }))),
            ("assignee", NOBODY, Ok(Value::Null)),
            ("customfield_10016", "2,5", Ok(json!(2.5))),
            ("customfield_10016", "", Ok(Value::Null)),
            ("duedate", "2027-02-30", Err("Prazo: escreva a data como AAAA-MM-DD.".to_owned())),
            ("customfield_10020", "7", Ok(json!(7))),
            ("customfield_10020", "8", Err("Escolha Sprint de novo.".to_owned())),
        ] {
            assert_eq!(value(&field(id), typed, "me-1"), expected, "{id} ← {typed:?}");
        }
    }

    #[test]
    fn dates_with_time_app_text_and_choices_no_longer_offered_are_editable() {
        let mut v = issue();
        v["fields"]["fixVersions"] = json!([{ "id": "5", "name": "1.0", "archived": true }]);
        v["fields"]["customfield_10070"] = json!("2027-03-01T14:30:00.000-0300");
        v["editmeta"]["fields"]["fixVersions"] = json!({ "name": "Versões", "required": false, "schema": { "type": "array", "items": "version", "system": "fixVersions" }, "allowedValues": [{ "id": "5", "name": "1.0", "archived": true }] });
        v["editmeta"]["fields"]["customfield_10070"] = json!({ "name": "Janela", "required": false, "schema": { "type": "datetime", "custom": "x:datetime" } });
        v["editmeta"]["fields"]["customfield_10080"] = json!({ "name": "Código", "required": false, "schema": { "type": "string", "custom": "ari:cloud:ecosystem::extension/app/codigo" } });
        let all = editables(&v, &ids(), None);
        let get = |id: &str| all.iter().find(|e| e.field.id == id).unwrap();
        assert_eq!(get("fixVersions").field.input, Input::Multi(vec![("5".into(), "1.0 (indisponível)".into())]), "the archived one held can go");
        assert_eq!(get("customfield_10070").field.input, Input::DateTime);
        assert_eq!(get("customfield_10080").field.input, Input::Text);
        let tz = jiff::tz::TimeZone::fixed(jiff::tz::Offset::from_seconds(-10_800).unwrap());
        assert_eq!(capture::local_in("2027-03-01T17:30:00.000+0000", &tz).as_deref(), Some("2027-03-01 14:30"));
        assert_eq!(capture::datetime_in("2027-03-01 14:30", &tz).as_deref(), Some("2027-03-01T14:30:00.000-0300"));
        assert_eq!(capture::datetime_in("2027-03-01", &tz), None);
        // Daylight saving: an hour skipped or repeated can't say which is meant.
        let ny = jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        assert_eq!(capture::datetime_in("2026-03-08 02:30", &ny), None, "skipped");
        assert_eq!(capture::datetime_in("2026-11-01 01:30", &ny), None, "repeated");
        assert_eq!(capture::datetime_in("2026-03-08 03:30", &ny).as_deref(), Some("2026-03-08T03:30:00.000-0400"));
    }

    #[test]
    fn a_field_changed_meanwhile_reads_apart_and_the_same_value_however_said_does_not() {
        let doc = adf::from_markdown("O **Pix**");
        for (now, then, same) in [
            (json!({ "id": "2", "name": "Alta", "self": "x" }), json!({ "id": "2" }), true),
            (json!({ "id": "2", "name": "Alta" }), json!({ "id": "1", "name": "Alta" }), false),
            (json!({ "accountId": "a", "displayName": "Ana" }), json!({ "accountId": "a", "displayName": "Ana B." }), true),
            (json!({ "key": "PAG-1", "id": "100", "fields": { "status": { "name": "x" } } }), json!({ "key": "PAG-1", "id": "100" }), true),
            (json!({ "key": "PAG-1", "id": "100" }), json!({ "key": "PAG-1", "id": "200" }), false),
            (json!({ "id": "1", "value": "BR", "child": { "id": "2" } }), json!({ "id": "1", "value": "BR", "child": { "id": "3" } }), false),
            (json!(3), json!(3.0), true),
            (json!([]), Value::Null, true),
            (json!(""), Value::Null, true),
            (json!(["a", "b"]), json!(["b", "a"]), false),
            (doc.clone(), json!("O **Pix**\n"), true),
            (doc, json!("O Pix"), false),
            (Value::Null, json!("O Pix"), false),
        ] {
            assert_eq!(unchanged(&now, &then), same, "{now} vs {then}");
        }
    }
}
