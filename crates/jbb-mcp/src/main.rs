//! `jbb-mcp`: an MCP server (stdio, JSON-RPC 2.0) that gives agents the same Jira the desktop app
//! shows: the everyday lists, search (remote and the app's offline index), full issue reading as
//! Markdown, and the handful of changes people make all day (move, comment, assign, edit, create).
//! It shares the app's credentials and cache, and can bring a card up in the running app.

use std::borrow::Cow;
use std::io::{BufRead, BufWriter, Write};
use std::sync::LazyLock;

use jbb_core::issue_text::{card_line, render};
use jbb_core::model::{Card, Detail, Transition, looks_like_key};
use jbb_core::{Client, Config, FieldIds, Store, User, ipc, jira, themes, time, views};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};

const PROTOCOL: &str = "2025-06-18";

/// The account the server talks as. Rebuilt whenever the saved credentials change (the person
/// signed in again, or out, in the app), so a long-lived server never acts for a stale account.
#[derive(Default)]
struct Ctx {
    /// The credentials as last read, to notice when they change.
    loaded: Option<Config>,
    /// `loaded` with its account confirmed by Jira (or by the app's sign-in when offline).
    cfg: Option<Config>,
    client: Option<Client>,
    store: Option<Store>,
    fields: Option<FieldIds>,
    /// Why `store` is missing; it's opened again on the next call.
    store_error: Option<String>,
    /// Why `client` is missing although credentials exist (a site that isn't Jira Cloud, …).
    problem: Option<String>,
    /// Jira confirmed, since the credentials were read (or since `jira_whoami` asked again),
    /// whose account they are.
    checked: bool,
    /// Who Jira said the account is, at the last check.
    confirmed: Option<User>,
}

type ToolResult = Result<String, String>;

#[derive(Serialize)]
#[serde(untagged)]
enum Reply<'a> {
    Error {
        error: RpcError<'a>,
        id: &'a Value,
        jsonrpc: &'static str,
    },
    Success {
        id: &'a Value,
        jsonrpc: &'static str,
        result: Payload<'a>,
    },
}

#[derive(Serialize)]
struct RpcError<'a> {
    code: i32,
    message: Cow<'a, str>,
}

#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum Payload<'a> {
    Initialize {
        capabilities: Capabilities,
        instructions: &'static str,
        protocol_version: &'a str,
        server_info: ServerInfo,
    },
    Ping {},
    Tools(&'static RawValue),
    Call {
        content: [Text; 1],
        is_error: bool,
    },
}

#[derive(Serialize)]
struct Capabilities {
    tools: Empty,
}

#[derive(Serialize)]
struct Empty {}

#[derive(Serialize)]
struct ServerInfo {
    name: &'static str,
    version: &'static str,
}

#[derive(Serialize)]
struct Text {
    text: String,
    r#type: &'static str,
}

fn main() {
    let mut cx = Ctx::default();
    let stdin = std::io::stdin();
    let mut out = BufWriter::new(std::io::stdout().lock());
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let msg = serde_json::from_str::<Value>(&line);
        let reply = match &msg {
            Ok(msg) => handle(&mut cx, msg),
            Err(e) => Some(rpc_error(&Value::Null, -32700, e.to_string())),
        };
        if let Some(r) = reply {
            if serde_json::to_writer(&mut out, &r).is_ok() {
                let _ = out.write_all(b"\n");
            }
            let _ = out.flush();
        }
    }
}

fn rpc_error<'a>(id: &'a Value, code: i32, message: impl Into<Cow<'a, str>>) -> Reply<'a> {
    Reply::Error { error: RpcError { code, message: message.into() }, id, jsonrpc: "2.0" }
}

