use super::*;
use std::sync::mpsc;
use triple_m_core::model::ChatRequest;

/// A model that answers from a script, so the whole window can be tried without a key.
struct Script(Arc<Mutex<VecDeque<String>>>);

impl ModelClient for Script {
    fn provider(&self) -> &str {
        "script"
    }
    fn complete(&self, _: &ChatRequest) -> Result<String, CoreError> {
        // Slow enough to watch when `try_it` is run by hand.
        if std::env::var_os("TRIPLE_M_DEMO").is_some() {
            std::thread::sleep(Duration::from_millis(400));
        }
        Ok(self.0.lock().unwrap().pop_front().unwrap_or_else(|| {
            r#"{"action":"finish","report":"Hello! What shall we work on today?"}"#.into()
        }))
    }
}

struct Window {
    base: String,
    code: String,
    web: ureq::Agent,
}

impl Window {
    fn open(project: Option<PathBuf>, replies: &[Value]) -> Self {
        Self::open_with(project, None, replies)
    }

    fn open_with(project: Option<PathBuf>, memory: Option<PathBuf>, replies: &[Value]) -> Self {
        let replies: VecDeque<String> = replies.iter().map(Value::to_string).collect();
        let replies = Arc::new(Mutex::new(replies));
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let make: MakeClient = Box::new(move |_| Ok(Box::new(Script(replies.clone()))));
            serve(project, memory, make, |url| {
                send.send(url.to_string()).unwrap()
            })
            .unwrap();
        });
        let url = receive.recv().unwrap();
        let (base, code) = url.split_once("/#").unwrap();
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .build();
        Self {
            base: base.to_string(),
            code: code.to_string(),
            web: ureq::Agent::new_with_config(config),
        }
    }

    fn post(&self, path: &str, headers: &[(&str, &str)], body: Value) -> (u16, Value) {
        let mut request = self
            .web
            .post(format!("{}{path}", self.base))
            .header("Content-Type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut response = request.send(body.to_string()).unwrap();
        let text = response.body_mut().read_to_string().unwrap();
        (
            response.status().as_u16(),
            serde_json::from_str(&text).unwrap_or(Value::Null),
        )
    }

    fn enter(&self) -> String {
        let (status, body) = self.post("/api/enter", &[], json!({ "code": self.code }));
        assert_eq!(status, 200);
        body["key"].as_str().unwrap().to_string()
    }

    fn state(&self, key: &str) -> Value {
        let mut response = self
            .web
            .get(format!("{}/api/state", self.base))
            .header(KEY_HEADER, key)
            .call()
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        serde_json::from_str(&response.body_mut().read_to_string().unwrap()).unwrap()
    }

    fn wait(&self, key: &str, what: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..600 {
            let state = self.state(key);
            if what(&state) {
                return state;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("it never happened: {}", self.state(key));
    }
}

#[test]
fn nothing_works_without_the_key_and_the_link_works_once() {
    let w = Window::open(None, &[]);
    for path in [
        "goal", "answer", "stop", "mode", "undo", "folders", "project", "model",
    ] {
        let (status, _) = w.post(&format!("/api/{path}"), &[(KEY_HEADER, "wrong")], json!({}));
        assert_eq!(status, 401, "{path}");
    }
    assert_eq!(w.post("/api/enter", &[], json!({"code": "guess"})).0, 401);
    w.enter();
    let again = w.post("/api/enter", &[], json!({ "code": w.code }));
    assert_eq!(again.0, 401, "the link worked twice");
}

#[test]
fn other_websites_and_other_names_are_refused_even_with_the_key() {
    let w = Window::open(None, &[]);
    let key = w.enter();
    let good = w.base.clone();
    for (name, value) in [
        ("Origin", "https://evil.example"),
        ("Origin", "null"),
        ("Host", "evil.example"),
        ("Host", "localhost"),
    ] {
        let (status, _) = w.post(
            "/api/folders",
            &[(KEY_HEADER, &key), (name, value)],
            json!({}),
        );
        assert_eq!(status, 403, "{name}: {value}");
    }
    let (status, _) = w.post(
        "/api/stop",
        &[(KEY_HEADER, &key), ("Origin", &good)],
        json!({}),
    );
    assert_eq!(status, 200);
}

/// Refusing before the whole request has arrived makes the server drop the connection, and the
/// page then sees a broken connection in place of the reason.
#[test]
fn a_refused_request_is_read_to_its_end_so_the_reason_arrives() {
    use std::io::{Read, Write};
    let w = Window::open(None, &[]);
    let host = w.base.trim_start_matches("http://");
    for origin in ["", "Origin: https://evil.example\r\n"] {
        let mut socket = std::net::TcpStream::connect(host).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // The second request shows that the connection is still good after the first refusal.
        for _ in 0..2 {
            let head = format!("POST /api/stop HTTP/1.1\r\nHost: {host}\r\n{origin}Content-Type: application/json\r\nContent-Length: 2\r\n\r\n");
            socket.write_all(head.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(150));
            socket.write_all(b"{}").unwrap();
            let mut answer = [0u8; 4096];
            let size = socket.read(&mut answer).unwrap();
            let answer = String::from_utf8_lossy(&answer[..size]).to_string();
            assert!(answer.starts_with("HTTP/1.1 40"), "{answer:?}");
        }
    }
}

#[test]
fn the_page_is_served_with_its_safety_headers_and_holds_no_secret() {
    let w = Window::open(None, &[]);
    let mut response = w.web.get(format!("{}/", w.base)).call().unwrap();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default()
    };
    assert!(header("content-security-policy").contains("frame-ancestors 'none'"));
    assert!(!header("content-security-policy").contains("unsafe"));
    assert_eq!(header("x-content-type-options"), "nosniff");
    assert_eq!(header("access-control-allow-origin"), "");
    let text = response.body_mut().read_to_string().unwrap();
    assert!(!text.contains(&w.code));
    // Text from files and the AI must never be read as page code.
    for risky in [
        "innerHTML",
        "outerHTML",
        "insertAdjacentHTML",
        "document.write",
        "eval(",
    ] {
        assert!(!SCRIPT.contains(risky), "{risky}");
    }
    assert!(!PAGE.contains("onclick") && !PAGE.contains("style="));
}

#[test]
fn a_whole_home_folder_or_disk_is_not_a_project() {
    if let Some(home) = home() {
        assert!(check_project(&home).is_err());
    }
    let root = std::env::temp_dir()
        .ancestors()
        .last()
        .unwrap()
        .to_path_buf();
    assert!(check_project(&root).is_err());
    if let Some(desktop) = home().map(|h| h.join("Desktop")).filter(|d| d.is_dir()) {
        assert!(check_project(&desktop).is_err());
    }
    let d = tempfile::tempdir().unwrap();
    assert!(check_project(d.path()).is_ok());
    assert!(check_project(&d.path().join("missing")).is_err());
}

fn shop() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("shop.rs"), "pub fn total() -> u8 { 1 }\n").unwrap();
    std::fs::write(
        d.path().join("checks.toml"),
        "[[check]]\nname = \"builds\"\ncommand = [\"rustc\", \"--crate-type\", \"lib\", \"--emit\", \"metadata\", \"--out-dir\", \"target\", \"shop.rs\"]\n",
    )
    .unwrap();
    d
}

