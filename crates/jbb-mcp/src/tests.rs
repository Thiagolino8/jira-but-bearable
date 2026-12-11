use std::collections::HashSet;

use jbb_core::model::{Category, Comment, Status};
use jbb_core::test_support;

use super::*;

#[test]
fn handles_notifications_responses_and_invalid_requests_without_io() {
    let cases = [
        (json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), None),
        (json!({ "jsonrpc": "2.0", "id": {}, "method": "ping" }), Some(json!({
            "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": "`id` precisa ser texto ou número" },
        }))),
        (json!({ "jsonrpc": "2.0", "id": 1, "result": {} }), None),
        (json!({ "id": "request", "method": "ping" }), Some(json!({
            "jsonrpc": "2.0", "id": "request", "error": { "code": -32600, "message": "requisição JSON-RPC 2.0 inválida" },
        }))),
        (json!({ "jsonrpc": "2.0", "id": 2, "method": "missing" }), Some(json!({
            "jsonrpc": "2.0", "id": 2, "error": { "code": -32601, "message": "método desconhecido: missing" },
        }))),
        (json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {} }), Some(json!({
            "jsonrpc": "2.0", "id": 3, "error": { "code": -32602, "message": "falta `params.name`" },
        }))),
    ];
    let mut cx = Ctx::default();
    for (request, expected) in cases {
        let reply = handle(&mut cx, &request).map(|reply| serde_json::to_value(reply).unwrap());
        assert_eq!(reply, expected, "{request}");
    }
}

#[test]
fn initialize_honors_supported_versions_and_falls_back_to_the_default() {
    let mut cx = Ctx::default();
    for (requested, expected) in [("2024-11-05", "2024-11-05"), ("2025-03-26", "2025-03-26"), ("2025-06-18", "2025-06-18"), ("1900-01-01", PROTOCOL)] {
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": requested } });
        let reply = serde_json::to_value(handle(&mut cx, &request).expect("initialize must reply")).unwrap();
        assert_eq!(reply["result"]["protocolVersion"], expected, "requested {requested}");
    }
}

#[test]
fn tools_list_reuses_the_schema_and_serializes_the_current_request_id() {
    let mut cx = Ctx::default();
    let mut previous = None;
    for id in [json!(1), json!("again")] {
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": "tools/list" });
        let reply = handle(&mut cx, &request).expect("tools/list must reply");
        let Reply::Success { result: Payload::Tools(schema), .. } = &reply else {
            panic!("tools/list must reply with the schema");
        };
        if let Some(previous) = previous.replace(*schema) {
            assert!(std::ptr::eq(previous, *schema));
        }
        let mut line = Vec::new();
        serde_json::to_writer(&mut line, &reply).unwrap();
        let parsed: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(parsed, json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools() } }));
    }
}

#[test]
fn account_ids_accept_hex_or_two_nonempty_parts_without_whitespace() {
    for (input, expected) in [
        ("0123456789abcdefABCDEF09", true),
        ("0123456789abcdefABCDEF0", false),
        ("0123456789abcdefABCDEF090", false),
        ("0123456789abcdefABCDEF0g", false),
        ("557058:abc-uuid", true),
        ("a b:c", false),
        ("a:b\u{a0}c", false),
        (":x", false),
        ("x:", false),
        ("Ana Silva", false),
    ] {
        assert_eq!(looks_like_account_id(input), expected, "{input:?}");
    }
}

#[test]
fn result_limits_default_on_invalid_input_and_clamp_unsigned_integers() {
    for (args, expected) in [
        (json!({}), 30),
        (json!({ "limit": -1 }), 30),
        (json!({ "limit": "10" }), 30),
        (json!({ "limit": 0 }), 1),
        (json!({ "limit": 1 }), 1),
        (json!({ "limit": 10 }), 10),
        (json!({ "limit": 200 }), 200),
        (json!({ "limit": 500 }), 200),
    ] {
        assert_eq!(limit(&args), expected, "{args}");
    }
}

#[test]
fn issue_keys_trim_and_uppercase_before_validation() {
    for (args, expected) in [
        (json!({ "key": " pag-1 " }), Ok("PAG-1")),
        (json!({ "key": "a_2-012" }), Ok("A_2-012")),
        (json!({ "key": "foo" }), Err("“FOO” não é uma chave de card (formato PROJ-123).")),
        (json!({ "key": "pag-" }), Err("“PAG-” não é uma chave de card (formato PROJ-123).")),
        (json!({ "key": " " }), Err("Falta o argumento `key`.")),
        (json!({ "key": 123 }), Err("Falta o argumento `key`.")),
        (json!({}), Err("Falta o argumento `key`.")),
    ] {
        assert_eq!(key_arg(&args, "key"), expected.map(str::to_owned).map_err(str::to_owned), "{args}");
    }
}