fn handle<'a>(cx: &mut Ctx, msg: &'a Value) -> Option<Reply<'a>> {
    if msg.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || !msg.get("method").is_some_and(Value::is_string) {
        // Answers to requests we never send, batches and malformed messages.
        let id = msg.get("id").filter(|i| i.is_string() || i.is_number()).unwrap_or(&Value::Null);
        return (msg.get("result").is_none() && msg.get("error").is_none()).then(|| rpc_error(id, -32600, "requisição JSON-RPC 2.0 inválida"));
    }
    let method = msg["method"].as_str().unwrap_or_default();
    // Notifications (no id) never get an answer and never run a tool.
    let id = match msg.get("id") {
        None => return None,
        Some(id) if id.is_string() || id.is_number() => id,
        Some(_) => return Some(rpc_error(&Value::Null, -32600, "`id` precisa ser texto ou número")),
    };
    let result = match method {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL);
            let version = if ["2024-11-05", "2025-03-26", "2025-06-18"].contains(&asked) { asked } else { PROTOCOL };
            Payload::Initialize {
                capabilities: Capabilities { tools: Empty {} },
                instructions: INSTRUCTIONS,
                protocol_version: version,
                server_info: ServerInfo { name: "jira-but-bearable", version: env!("CARGO_PKG_VERSION") },
            }
        }
        "ping" => Payload::Ping {},
        "tools/list" => {
            // The schemas and views are fixed for the lifetime of this binary.
            static TOOLS: LazyLock<Box<RawValue>> = LazyLock::new(|| {
                serde_json::value::to_raw_value(&json!({ "tools": tools() })).expect("tool schemas are valid JSON")
            });
            Payload::Tools(&TOOLS)
        }
        "tools/call" => match msg["params"]["name"].as_str() {
            Some(name) => {
                let empty_args = json!({});
                let args = msg["params"].get("arguments").unwrap_or(&empty_args);
                let (text, is_error) = match call(cx, name, args) {
                    Ok(t) => (t, false),
                    Err(e) => (e, true),
                };
                Payload::Call { content: [Text { text, r#type: "text" }], is_error }
            }
            None => return Some(rpc_error(id, -32602, "falta `params.name`")),
        },
        _ => return Some(rpc_error(id, -32601, format!("método desconhecido: {method}"))),
    };
    Some(Reply::Success { id, jsonrpc: "2.0", result })
}

const INSTRUCTIONS: &str = "Jira para quem faz o trabalho. Comece por jira_list (lista \"mine\") ou jira_search; \
leia o card com jira_get_issue antes de mudá-lo. Corpos e descrições entram e saem em Markdown. \
jira_local_search responde na hora a partir do cache do app desktop, sem rede. Use jbb_open para mostrar um card ao usuário no app desktop. \
Temas do app: jbb_themes lista, jbb_theme_save cria ou muda um, jbb_theme_use escolhe o do modo claro e o do escuro.";

fn schema(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required })
}