fn write(content: &str) -> Value {
    json!({"action": "write_file", "path": "shop.rs", "content": content})
}

#[test]
fn a_change_waits_for_a_yes_then_can_be_undone_and_brought_back() {
    let d = shop();
    let file = d.path().join("shop.rs");
    let new = "pub fn total() -> u8 { 2 }\n";
    let w = Window::open(Some(d.path().to_path_buf()), &[write(new)]);
    let key = w.enter();
    let auth = [(KEY_HEADER, key.as_str())];
    assert_eq!(
        w.post("/api/goal", &auth, json!({"text": "make it 2"})).0,
        200
    );

    // The change, then the project's check: each is asked about.
    for expected in ["Write the file shop.rs?", "Run your project's own tests?"] {
        let state = w.wait(&key, |s| {
            s["question"]["title"]
                .as_str()
                .is_some_and(|t| t.starts_with(expected))
        });
        assert!(!std::fs::read_to_string(&file).unwrap().contains('2'));
        let id = &state["question"]["id"];
        let stale = json!({"id": 999_999, "answer": "yes"});
        assert_eq!(w.post("/api/answer", &auth, stale).0, 409);
        w.post("/api/answer", &auth, json!({"id": id, "answer": "yes"}));
    }
    let state = w.wait(&key, |s| s["running"] == false);
    assert_eq!(state["receipt"]["verdict"], "still_working", "{state}");
    let lines = state["lines"].as_array().unwrap();
    assert!(
        lines.iter().any(|l| l["text"] == "Writing shop.rs"),
        "{state}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), new);

    assert_eq!(w.post("/api/undo", &auth, json!({})).0, 200);
    assert!(std::fs::read_to_string(&file).unwrap().contains('1'));
    assert_eq!(w.state(&key)["receipt"]["undone"], true);
    assert_eq!(w.post("/api/undo", &auth, json!({})).0, 200);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), new);
}

