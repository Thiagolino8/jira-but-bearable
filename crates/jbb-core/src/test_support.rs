use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use crate::jira::Client;
use crate::model::{Card, Category, Comment, Detail, IssueType, Status};

pub fn card(key: &str) -> Card {
    Card {
        key: key.into(),
        id: String::new(),
        summary: String::new(),
        status: Status { id: "1".into(), name: "To Do".into(), category: Category::ToDo },
        kind: issue_type("1", "Task"),
        priority: None,
        priority_id: String::new(),
        assignee: None,
        reporter: None,
        project_key: String::new(),
        project_id: String::new(),
        project_name: String::new(),
        parent: None,
        labels: vec![],
        flagged: None,
        created_ms: 0,
        updated_ms: 0,
    }
}

pub fn issue_type(id: &str, name: &str) -> IssueType {
    IssueType { id: id.into(), name: name.into(), subtask: false, level: 0 }
}

pub fn comment(id: &str, created_ms: i64) -> Comment {
    Comment { id: id.into(), author: None, created_ms, edited: false, body: String::new(), mentions: vec![], mention_names: vec![] }
}

/// What Jira answers for `card` with nothing else in it: no description, comments or children.
pub fn detail(card: Card) -> Detail {
    Detail {
        card,
        description: String::new(),
        comments: vec![],
        comments_total: 0,
        comments_partial: false,
        children: vec![],
        full_children: 0,
        children_partial: false,
        children_read_ms: 0,
        embedded_ids: vec![],
        links: vec![],
        attachments: vec![],
        components: vec![],
        fix_versions: vec![],
        sprint: None,
        points: None,
        due: None,
        resolution: None,
        fetched_ms: 0,
    }
}

/// A Jira on localhost answering by route: each request goes to the first route whose method
/// matches and whose path (with its query) starts with the route's; its answers go in turn, the
/// last one again and again. Any other request gets a 500. Every request is kept, in order.
pub struct FakeJira {
    addr: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<(String, String)>>>,
    done: Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

/// A route of [`FakeJira`]: method, path prefix, and the answers (status code, JSON body).
pub type Route = (&'static str, String, Vec<(u16, Value)>);

impl FakeJira {
    pub fn start(routes: Vec<Route>) -> (Client, Self) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
        let addr = listener.local_addr().expect("its address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&requests);
        let routes = Mutex::new(routes);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let over = Arc::clone(&done);
        let worker = std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { break };
                if over.load(std::sync::atomic::Ordering::SeqCst) {
                    break; // the connection `drop` makes to end it
                }
                let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
                let mut reader = BufReader::new(&mut conn);
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                let mut start = line.split_whitespace();
                let (method, path) = (start.next().unwrap_or_default().to_owned(), start.next().unwrap_or_default().to_owned());
                let mut len = 0;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(raw) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = raw.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; len];
                let _ = reader.read_exact(&mut body);
                let (code, answer) = {
                    let mut routes = routes.lock().expect("the routes");
                    match routes.iter_mut().find(|(m, p, _)| *m == method && path.starts_with(p.as_str())) {
                        Some((_, _, answers)) if answers.len() > 1 => answers.remove(0),
                        Some((_, _, answers)) => answers.first().cloned().unwrap_or((500, Value::Null)),
                        None => (500, Value::Null),
                    }
                };
                kept.lock().expect("the requests").push((method, path));
                let body = answer.to_string();
                let _ = write!(conn, "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (Client::for_tests(format!("http://{addr}")), Self { addr, requests, done, worker: Some(worker) })
    }

    /// The requests so far: method and path, in order.
    pub fn requests(&self) -> Vec<(String, String)> {
        self.requests.lock().expect("the requests").clone()
    }
}

impl Drop for FakeJira {
    fn drop(&mut self) {
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            // Wakes the thread waiting for a connection, which then ends.
            if std::net::TcpStream::connect_timeout(&self.addr, Duration::from_secs(5)).is_ok() {
                let _ = worker.join();
            }
        }
    }
}