fn tools() -> Value {
    let view_ids: Vec<&str> = views::VIEWS.iter().map(|v| v.id).collect();
    let view_doc: Vec<String> = views::VIEWS.iter().map(|v| format!("{} ({})", v.id, v.hint)).collect();
    let key = json!({ "type": "string", "description": "Chave do card, por exemplo PROD-123" });
    let limit = json!({ "type": "integer", "minimum": 1, "maximum": 200, "description": "Máximo de resultados (padrão 30)" });
    let palette = json!({ "type": "object", "additionalProperties": false, "required": ["canvas", "text", "accent"], "properties": {
        "canvas": { "type": "string", "description": "Fundo das listas e do quadro, #rrggbb" },
        "text": { "type": "string", "description": "Texto, #rrggbb; contraste mínimo de 4.5:1 com canvas, sidebar e paper, também sobre o accent a 30% (texto selecionado)" },
        "accent": { "type": "string", "description": "Destaque (links, marcas, foco), #rrggbb" },
        "sidebar": { "type": "string", "description": "Opcional: coluna das listas" },
        "paper": { "type": "string", "description": "Opcional: painel do card aberto (padrão: canvas)" },
        "muted": { "type": "string", "description": "Opcional: texto secundário" },
        "border": { "type": "string", "description": "Opcional: divisórias" } } });
    json!([
        { "name": "jira_whoami", "description": "Usuário autenticado no Jira e o site.", "inputSchema": schema(json!({}), &[]) },
        { "name": "jira_list", "description": format!("Uma das listas do dia a dia: {}.", view_doc.join("; ")),
          "inputSchema": schema(json!({ "view": { "type": "string", "enum": view_ids }, "limit": limit }), &["view"]) },
        { "name": "jira_search", "description": "Busca no Jira. Use `query` para texto livre (título, descrição, comentários) ou `jql` para uma consulta JQL exata. Uma chave sozinha em `query` abre o card.",
          "inputSchema": schema(json!({ "query": { "type": "string" }, "jql": { "type": "string" }, "limit": limit }), &[]) },
        { "name": "jira_local_search", "description": "Busca instantânea em todos os cards que o app desktop ou este servidor já viram (sem rede). Boa primeira tentativa antes de jira_search.",
          "inputSchema": schema(json!({ "query": { "type": "string" }, "limit": limit }), &["query"]) },
        { "name": "jira_get_issue", "description": "Tudo sobre um card em Markdown: campos, descrição, filhos, vínculos, anexos e comentários.",
          "inputSchema": schema(json!({ "key": key, "comments": { "type": "boolean", "description": "Incluir comentários (padrão true)" } }), &["key"]) },
        { "name": "jira_transitions", "description": "Os status para onde o card pode ir agora.", "inputSchema": schema(json!({ "key": key }), &["key"]) },
        { "name": "jira_transition", "description": "Move o card. `to` é o id da transição, o nome da transição ou o nome do status de destino (sem diferenciar maiúsculas).",
          "inputSchema": schema(json!({ "key": key, "to": { "type": "string" } }), &["key", "to"]) },
        { "name": "jira_comment", "description": "Adiciona um comentário (Markdown).", "inputSchema": schema(json!({ "key": key, "body": { "type": "string" } }), &["key", "body"]) },
        { "name": "jira_assign", "description": "Atribui o card. `assignee` é \"me\", \"none\", um accountId ou parte do nome de uma pessoa. Com `account_id`, atribui a essa conta exata, sem busca por nome.",
          "inputSchema": schema(json!({ "key": key, "assignee": { "type": "string" }, "account_id": { "type": "string", "description": "accountId exato do Jira" } }), &["key"]) },
        { "name": "jira_flag", "description": "Sinaliza o card com impedimento (`flagged` true) ou remove a sinalização (`flagged` false), como a bandeira do Jira.",
          "inputSchema": schema(json!({ "key": key, "flagged": { "type": "boolean" } }), &["key", "flagged"]) },
        { "name": "jira_update_issue", "description": "Muda o título e/ou a descrição (Markdown; substitui a descrição inteira). Recusa trocar uma descrição que tenha conteúdo que o Markdown não representa (menções, imagens, painéis, cores…), para não apagá-lo.",
          "inputSchema": schema(json!({ "key": key, "summary": { "type": "string" }, "description": { "type": "string" } }), &["key"]) },
        { "name": "jira_create_issue", "description": "Cria um card. `type` é o nome do tipo de item no projeto (por exemplo História, Tarefa, Bug, Subtarefa).",
          "inputSchema": schema(json!({ "project": { "type": "string", "description": "Chave do projeto, por exemplo PROD" }, "type": { "type": "string" }, "summary": { "type": "string" },
            "description": { "type": "string" }, "parent": { "type": "string", "description": "Chave do pai, para subtarefas ou filhos de épico" } }), &["project", "type", "summary"]) },
        { "name": "jbb_open", "description": "Mostra o card ao usuário no app desktop (Jira, mas suportável), abrindo o app se ele estiver fechado.",
          "inputSchema": schema(json!({ "key": key }), &["key"]) },
        { "name": "jbb_themes", "description": "Os temas do app desktop (embutidos e criados), com as cores de cada modo, e qual tema cada modo usa.", "inputSchema": schema(json!({}), &[]) },
        { "name": "jbb_theme_save", "description": "Cria ou muda um tema do app desktop. Precisa de `light`, `dark` ou os dois; o modo claro tem fundo mais claro que o texto, o escuro o contrário. Com `use` (padrão true), os modos que o tema tem passam a usá-lo. O app aberto aplica na hora.",
          "inputSchema": schema(json!({ "name": { "type": "string" }, "id": { "type": "string", "description": "Opcional: id de um tema criado (minúsculas, números, hífens), que é substituído. Sem ele, cria um tema novo com um id livre derivado do nome." },
            "light": palette, "dark": palette, "use": { "type": "boolean" } }), &["name"]) },
        { "name": "jbb_theme_use", "description": "Escolhe o tema do modo claro e/ou o do escuro (ids de jbb_themes; podem ser temas diferentes) e se o app inverte o modo do sistema.",
          "inputSchema": schema(json!({ "light": { "type": "string" }, "dark": { "type": "string" }, "invert": { "type": "boolean" } }), &[]) },
        { "name": "jbb_theme_delete", "description": "Exclui um tema criado (os embutidos ficam). Um modo que o usava volta ao Clássico.", "inputSchema": schema(json!({ "id": { "type": "string" } }), &["id"]) },
    ])
}

fn arg<'a>(args: &'a Value, name: &str) -> Result<&'a str, String> {
    args[name].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| format!("Falta o argumento `{name}`."))
}

/// A card key from `args[name]`, upper-cased and checked before it goes into any URL.
fn key_arg(args: &Value, name: &str) -> Result<String, String> {
    let key = arg(args, name)?.to_uppercase();
    if looks_like_key(&key) { Ok(key) } else { Err(format!("“{key}” não é uma chave de card (formato PROJ-123).")) }
}