#[test]
fn transition_ids_beat_names_and_names_beat_destination_statuses() {
    let transitions = [("1", "Reabrir", "Revisão"), ("2", "Revisão", "42"), ("3", "42", "Concluído"), ("42", "Mover", "Em curso")]
        .map(|(id, name, status)| Transition {
            id: id.into(),
            name: name.into(),
            to: Status { id: String::new(), name: status.into(), category: Category::InProgress },
        });
    for (to, expected) in [("42", Some("42")), ("rEVISÃO", Some("2")), ("cONCLUÍDO", Some("3")), ("inexistente", None)] {
        assert_eq!(pick(&transitions, to).map(|t| t.id.as_str()), expected, "{to}");
    }
}

#[test]
fn assignee_aliases_are_case_insensitive_and_keep_original_accounts_and_names() {
    for (input, expected) in [
        ("me", Who::Me),
        ("Eu", Who::Me),
        ("NONE", Who::Nobody),
        ("ninguém", Who::Nobody),
        ("NINGUEM", Who::Nobody),
        ("557058:AbC-uuid", Who::Account("557058:AbC-uuid")),
        ("Ana Silva", Who::Name("Ana Silva")),
    ] {
        assert_eq!(assignee(input), expected, "{input}");
    }
}

fn detail_with_one_comment() -> Detail {
    let card = Card {
        id: "10001".into(),
        summary: "Resumo".into(),
        status: Status { id: "1".into(), name: "Aberto".into(), category: Category::ToDo },
        kind: test_support::issue_type("2", "Tarefa"),
        project_key: "PROD".into(),
        project_id: "10000".into(),
        project_name: "Produto".into(),
        created_ms: 1_000_000,
        updated_ms: 1_000_000,
        ..test_support::card("PROD-1")
    };
    let comment = Comment { body: "Corpo do comentário".into(), ..test_support::comment("1", 1_000_000) };
    Detail { comments: vec![comment], comments_total: 1, fetched_ms: 1_000_000, ..test_support::detail(card) }
}

#[test]
fn rendered_comment_headers_distinguish_missing_partial_and_complete_results() {
    let mut detail = detail_with_one_comment();
    for (total, partial, header) in [
        (3, true, "## Comentários (1 de 3; o Jira não entregou os demais)"),
        (1, true, "## Comentários (1; não deu para confirmar que vieram todos)"),
        (1, false, "## Comentários (1)"),
    ] {
        detail.comments_total = total;
        detail.comments_partial = partial;
        let text = render(&detail, String::new(), true, 1_300);
        let start = text.find("## Comentários").expect("comment heading");
        assert_eq!(&text[start..], format!("{header}\n\n### ? · 5 min\n\nCorpo do comentário\n"));
    }
}

#[test]
fn an_issue_without_a_description_renders_the_placeholder_and_can_omit_comments() {
    let text = render(&detail_with_one_comment(), String::new(), false, 1_300);
    let (_, description) = text.split_once("\n## Descrição\n\n").expect("description heading");
    assert_eq!(description, "_Sem descrição._\n");
}

#[test]
fn tools_have_unique_names_and_require_only_declared_properties() {
    let catalog = tools();
    let tools = catalog.as_array().expect("tool catalog array");
    assert!(!tools.is_empty());
    let mut names = HashSet::new();
    for tool in tools {
        let name = tool["name"].as_str().expect("tool name");
        assert!(names.insert(name), "duplicate tool {name}");
        let schema = &tool["inputSchema"];
        assert!(schema.is_object(), "{name} schema must be an object");
        assert_eq!(schema["type"], "object", "{name}");
        let properties = schema["properties"].as_object().unwrap_or_else(|| panic!("{name} properties must be an object"));
        let required = schema["required"].as_array().unwrap_or_else(|| panic!("{name} required must be an array"));
        for field in required {
            let field = field.as_str().unwrap_or_else(|| panic!("{name} required entries must be strings"));
            assert!(properties.contains_key(field), "{name} requires undeclared property {field}");
        }
    }
}

#[test]
fn themes_list_each_mode_and_what_each_uses() {
    let mut c = themes::Catalog::default();
    c.choice.dark = "ocean".into();
    let out = list_themes(&c);
    assert!(out.starts_with("Modo claro: jbb · modo escuro: ocean · seguindo o modo do sistema"), "{out}");
    assert!(out.contains("## T3 Chat (`t3-chat`, embutido)"), "{out}");
    assert!(out.contains("- escuro: canvas #17212b, text #fffaff, accent #70b9ee, sidebar #1e2d3b"), "{out}");
}

#[test]
fn theme_tools_are_listed_with_their_schemas() {
    let tools = tools();
    let names: Vec<&str> = tools.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    for name in ["jbb_themes", "jbb_theme_save", "jbb_theme_use", "jbb_theme_delete"] {
        assert!(names.contains(&name), "{name}");
    }
    let save = tools.as_array().unwrap().iter().find(|t| t["name"] == "jbb_theme_save").unwrap();
    assert_eq!(save["inputSchema"]["properties"]["dark"]["required"], json!(["canvas", "text", "accent"]));
}