#[test]
fn a_no_changes_nothing_and_stop_answers_an_open_question() {
    let d = shop();
    let w = Window::open(
        Some(d.path().to_path_buf()),
        &[
            write("one"),
            json!({"action": "finish", "report": "ok"}),
            write("two"),
        ],
    );
    let key = w.enter();
    let auth = [(KEY_HEADER, key.as_str())];
    w.post("/api/goal", &auth, json!({"text": "x"}));
    let state = w.wait(&key, |s| s["question"].is_object());
    let id = &state["question"]["id"];
    w.post("/api/answer", &auth, json!({"id": id, "answer": "no"}));
    w.wait(&key, |s| s["running"] == false);

    w.post("/api/goal", &auth, json!({"text": "y"}));
    w.wait(&key, |s| s["question"].is_object());
    w.post("/api/stop", &auth, json!({}));
    let state = w.wait(&key, |s| s["running"] == false);
    assert!(state["receipt"].is_null());
    assert!(std::fs::read_to_string(d.path().join("shop.rs"))
        .unwrap()
        .contains("total"));
}

#[test]
fn broken_work_is_put_back_can_be_used_anyway_and_put_back_again() {
    let d = shop();
    let file = d.path().join("shop.rs");
    let good = std::fs::read_to_string(&file).unwrap();
    let extra = json!({"action": "write_file", "path": "extra.txt", "content": "x"});
    let w = Window::open(
        Some(d.path().to_path_buf()),
        &[write("pub fn total( {"), extra],
    );
    let key = w.enter();
    let auth = [(KEY_HEADER, key.as_str())];
    w.post("/api/goal", &auth, json!({"text": "x"}));
    let state = w.wait(&key, |s| s["question"].is_object());
    let id = &state["question"]["id"];
    w.post("/api/answer", &auth, json!({"id": id, "answer": "all"}));
    let state = w.wait(&key, |s| s["running"] == false);
    assert_eq!(state["receipt"]["put_back"], true, "{state}");
    // "Yes to everything" was for that job only.
    assert_eq!(state["mode"], "ask");
    for broken in [false, true, false] {
        assert_eq!(std::fs::read_to_string(&file).unwrap() != good, broken);
        assert_eq!(d.path().join("extra.txt").exists(), broken);
        assert_eq!(w.post("/api/undo", &auth, json!({})).0, 200);
    }
}