fn limit(args: &Value) -> usize {
    args["limit"].as_u64().unwrap_or(30).clamp(1, 200) as usize
}

/// Jira account ids: 24 hex digits for older accounts, `<number>:<uuid>` for newer ones.
fn looks_like_account_id(s: &str) -> bool {
    (s.len() == 24 && s.chars().all(|c| c.is_ascii_hexdigit())) || s.split_once(':').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !s.contains(char::is_whitespace))
}

fn pick<'a>(transitions: &'a [Transition], to: &str) -> Option<&'a Transition> {
    let to = to.to_lowercase();
    transitions.iter().find(|t| t.id == to)
        .or_else(|| transitions.iter().find(|t| t.name.to_lowercase() == to))
        .or_else(|| transitions.iter().find(|t| t.to.name.to_lowercase() == to))
}

#[derive(Debug, PartialEq, Eq)]
enum Who<'a> {
    Me,
    Nobody,
    Account(&'a str),
    Name(&'a str),
}

fn assignee(who: &str) -> Who<'_> {
    match who.to_lowercase().as_str() {
        "me" | "eu" => Who::Me,
        "none" | "ninguém" | "ninguem" => Who::Nobody,
        _ if looks_like_account_id(who) => Who::Account(who),
        _ => Who::Name(who),
    }
}

const NO_CONFIG: &str = "Sem credenciais do Jira. Entre pelo app (jbb) uma vez, ou defina JIRA_SITE, JIRA_EMAIL e JIRA_API_TOKEN \
(token em https://id.atlassian.com/manage-profile/security/api-tokens).";

impl Ctx {
    /// Follows the saved credentials: a sign-in, sign-out or account switch in the app applies to
    /// the next tool call. No network here: the cache of the account the app confirmed for these
    /// exact credentials opens at once (again on a later call if it failed); Jira is asked only
    /// before the first call that uses it ([`Ctx::client`]).
    fn reload(&mut self) {
        let loaded = Config::load();
        if loaded != self.loaded {
            *self = Self { loaded: loaded.clone(), ..Self::default() };
            if let Some(cfg) = loaded {
                match Client::new(&cfg) {
                    Ok(client) => {
                        self.client = Some(client);
                        self.cfg = Some(cfg);
                    }
                    Err(e) => self.problem = Some(e.to_string()),
                }
            }
        }
        self.open_store();
    }

    fn open_store(&mut self) {
        let Some(cfg) = self.cfg.as_ref().filter(|c| c.account_id().is_some() && self.store.is_none()) else { return };
        match Store::open_for(cfg) {
            Ok(store) => {
                self.store = Some(store);
                self.store_error = None;
            }
            Err(e) => self.store_error = Some(format!("Cache local indisponível: {e}")),
        }
    }

    /// The Jira client, once Jira confirmed the credentials still belong to the account whose
    /// cache is open. Until it does, nothing goes to Jira; the tools that read only the cache
    /// don't ask for it.
    fn client(&mut self) -> Result<&Client, String> {
        if !self.checked
            && let (Some(client), Some(cfg)) = (self.client.as_ref(), self.cfg.as_ref())
        {
            match client.myself() {
                Ok(me) if cfg.account_id().is_some_and(|a| a != me.account_id) => {
                    // `loaded` stays, so nothing reopens for these credentials until they change.
                    self.problem = Some("As credenciais salvas agora pertencem a outra conta do Jira. Entre de novo pelo app.".into());
                    self.client = None;
                    self.store = None;
                    self.fields = None;
                    self.cfg = None;
                }
                Ok(me) => {
                    if cfg.account_id().is_none() {
                        self.cfg = Some(cfg.clone().with_account(me.account_id.clone()));
                        self.open_store();
                    }
                    if let Some(s) = &self.store {
                        let _ = s.set("me", &me);
                    }
                    self.confirmed = Some(me);
                    self.checked = true;
                }
                // A pause Jira asked for holds the client itself: nothing goes out until it's over.
                Err(e @ (jira::Error::Http(401, _) | jira::Error::RateLimited { .. })) => return Err(e.to_string()),
                // Offline or slow: no call goes to Jira for an account it didn't confirm (the
                // credentials may belong to someone else by now); the cache stays readable.
                Err(e) => return Err(format!("Não deu para confirmar a conta no Jira: {e}")),
            }
        }
        let problem = self.problem.clone();
        self.client.as_ref().ok_or_else(|| problem.unwrap_or_else(|| NO_CONFIG.to_owned()))
    }

