//! The plugin as the editor runs it, against a server that answers as GitLab
//! does: the list of merge requests, one opened with its file and comment,
//! its diff read with more context, and its merge, once the user said yes.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ardoise_plugin::protocol::{methods, read_message, write_message, Message};
use serde_json::{json, Value};

const MR: &str = r#"{"iid": 5, "title": "Better things", "state": "opened", "sha": "feed01",
 "source_branch": "topic", "target_branch": "main", "author": {"username": "ada"},
 "web_url": "https://x/mr/5", "has_conflicts": false, "draft": false,
 "diff_refs": {"base_sha": "ba5e01", "head_sha": "feed01"}}"#;

/// Every request received: its line and its body.
type Asked = Arc<Mutex<Vec<(String, String)>>>;

/// Answers by what is asked, and keeps what was.
fn gitlab() -> (String, Asked) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = header.to_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                }
                let mut sent = vec![0; length];
                reader.read_exact(&mut sent).unwrap();
                let line = line.trim_end().trim_end_matches(" HTTP/1.1").to_string();
                seen.lock()
                    .unwrap()
                    .push((line.clone(), String::from_utf8(sent).unwrap()));
                let path = line.split(['?', ' ']).nth(1).unwrap_or_default();
                let body = if path.ends_with("/user") {
                    r#"{"username": "me"}"#.to_string()
                } else if path.ends_with("/projects/team%2Fapp") {
                    r#"{"default_branch": "main"}"#.to_string()
                } else if path.ends_with("/repository/branches") {
                    r#"[{"name": "main"}, {"name": "topic"}]"#.to_string()
                } else if path.ends_with("/merge_requests") {
                    format!("[{MR}]")
                } else if path.ends_with("/merge_requests/5") {
                    MR.to_string()
                } else if path.ends_with("/diffs") {
                    r#"[{"old_path": "a.rs", "new_path": "a.rs", "diff": "@@ -1 +1 @@\n-x\n+y\n"}]"#
                        .to_string()
                } else if path.ends_with("/files/a.rs/raw") {
                    let last = if line.ends_with("ba5e01") { "x" } else { "y" };
                    format!("1\n2\n3\n4\n5\n{last}\n")
                } else if path.ends_with("/discussions") {
                    r#"[{"id": "t1", "notes": [{"id": 1, "body": "looks good to me",
                        "author": {"username": "bob"}, "system": false}]}]"#
                        .to_string()
                } else if path.ends_with("/pipelines") {
                    r#"[{"id": 77, "status": "success"}]"#.to_string()
                } else {
                    "{}".to_string()
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (address, asked)
}

struct Editor {
    child: Child,
    input: ChildStdin,
    from: Receiver<Message>,
    panel: String,
    /// What the user answers when asked, and what they were asked.
    says: bool,
    questions: Vec<String>,
    /// The data of the plugin and the project: deleted with the editor.
    _folders: [tempfile::TempDir; 2],
}

impl Editor {
    fn send(&mut self, message: &Message) {
        write_message(&mut self.input, message).unwrap();
        self.input.flush().unwrap();
    }

    fn event(&mut self, action: &str, value: Value) {
        let mut params = json!({"panel": "main", "action": action});
        if !value.is_null() {
            params["value"] = value;
        }
        self.send(&Message::notification(methods::UI_EVENT, params));
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Notification { method, params }
                if method == methods::RENDER && params["panel"] == "main" =>
            {
                self.panel = params["root"].to_string();
            }
            Message::Request { id, method, params } if method == methods::CONFIRM => {
                self.questions
                    .push(params["message"].as_str().unwrap().to_string());
                let yes = self.says;
                self.send(&Message::Response {
                    id,
                    result: Ok(json!(yes)),
                });
            }
            _ => {}
        }
    }

    /// Reads what the plugin says until the user was asked `count` things.
    fn until_asked(&mut self, count: usize) {
        while self.questions.len() < count {
            let message = self.from.recv_timeout(Duration::from_secs(20)).unwrap();
            self.take(message);
        }
    }

    /// Reads what the plugin says until the panel shows `wanted`.
    fn until(&mut self, wanted: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        while !self.panel.contains(wanted) {
            let left = end.saturating_duration_since(Instant::now());
            let message = self
                .from
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("never showed {wanted:?}: {}", self.panel));
            self.take(message);
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn repository(remote: &str) -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    for args in [
        vec!["init", "-q", "-b", "topic"],
        vec!["remote", "add", "origin", remote],
    ] {
        assert!(Command::new("git")
            .args(args)
            .current_dir(project.path())
            .status()
            .unwrap()
            .success());
    }
    project
}