#[test]
fn undo_is_still_there_after_a_restart_and_a_look_job_changes_nothing() {
    let d = shop();
    let file = d.path().join("shop.rs");
    let old = std::fs::read_to_string(&file).unwrap();
    let settings = tempfile::tempdir().unwrap();
    let memory = settings.path().join("new/last-window.json");
    let new = "pub fn total() -> u8 { 2 }\n";
    let first = Window::open_with(
        Some(d.path().to_path_buf()),
        Some(memory.clone()),
        &[
            write(new),
            json!({"action": "finish", "report": "ok"}),
            write(new),
        ],
    );
    let key = first.enter();
    let auth = [(KEY_HEADER, key.as_str())];
    // A job that only looks: the model asks for a change and is refused without a question.
    first.post("/api/goal", &auth, json!({"text": "x", "look": true}));
    let state = first.wait(&key, |s| s["running"] == false);
    assert!(state["receipt"].is_null());
    assert_eq!(state["mode"], "ask");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), old);

    first.post("/api/goal", &auth, json!({"text": "x"}));
    let state = first.wait(&key, |s| s["question"].is_object());
    let id = &state["question"]["id"];
    first.post("/api/answer", &auth, json!({"id": id, "answer": "all"}));
    first.wait(&key, |s| s["receipt"].is_object());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), new);
    for _ in 0..100 {
        if std::fs::read_to_string(&memory).is_ok_and(|t| t.contains("still_working")) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let second = Window::open_with(None, Some(memory), &[]);
    let key = second.enter();
    let auth = [(KEY_HEADER, key.as_str())];
    assert_eq!(second.state(&key)["receipt"]["verdict"], "still_working");
    assert_eq!(second.post("/api/undo", &auth, json!({})).0, 200);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), old);
}

#[test]
fn leaving_the_page_during_an_undo_does_not_lock_the_window() {
    use std::io::Write;
    let d = shop();
    for n in 0..1500 {
        std::fs::write(d.path().join(format!("f{n}.txt")), "x").unwrap();
    }
    let w = Window::open(
        Some(d.path().to_path_buf()),
        &[write("pub fn total() -> u8 { 2 }\n")],
    );
    let key = w.enter();
    let auth = [(KEY_HEADER, key.as_str())];
    w.post("/api/mode", &auth, json!({"mode": "auto"}));
    w.post("/api/goal", &auth, json!({"text": "x"}));
    w.wait(&key, |s| s["running"] == false && s["receipt"].is_object());
    let host = w.base.trim_start_matches("http://");
    let mut socket = std::net::TcpStream::connect(host).unwrap();
    write!(socket, "POST /api/undo HTTP/1.1\r\nHost: {host}\r\n{KEY_HEADER}: {key}\r\nContent-Length: 0\r\n\r\n").unwrap();
    w.wait(&key, |s| {
        s["running"] == true || s["receipt"]["undone"] == true
    });
    drop(socket);
    w.wait(&key, |s| {
        s["running"] == false && s["receipt"]["undone"] == true
    });
}

/// Not a check: opens the window with a scripted model so the page can be looked at.
/// TRIPLE_M_DEMO=<folder> cargo test -p triple-m-cli try_it -- --ignored --nocapture
#[test]
#[ignore]
fn try_it() {
    let folder = PathBuf::from(std::env::var_os("TRIPLE_M_DEMO").unwrap());
    let replies: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(folder.join("replies.json")).unwrap())
            .unwrap();
    let w = Window::open(Some(folder.join("project")), &replies);
    println!("LINK {}/#{}", w.base, w.code);
    std::thread::sleep(Duration::from_secs(100));
}

#[test]
fn a_paid_model_is_not_chosen_without_a_clear_yes() {
    let window = Window::open(None, &[]);
    let key = window.enter();
    let headers = [("X-Triple-M-Key", key.as_str())];
    let choose = |body: Value| window.post("/api/model", &headers, body);
    let (status, body) = choose(json!({ "model": "qwen", "key": "k" }));
    assert_eq!(status, 400);
    assert!(body.to_string().contains("tick the box"), "{body}");
    assert_eq!(choose(json!({ "model": "other", "key": "k" })).0, 400);
    // A line break would add a setting of its own to the file.
    let two = json!({ "model": "groq", "key": "k\nTRIPLE_M_PROVIDER=qwen" });
    assert_eq!(choose(two).0, 400);
}