    fn remember(&mut self, cards: &[Card]) {
        if let Some(s) = self.store.as_mut() {
            let _ = s.put_cards(cards);
        }
    }

    fn me(&mut self) -> Result<User, String> {
        if let Some(me) = self.store.as_ref().and_then(|s| s.get::<User>("me")) {
            return Ok(me);
        }
        let me = self.client()?.myself().map_err(|e| e.to_string())?;
        if let Some(s) = &self.store {
            let _ = s.set("me", &me);
        }
        Ok(me)
    }

    /// The site's custom field ids: from the cache, else Jira. A pause Jira asked for fails it
    /// (nothing else may go out); any other failure reads as none. Once known, the client asks
    /// for the impediment field with every card.
    fn field_ids(&mut self) -> Result<FieldIds, String> {
        if let Some(ids) = &self.fields {
            return Ok(ids.clone());
        }
        if let Some(ids) = self.store.as_ref().and_then(|s| s.get::<FieldIds>("fields.v2")) {
            if let Some(c) = &self.client {
                c.set_flag_field(ids.flagged.clone()); // the cards read from now on come flagged or not
            }
            self.fields = Some(ids.clone());
            return Ok(ids);
        }
        match self.client()?.field_ids() {
            Ok(ids) => {
                if let Some(s) = &self.store {
                    let _ = s.set("fields.v2", &ids);
                }
                self.fields = Some(ids.clone());
                Ok(ids)
            }
            Err(e @ jira::Error::RateLimited { .. }) => Err(e.to_string()),
            // This reading goes without sprint and points; the next one asks again.
            Err(_) => Ok(FieldIds::default()),
        }
    }

    /// `all_comments: false` skips the extra requests for comments the issue doesn't carry.
    fn detail(&mut self, key: &str, all_comments: bool) -> Result<Detail, String> {
        let ids = self.field_ids()?;
        let d = self.client()?.detail(key, &ids, all_comments).map_err(|e| e.to_string())?;
        if let Some(s) = self.store.as_mut() {
            let _ = s.put_detail(&d);
        }
        Ok(d)
    }
}

fn call(cx: &mut Ctx, name: &str, args: &Value) -> ToolResult {
    if name == "jbb_open" {
        return open_in_app(&key_arg(args, "key")?); // the window, not Jira: nothing to load
    }
    // The app's themes: files on this machine, nothing to load either.
    match name {
        "jbb_themes" => return Ok(list_themes(&themes::load())),
        "jbb_theme_save" => return save_theme(args),
        "jbb_theme_use" => return use_themes(args),
        "jbb_theme_delete" => {
            let DeleteArgs { id } = theme_args(args)?;
            theme_change(&themes::Change::Delete { id: id.clone(), was: None })?;
            return Ok(format!("Tema “{id}” excluído.{}", tell_app()));
        }
        _ => {}
    }
    cx.reload();
    jira_tool(cx, name, args)
}