/// The plugin started on a project of `host`, whose token and address are
/// already known, its panel open.
fn start(host: &str, address: &str) -> Editor {
    let remote = format!("git@{host}:team/app.git");
    let data = tempfile::tempdir().unwrap();
    let project = repository(&remote);
    // The server already known, its token in the file (no keychain here).
    std::fs::write(
        data.path().join("servers.json"),
        json!({"servers": {host: {"address": address, "token": "tok"}}}).to_string(),
    )
    .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_gitlab"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (to, from) = channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(output);
        while let Ok(Some(message)) = read_message(&mut reader) {
            if to.send(message).is_err() {
                break;
            }
        }
    });
    let (folder, kept) = (project.path().to_owned(), data.path().to_owned());
    let mut editor = Editor {
        child,
        input,
        from,
        panel: String::new(),
        says: false,
        questions: Vec::new(),
        _folders: [data, project],
    };
    editor.send(&Message::request(
        1,
        methods::INITIALIZE,
        json!({
            "api": 1, "app_version": "2.8.0",
            "settings": {"locale": "en", "dark": false},
            "workspace": [folder],
            "plugin_dir": kept, "data_dir": kept,
        }),
    ));
    editor.send(&Message::notification(
        methods::PANEL_OPENED,
        json!({"panel": "main"}),
    ));
    editor
}

#[test]
fn a_merge_request_is_listed_read_and_merged() {
    let (address, asked) = gitlab();
    let mut editor = start("gitlab.test", &address);
    editor.until("Better things");
    editor.event("mrs", json!("5"));
    // The diff of the first file, in the panel.
    editor.until("+++ b/a.rs");
    editor.until("confirm:mr:merge");
    assert!(!editor.panel.contains("\\n 1\\n"));
    // With the whole file around it: made from its two versions.
    editor.event(
        "pdiff:opts",
        json!({"ignore_blanks": false, "context": u32::MAX}),
    );
    editor.until("\\n 1\\n 2\\n 3\\n 4\\n 5\\n-x\\n+y\\n");
    editor.event("part:discussion", Value::Null);
    editor.until("looks good to me");

    let merges = || {
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(line, _)| line.ends_with("/merge_requests/5/merge"))
            .map(|(_, body)| body.clone())
            .collect::<Vec<_>>()
    };
    editor.event("merge_squash", Value::Null);
    editor.event("confirm:mr:merge", Value::Null);
    editor.until_asked(1);
    assert!(
        editor.questions[0].contains("!5") && editor.questions[0].to_lowercase().contains("squash")
    );
    editor.says = true;
    editor.event("confirm:mr:merge", Value::Null);
    editor.until_asked(2);
    editor.until("Merged.");
    assert_eq!(merges().len(), 1, "nothing is merged after a no");
    let sent: Value = serde_json::from_str(&merges()[0]).unwrap();
    assert_eq!(sent["squash"], true);
    assert_eq!(sent["sha"], "feed01");
    // No branch is deleted that was not asked for.
    assert_eq!(sent["should_remove_source_branch"], false);
}

/// A click on the number of a line opens what is said of it; what is written
/// there goes to that line of the diff that was read.
#[test]
fn a_line_of_the_diff_is_commented() {
    let (address, asked) = gitlab();
    let mut editor = start("gitlab.test", &address);
    editor.until("Better things");
    editor.event("mrs", json!("5"));
    editor.until("+++ b/a.rs");
    editor.event(
        "pdiff:comment",
        json!({"old": null, "new": 1, "side": "new"}),
    );
    editor.until("spot:send");
    editor.event("spot", json!("why y?"));
    editor.event("spot:send", Value::Null);
    editor.until("Comment sent.");
    let asked = asked.lock().unwrap();
    let (_, body) = asked
        .iter()
        .find(|(line, _)| line.starts_with("POST ") && line.ends_with("/5/discussions"))
        .unwrap();
    let sent: Value = serde_json::from_str(body).unwrap();
    assert_eq!(sent["body"], "why y?");
    assert_eq!(sent["position"]["new_line"], 1);
    assert_eq!(sent["position"]["head_sha"], "feed01");
    assert!(sent["position"].get("old_line").is_none());
}