#[test]
fn theme_arguments_of_the_wrong_type_are_refused_before_anything_is_written() {
    let dark = json!({ "canvas": "#101010", "text": "#f0f0f0", "accent": "#60a5fa" });
    assert!(theme_args::<SaveArgs>(&json!({ "name": "Noite", "dark": dark, "use": "false" })).is_err());
    assert!(theme_args::<SaveArgs>(&json!({ "name": "Noite", "dark": dark, "usar": false })).is_err());
    assert!(theme_args::<SaveArgs>(&json!({ "name": "Noite", "dark": dark, "use": null })).is_err(), "null isn't left out");
    assert!(theme_args::<UseArgs>(&json!({ "invert": "sim" })).is_err());
    assert!(theme_args::<UseArgs>(&json!({ "light": null })).is_err());
    let muted_null = json!({ "canvas": "#101010", "text": "#f0f0f0", "accent": "#60a5fa", "muted": null });
    assert!(theme_args::<SaveArgs>(&json!({ "name": "Noite", "dark": muted_null })).is_err());
    assert!(theme_args::<UseArgs>(&Value::Null).is_ok_and(|a| a.light.is_none() && a.invert.is_none()));
    let ok = theme_args::<SaveArgs>(&json!({ "name": "Noite", "dark": dark, "use": false })).unwrap();
    assert_eq!(ok.use_it, Some(false));
}

#[test]
fn lists_and_searches_ask_for_the_flag_field_the_cache_knows() {
    use jbb_core::test_support::FakeJira;
    let issue = serde_json::json!({ "issues": [{ "id": "1", "key": "A-1", "fields": {
        "summary": "Travado", "updated": "2026-01-01T00:00:00.000+0000",
        "status": { "id": "1", "name": "To Do", "statusCategory": { "key": "new" } },
        "issuetype": { "id": "1", "name": "Tarefa" }, "project": { "id": "1", "key": "A", "name": "A" },
        "customfield_9": [{ "value": "Impediment" }],
    } }] });
    for (tool, args) in [("jira_list", serde_json::json!({ "view": "mine" })), ("jira_search", serde_json::json!({ "jql": "project = A" }))] {
        let (client, jira) = FakeJira::start(vec![("POST", "/rest/api/3/search/jql".into(), vec![(200, issue.clone())])]);
        let store = Store::memory().unwrap();
        store.set("fields.v2", &FieldIds { flagged: Some("customfield_9".into()), ..FieldIds::default() }).unwrap();
        let mut cx = Ctx { client: Some(client), store: Some(store), checked: true, ..Ctx::default() };
        let text = jira_tool(&mut cx, tool, &args).unwrap();
        assert!(text.contains("com impedimento"), "{tool}: {text}");
        assert_eq!(cx.store.as_ref().unwrap().card("A-1").unwrap().flagged, Some(true), "{tool}");
        assert_eq!(jira.requests().len(), 1, "{tool}: the field came from the cache");
    }
}

#[test]
fn jira_flag_sets_or_takes_off_the_flag_and_says_when_the_site_has_no_such_field() {
    use jbb_core::test_support::FakeJira;
    let (client, jira) = FakeJira::start(vec![("PUT", "/rest/api/3/issue/A-1".into(), vec![(204, Value::Null)])]);
    let store = Store::memory().unwrap();
    store.set("fields.v2", &FieldIds { flagged: Some("customfield_9".into()), ..FieldIds::default() }).unwrap();
    let mut cx = Ctx { client: Some(client), store: Some(store), checked: true, ..Ctx::default() };
    assert_eq!(jira_tool(&mut cx, "jira_flag", &serde_json::json!({ "key": "a-1", "flagged": true })).unwrap(), "A-1 sinalizado com impedimento.");
    assert_eq!(jira_tool(&mut cx, "jira_flag", &serde_json::json!({ "key": "A-1", "flagged": false })).unwrap(), "Impedimento removido de A-1.");
    assert!(jira_tool(&mut cx, "jira_flag", &serde_json::json!({ "key": "A-1" })).unwrap_err().contains("flagged"));
    let puts = jira.requests().into_iter().filter(|(m, _)| m == "PUT").count();
    assert_eq!(puts, 2);

    let (client, jira) = FakeJira::start(Vec::new());
    let store = Store::memory().unwrap();
    store.set("fields.v2", &FieldIds::default()).unwrap();
    let mut cx = Ctx { client: Some(client), store: Some(store), checked: true, ..Ctx::default() };
    assert_eq!(jira_tool(&mut cx, "jira_flag", &serde_json::json!({ "key": "A-1", "flagged": true })).unwrap_err(), jbb_core::jira::NO_FLAG_FIELD);
    assert!(jira.requests().is_empty(), "nothing sent");
}