/// The tools that go to Jira or its cache, under the credentials `cx` holds now.
fn jira_tool(cx: &mut Ctx, name: &str, args: &Value) -> ToolResult {
    match name {
        "jira_whoami" => {
            // Asked of Jira on every call: a revoked token or another account is reported here.
            cx.checked = false;
            cx.client()?;
            let me = cx.confirmed.clone().filter(|_| cx.checked).ok_or("O Jira não respondeu agora; não deu para confirmar a conta.")?;
            let site = cx.cfg.as_ref().map(Config::base_url).unwrap_or_default();
            Ok(format!("{} (accountId {}) em {site}", me.name, me.account_id))
        }
        "jira_list" => {
            let view = views::find(arg(args, "view")?).ok_or("Lista desconhecida.")?;
            let jql = if view.jql.contains("{projects}") {
                views::jql_for(view, &project_keys(cx)?)
            } else {
                view.jql.to_owned()
            };
            cx.field_ids()?;
            let cards = cx.client()?.search(&jql, limit(args)).map_err(|e| e.to_string())?;
            cx.remember(&cards); // the app's lists stay the app's: only the cards are shared
            Ok(list_text(&format!("{} — {}", view.title, view.hint), &cards))
        }
        "jira_search" => {
            let n = limit(args);
            cx.field_ids()?; // the cards come flagged or not
            if let Ok(jql) = arg(args, "jql") {
                let cards = cx.client()?.search(jql, n).map_err(|e| e.to_string())?;
                cx.remember(&cards);
                return Ok(list_text(&format!("JQL: {jql}"), &cards));
            }
            let query = arg(args, "query").map_err(|_| "Informe `query` ou `jql`.".to_owned())?;
            if looks_like_key(&query.to_uppercase()) {
                return issue_text(cx, &query.to_uppercase(), true);
            }
            let cards = cx.client()?.text_search(query, n).map_err(|e| e.to_string())?;
            cx.remember(&cards);
            Ok(list_text(&format!("Busca: {query}"), &cards))
        }
        "jira_local_search" => {
            let query = arg(args, "query")?;
            if cx.store.is_none() && cx.cfg.as_ref().is_some_and(|c| c.account_id().is_none()) {
                let _ = cx.client(); // credentials from the environment: Jira names the account (and its cache)
            }
            let store = cx.store.as_ref().ok_or_else(|| {
                cx.problem.clone().or_else(|| cx.store_error.clone()).unwrap_or_else(|| "Cache local indisponível.".to_owned())
            })?;
            let cards = store.search(query, limit(args));
            Ok(list_text(&format!("Cache local ({} cards indexados): {query}", store.count()), &cards))
        }
        "jira_get_issue" => {
            let key = key_arg(args, "key")?;
            issue_text(cx, &key, args["comments"].as_bool().unwrap_or(true))
        }
        "jira_transitions" => {
            let key = key_arg(args, "key")?;
            let ts = cx.client()?.transitions(&key).map_err(|e| e.to_string())?;
            if ts.is_empty() {
                return Ok(format!("{key} não tem transições disponíveis agora."));
            }
            let lines: Vec<String> = ts.iter().map(|t| format!("- {} (id {}) → {} [{}]", t.name, t.id, t.to.name, t.to.category.label())).collect();
            Ok(format!("Transições de {key}:\n{}", lines.join("\n")))
        }
        "jira_transition" => {
            let key = key_arg(args, "key")?;
            let to = arg(args, "to")?;
            let client = cx.client()?.clone();
            let ts = client.transitions(&key).map_err(|e| e.to_string())?;
            let t = pick(&ts, to).ok_or_else(|| {
                let names: Vec<String> = ts.iter().map(|t| format!("{} → {}", t.name, t.to.name)).collect();
                format!("Nenhuma transição \"{}\" em {key}. Disponíveis: {}", to.to_lowercase(), names.join("; "))
            })?;
            client.transition(&key, &t.id, &serde_json::Map::new()).map_err(|e| e.to_string())?;
            let _ = cx.detail(&key, true);
            Ok(format!("{key} movido para {}.", t.to.name))
        }
        "jira_comment" => {
            let key = key_arg(args, "key")?;
            let c = cx.client()?.add_comment(&key, arg(args, "body")?).map_err(|e| e.to_string())?;
            let _ = cx.detail(&key, true);
            Ok(format!("Comentário {} adicionado em {key}.", c.id))
        }
        "jira_assign" => {
            let key = key_arg(args, "key")?;
            if let Ok(account) = arg(args, "account_id") {
                cx.client()?.assign(&key, Some(account)).map_err(|e| e.to_string())?;
                let _ = cx.detail(&key, true);
                return Ok(format!("{key} atribuído a accountId {account}."));
            }
            let who = arg(args, "assignee").map_err(|_| "Informe `assignee` ou `account_id`.".to_owned())?;
            let (account, label) = match assignee(who) {
                Who::Me => {
                    let me = cx.me()?;
                    (Some(me.account_id), me.name)
                }
                Who::Nobody => (None, "ninguém".to_owned()),
                // An account id goes straight to Jira: the people search matches names, not ids.
                Who::Account(who) => (Some(who.to_owned()), format!("accountId {who}")),
                Who::Name(who) => {
                    let people = cx.client()?.assignable(&key, who).map_err(|e| e.to_string())?;
                    match people.as_slice() {
                        [u] => (Some(u.account_id.clone()), u.name.clone()),
                        [] => return Err(format!("Ninguém atribuível em {key} corresponde a \"{who}\".")),
                        many => {
                            let names: Vec<String> = many.iter().map(|u| format!("{} ({})", u.name, u.account_id)).collect();
                            return Err(format!("Mais de uma pessoa corresponde a \"{who}\": {}. Use o accountId.", names.join(", ")));
                        }
                    }
                }
            };
            cx.client()?.assign(&key, account.as_deref()).map_err(|e| e.to_string())?;
            let _ = cx.detail(&key, true);
            Ok(format!("{key} atribuído a {label}."))
        }
        "jira_flag" => {
            let key = key_arg(args, "key")?;
            let on = args["flagged"].as_bool().ok_or_else(|| "Informe `flagged` (true ou false).".to_owned())?;
            let field = cx.field_ids()?.flagged.ok_or_else(|| jira::NO_FLAG_FIELD.to_owned())?;
            cx.client()?.set_flag(&key, &field, on).map_err(|e| e.to_string())?;
            let _ = cx.detail(&key, true);
            Ok(if on { format!("{key} sinalizado com impedimento.") } else { format!("Impedimento removido de {key}.") })
        }
        "jira_update_issue" => {
            let key = key_arg(args, "key")?;
            let summary = args["summary"].as_str().filter(|s| !s.trim().is_empty());
            let description = args["description"].as_str();
            if summary.is_none() && description.is_none() {
                return Err("Informe `summary` e/ou `description`.".into());
            }
            cx.client()?.edit(&key, summary, description).map_err(|e| e.to_string())?;
            let _ = cx.detail(&key, true);
            Ok(format!("{key} atualizado."))
        }
        "jira_create_issue" => {
            let project = arg(args, "project")?.to_uppercase();
            jira::project_key(&project).map_err(|e| e.to_string())?;
            let parent = match args["parent"].as_str().filter(|p| !p.trim().is_empty()) {
                Some(_) => Some(key_arg(args, "parent")?),
                None => None,
            };
            let key = cx
                .client()?
                .create(&project, arg(args, "type")?, arg(args, "summary")?, args["description"].as_str().unwrap_or(""), parent.as_deref())
                .map_err(|e| {
                    if matches!(e, jira::Error::RateLimited { .. }) {
                        return e.to_string(); // nothing more goes out during the pause
                    }
                    match cx.client.as_ref().map(|c| c.issue_types(&project)) {
                        Some(Ok(types)) if !types.is_empty() => format!("{e} Tipos em {project}: {}.", types.join(", ")),
                        // The pause asked for while looking the types up is news to the caller too.
                        Some(Err(pause @ jira::Error::RateLimited { .. })) => format!("{e} {pause}"),
                        _ => e.to_string(),
                    }
                })?;
            let url = cx.cfg.as_ref().map(|c| c.browse_url(&key)).unwrap_or_default();
            Ok(format!("Criado {key}: {url}"))
        }
        _ => Err(format!("Ferramenta desconhecida: {name}")),
    }
}