/// Asked for by its command before the project is known, the form is filled
/// once it is.
#[test]
fn the_form_asked_for_by_a_command_is_there_with_the_branch() {
    let (address, _) = gitlab();
    let mut editor = start("gitlab.test", &address);
    let folder = editor._folders[1].path().to_path_buf();
    editor.send(&Message::notification(
        methods::COMMAND,
        json!({"command": "gitlab.mr_new", "context": {"workspace": [folder]}}),
    ));
    editor.until("\"mr:create\"");
    editor.until("\"id\":\"new_target\",\"options\":[\"main\",\"topic\"]");
    assert!(
        editor.panel.contains("\"value\":\"Topic\""),
        "{}",
        editor.panel
    );
}

/// A server that does not answer: its token is not asked for again.
#[test]
fn a_server_that_is_down_is_said_to_be() {
    let mut editor = start("gitlab.test", "http://127.0.0.1:1");
    editor.until("gitlab.test does not answer");
    assert!(!editor.panel.contains("\"secret\":true"));
}

/// The token of a project on another forge would be refused there, and given
/// away: it is neither asked for nor sent.
#[test]
fn nothing_is_sent_to_the_server_of_another_forge() {
    let (address, asked) = gitlab();
    let mut editor = start("github.test", &address);
    editor.until("github.test, which is not a");
    assert!(!editor.panel.contains("\"secret\":true"));
    editor.event("refresh", Value::Null);
    editor.event("tab:tags", Value::Null);
    std::thread::sleep(Duration::from_millis(300));
    assert!(asked.lock().unwrap().is_empty());
}

/// On the settings page a token alone is added for gitlab.com; without one, the
/// page says what is missing. Nothing is applied: the keychain is not touched.
#[test]
fn add_takes_a_token_alone_and_says_when_it_is_missing() {
    let (address, _) = gitlab();
    let mut editor = start("gitlab.test", &address);
    editor.send(&Message::notification(
        methods::SETTINGS_MODE,
        json!({"draft": true}),
    ));
    let event = |action: &str, value: Value| {
        Message::notification(
            methods::UI_EVENT,
            json!({"panel": "settings", "action": action, "value": value}),
        )
    };
    let shows = |editor: &mut Editor, wanted: &str| loop {
        let message = editor.from.recv_timeout(Duration::from_secs(20)).unwrap();
        if let Message::Notification { method, params } = message {
            if method == methods::RENDER
                && params["panel"] == "settings"
                && params["root"].to_string().contains(wanted)
            {
                break;
            }
        }
    };
    editor.send(&event("srv:add", Value::Null));
    shows(&mut editor, "Paste a personal access token first.");
    editor.send(&event("srv_token", json!("tok")));
    editor.send(&event("srv:add", Value::Null));
    shows(&mut editor, "srv:unadd:gitlab.com");
}

/// Another project open is picked in the menu, and stays on show when the tab
/// is shown again or a file of another forge is opened; it goes when closed.
#[test]
fn another_project_open_is_picked_and_stays() {
    let (address, _) = gitlab();
    let mut editor = start("gitlab.test", &address);
    editor.until("Better things");
    let second = repository("git@gitlab.test:team/second.git");
    let other = repository("git@github.test:team/other.git");
    let first = editor._folders[1].path().to_path_buf();
    let workspace = |folders: &[&std::path::Path]| {
        Message::notification(methods::WORKSPACE_CHANGED, json!({"folders": folders}))
    };
    editor.send(&workspace(&[&first, second.path(), other.path()]));
    let pick = format!("project:open:{}", second.path().display());
    editor.until(&pick);
    let name = |path: &str| format!("\"label\":\"team/{path}\"");
    assert!(editor.panel.contains(&name("app")), "{}", editor.panel);
    editor.event(&pick, Value::Null);
    editor.until(&name("second"));

    let settle = |editor: &mut Editor| {
        while let Ok(message) = editor.from.recv_timeout(Duration::from_millis(700)) {
            editor.take(message);
        }
    };
    editor.send(&Message::notification(
        methods::PANEL_OPENED,
        json!({"panel": "main"}),
    ));
    settle(&mut editor);
    assert!(editor.panel.contains(&name("second")));
    editor.send(&Message::notification(
        methods::ACTIVE_FILE_CHANGED,
        json!({"path": other.path().join("a.rs")}),
    ));
    settle(&mut editor);
    assert!(editor.panel.contains(&name("second")));
    editor.send(&workspace(&[&first, other.path()]));
    editor.until(&name("app"));
}