/// Hands the card to the running app, or starts the app installed next to this server on it.
/// Only that sibling binary is ever started, never whatever `jbb` comes first in `PATH`.
fn open_in_app(key: &str) -> ToolResult {
    let Err(sent) = ipc::send(&ipc::Message::Open(key.to_owned())) else {
        return Ok(format!("{key} aberto no app."));
    };
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(if cfg!(windows) { "jbb.exe" } else { "jbb" })))
        .filter(|p| p.is_file())
        .ok_or_else(|| format!("O app não respondeu ({sent}) e o binário jbb não está ao lado do jbb-mcp."))?;
    let mut child = std::process::Command::new(exe)
        .arg(key)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("O app não está aberto e não deu para iniciá-lo: {e}"))?;
    // Collects the app's exit status whenever it closes, so it never lingers as a zombie.
    let _ = std::thread::Builder::new().name("jbb-reaper".into()).spawn(move || child.wait());
    Ok(format!("O app não estava aberto; iniciei-o em {key}. A janela pode levar um instante para aparecer."))
}

/// Asks the running app to read the themes again; a note when it isn't open.
fn tell_app() -> &'static str {
    if ipc::send(&ipc::Message::Themes).is_ok() { "" } else { " O app não está aberto: vale quando ele abrir." }
}

fn list_themes(c: &themes::Catalog) -> String {
    let mut out = format!("Modo claro: {} · modo escuro: {} · {}\n", c.resolve(false).id, c.resolve(true).id, if c.choice.invert { "invertendo o modo do sistema" } else { "seguindo o modo do sistema" });
    for e in &c.entries {
        out.push_str(&format!("\n## {} (`{}`, {})\n", e.theme.name, e.id, if e.built_in { "embutido" } else { "criado" }));
        for (dark, label) in [(false, "claro"), (true, "escuro")] {
            if let Some(p) = e.theme.variant(dark) {
                let optional = [("sidebar", &p.sidebar), ("paper", &p.paper), ("muted", &p.muted), ("border", &p.border)];
                let extra: String = optional.iter().filter_map(|(r, v)| v.as_ref().map(|v| format!(", {r} {v}"))).collect();
                out.push_str(&format!("- {label}: canvas {}, text {}, accent {}{extra}\n", p.canvas, p.text, p.accent));
            }
        }
    }
    for p in &c.problems {
        out.push_str(&format!("\nIgnorado: {p}\n"));
    }
    out
}

// Every argument may be left out, but none given as `null`: the schemas declare none nullable.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveArgs {
    name: String,
    #[serde(default, deserialize_with = "themes::present")]
    id: Option<String>,
    #[serde(default, deserialize_with = "themes::present")]
    light: Option<themes::Palette>,
    #[serde(default, deserialize_with = "themes::present")]
    dark: Option<themes::Palette>,
    #[serde(rename = "use", default, deserialize_with = "themes::present")]
    use_it: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UseArgs {
    #[serde(default, deserialize_with = "themes::present")]
    light: Option<String>,
    #[serde(default, deserialize_with = "themes::present")]
    dark: Option<String>,
    #[serde(default, deserialize_with = "themes::present")]
    invert: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteArgs {
    id: String,
}

/// A theme tool's arguments, refused whole when one has the wrong type or isn't the tool's: a
/// write never runs on a guess.
fn theme_args<T: serde::de::DeserializeOwned>(args: &Value) -> Result<T, String> {
    let args = if args.is_null() { json!({}) } else { args.clone() };
    serde_json::from_value(args).map_err(|e| format!("Argumentos inválidos: {e}"))
}

/// Makes `change`; the open app reads the themes again even when it failed (a part may have been
/// written).
fn theme_change(change: &themes::Change) -> Result<(themes::Catalog, Option<String>), String> {
    themes::change(change).map_err(|e| format!("{}{}", e.why, tell_app()))
}

fn save_theme(args: &Value) -> ToolResult {
    let SaveArgs { name, id, light, dark, use_it } = theme_args(args)?;
    let theme = themes::Theme { name, light, dark };
    // No id: a new theme, under one free; an id: that theme, replaced.
    let id = id.map(|i| i.trim().to_owned()).filter(|i| !i.is_empty());
    let use_it = use_it.unwrap_or(true);
    let (saved, id) = theme_change(&themes::Change::Put { id, theme: Box::new(theme.clone()), use_it, was: None })?;
    let id = id.unwrap_or_default();
    let used: Vec<&str> = [(false, "claro"), (true, "escuro")].into_iter().filter(|&(dark, _)| saved.resolve(dark).id == id).map(|(_, m)| m).collect();
    let using = if used.is_empty() { String::new() } else { format!(" Em uso no modo {}.", used.join(" e no ")) };
    Ok(format!("Tema “{}” salvo como `{id}`.{using}{}", theme.name.trim(), tell_app()))
}

fn use_themes(args: &Value) -> ToolResult {
    let UseArgs { light, dark, invert } = theme_args(args)?;
    let id = |i: Option<String>| i.map(|i| i.trim().to_owned()).filter(|i| !i.is_empty());
    let (shown, _) = theme_change(&themes::Change::Use { light: id(light), dark: id(dark), invert }).map_err(|e| if e.starts_with("Não há tema") { format!("{e} Veja os ids com jbb_themes.") } else { e })?;
    Ok(format!("Modo claro: {} · modo escuro: {}{}.{}", shown.resolve(false).theme.name, shown.resolve(true).theme.name, if shown.choice.invert { " · invertendo o sistema" } else { "" }, tell_app()))
}

/// The projects of the person's own open work, for the project-scoped lists.
/// A failure (the account not confirmed, Jira asking for a pause) fails the tool: the list
/// itself would go to Jira next.
fn project_keys(cx: &mut Ctx) -> Result<Vec<String>, String> {
    if let Some(p) = cx.store.as_ref().map(|s| s.projects().1).filter(|p| !p.is_empty()) {
        return Ok(p);
    }
    let mine = cx.client()?.search(views::VIEWS[0].jql, 50).map_err(|e| e.to_string())?;
    // The app's scope stays the app's: it's versioned by its own list answers.
    Ok(views::scope(mine.iter().map(|c| c.project_key.clone())))
}

fn list_text(title: &str, cards: &[Card]) -> String {
    if cards.is_empty() {
        return format!("{title}\nNenhum card.");
    }
    let now = time::now();
    let lines: Vec<String> = cards.iter().map(|c| card_line(c, now)).collect();
    format!("{title} ({}):\n{}", cards.len(), lines.join("\n"))
}

fn issue_text(cx: &mut Ctx, key: &str, comments: bool) -> ToolResult {
    let d = cx.detail(key, comments)?;
    let now = time::now();
    let url = cx.cfg.as_ref().map(|x| x.browse_url(key)).unwrap_or_default();
    Ok(render(&d, url, comments, now))
}

#[cfg(test)]
mod tests;
