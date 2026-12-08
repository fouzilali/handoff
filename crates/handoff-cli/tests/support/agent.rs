//! An agent tool and the person at it, for the tests of `handoff mcp`
//! (section 10; section 12, stage 4).
//!
//! A test file includes this file by its path:
//!
//! ```ignore
//! #[path = "support/agent.rs"]
//! mod agent;
//! ```
//!
//! [`Agent`] starts the real `handoff mcp` as a child process and speaks MCP
//! to it over its standard input and output, one JSON object per line, the
//! way an agent tool does. It writes the lines itself, so a test can also
//! send what no well-behaved client sends: a request before `initialize`,
//! an answer of the wrong shape, an answer nobody asked for.
//!
//! It plays two parts:
//!
//! - the agent, which lists and calls tools;
//! - the person, who answers the approval form the way [`Human`] says, or
//!   is never asked because the client declared no form ([`Capability`]).
//!
//! It keeps every line the server wrote. When a session is over,
//! [`Ended::assert_clean`] checks what must hold for every server: nothing
//! but lines of the protocol on standard output, and nothing at all on
//! standard error.
//!
//! It runs on plain threads: a test with or without a Tokio runtime can use
//! it. No real agent tool is started, and none is configured.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long a test waits for something the server should do. Other builds
/// and tests run on the same machine.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// How long a test watches for something the server must not do.
pub const A_WHILE: Duration = Duration::from_millis(700);

/// The line section 10 ends a result with when one message waits.
pub const ONE_WAITS: &str = "Handoff: 1 message is waiting. Call handoff_inbox.";

/// What the client declares about elicitation when it opens the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    /// No `elicitation` capability at all.
    None,
    /// `"elicitation": {}`: form mode.
    Empty,
    /// `"elicitation": {"form": {}}`.
    Form,
    /// `"elicitation": {"form": {}, "url": {}}`: what Claude Code declares.
    FormAndUrl,
    /// `"elicitation": {"url": {}}`: no form mode.
    UrlOnly,
}

impl Capability {
    fn declared(self) -> Value {
        match self {
            Self::None => json!({}),
            Self::Empty => json!({ "elicitation": {} }),
            Self::Form => json!({ "elicitation": { "form": {} } }),
            Self::FormAndUrl => json!({ "elicitation": { "form": {}, "url": {} } }),
            Self::UrlOnly => json!({ "elicitation": { "url": {} } }),
        }
    }
}

/// What the person does with the approval form.
#[derive(Clone, Debug, PartialEq)]
pub enum Human {
    /// Chooses Accept and submits: the one answer that approves.
    Accepts,
    /// Declines the request: `{"action": "decline"}`.
    Declines,
    /// Dismisses the dialog: `{"action": "cancel"}`.
    Cancels,
    /// Submits the form with the choice Decline.
    ChoosesDecline,
    /// Submits the form with no content.
    SubmitsNothing,
    /// The client answers the request with this result, whatever it is.
    Sends(Value),
    /// The client answers the request with a JSON-RPC error.
    Errors,
    /// Nobody answers.
    Silent,
}

/// What a tool call came to.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    /// The text of the result: its text blocks, one after the other.
    pub text: String,
    /// Whether it is an error result.
    pub is_error: bool,
    /// How many content blocks it has.
    pub blocks: usize,
}

impl ToolResult {
    /// The lines of the text.
    pub fn lines(&self) -> Vec<&str> {
        self.text.lines().collect()
    }

    /// The last line of the text.
    pub fn last_line(&self) -> &str {
        self.text.lines().last().unwrap_or_default()
    }
}

/// How a server process ended, and what it left.
#[derive(Clone, Debug)]
pub struct Ended {
    /// The exit status, or `None` when a signal ended the process.
    pub status: Option<i32>,
    /// How long the process took to end, from the moment it was told to.
    pub took: Duration,
    /// Every line the server wrote to standard output, in order.
    pub lines: Vec<String>,
    /// Everything the server wrote to standard error.
    pub stderr: String,
}

impl Ended {
    /// Section 10 and section 11, requirement 1, for every server a test
    /// starts: nothing but lines of the protocol on standard output, and
    /// nothing at all on standard error.
    #[track_caller]
    pub fn assert_clean(&self) {
        assert_eq!(self.stderr, "", "the server wrote to standard error");
        for line in &self.lines {
            let message: Value = serde_json::from_str(line)
                .unwrap_or_else(|_| panic!("not a line of the protocol: {line}"));
            assert_eq!(message["jsonrpc"], "2.0", "{line}");
        }
    }
}

/// One line the server wrote.
enum Line {
    /// A JSON object.
    Message(Value),
    /// Something else. The session's end reports it.
    Other,
}

/// An agent tool that started `handoff mcp`, and the person at it.
pub struct Agent {
    child: Child,
    input: Option<ChildStdin>,
    incoming: mpsc::Receiver<Line>,
    lines: Arc<Mutex<Vec<String>>>,
    stderr: mpsc::Receiver<Vec<u8>>,
    next_id: u64,
    /// The answers to requests that nobody has asked for yet, by id.
    answers: BTreeMap<u64, Value>,
    /// How the form is answered.
    pub person: Human,
    /// The parameters of every approval form the server sent, in order.
    pub questions: Vec<Value>,
    /// The ids of the forms that were left without an answer.
    pub open_questions: Vec<Value>,
    /// Every notification the server sent, in order.
    pub notifications: Vec<Value>,
    /// How many of them a test has already looked at.
    seen_notifications: usize,
}

impl Drop for Agent {
    fn drop(&mut self) {
        // A session a test did not end itself is ended here, so that no
        // process outlives the test.
        self.input = None;
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Agent {
    /// Starts the server: `command` is `handoff mcp` for some folder and
    /// working directory, not yet started. Nothing is sent to it yet.
    pub fn start(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("handoff mcp starts");
        let input = child.stdin.take();
        let output = child.stdout.take().expect("standard output is a pipe");
        let mut errors = child.stderr.take().expect("standard error is a pipe");

        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        let (read, incoming) = mpsc::channel();
        {
            let lines = lines.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(output).lines() {
                    let Ok(line) = line else { return };
                    lines.lock().unwrap().push(line.clone());
                    let message = match serde_json::from_str::<Value>(&line) {
                        Ok(message) if message.is_object() => Line::Message(message),
                        _ => Line::Other,
                    };
                    if read.send(message).is_err() {
                        return;
                    }
                }
            });
        }
        let (collected, stderr) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = errors.read_to_end(&mut bytes);
            let _ = collected.send(bytes);
        });
        Self {
            child,
            input,
            incoming,
            lines,
            stderr,
            next_id: 1,
            answers: BTreeMap::new(),
            person: Human::Accepts,
            questions: Vec::new(),
            open_questions: Vec::new(),
            notifications: Vec::new(),
            seen_notifications: 0,
        }
    }

    /// Starts the server and opens a session as `client`, which declares
    /// `capability`. The person at it answers the form as `person` says.
    #[track_caller]
    pub fn open(command: Command, client: &str, capability: Capability, person: Human) -> Self {
        let mut agent = Self::start(command);
        agent.person = person;
        agent.initialize(client, capability);
        agent
    }

    /// The process id of the server.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    // ----- Raw lines -----

    /// Writes one line to the server, exactly as it is.
    #[track_caller]
    pub fn send_line(&mut self, line: &str) {
        let input = self.input.as_mut().expect("the input is still open");
        input
            .write_all(format!("{line}\n").as_bytes())
            .and_then(|()| input.flush())
            .expect("the server reads its input");
    }

    /// Writes one JSON-RPC message.
    #[track_caller]
    pub fn send(&mut self, message: &Value) {
        self.send_line(&message.to_string());
    }

    /// The next JSON object the server wrote, whatever it is, or `None`
    /// when none came within `wait`. Nothing is answered or sorted here.
    pub fn next_raw(&mut self, wait: Duration) -> Option<Value> {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.incoming.recv_timeout(left) {
                Ok(Line::Message(message)) => return Some(message),
                Ok(Line::Other) => {}
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// Sends one raw request line and returns the server's answer to it:
    /// the next message that carries `id`. For the tests of the protocol
    /// itself.
    #[track_caller]
    pub fn exchange(&mut self, line: &str, id: &Value) -> Value {
        self.send_line(line);
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self
                .next_raw(left)
                .unwrap_or_else(|| panic!("no answer to {line}"));
            if message.get("id") == Some(id) && message.get("method").is_none() {
                return message;
            }
        }
    }

    // ----- The session -----

    /// Opens the session: `initialize` for revision 2025-11-25, then
    /// `notifications/initialized`. Returns the result of `initialize`.
    #[track_caller]
    pub fn initialize(&mut self, client: &str, capability: Capability) -> Value {
        let result = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": capability.declared(),
                "clientInfo": { "name": client, "version": "0.0.1" },
            }),
        );
        self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        result
    }

    /// Sends a request and returns its id, without waiting for the answer.
    #[track_caller]
    pub fn begin(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// Sends a request and returns its result. Panics when the server
    /// answers with a JSON-RPC error, or not within [`PATIENCE`].
    #[track_caller]
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.begin(method, params);
        let answer = self.answer_to(id);
        match answer.get("result") {
            Some(result) => result.clone(),
            None => panic!("{method} was answered with an error: {answer}"),
        }
    }

    /// The whole answer to request `id`, when it has come. Meanwhile the
    /// person answers what the server asks, and notifications are kept.
    #[track_caller]
    pub fn answer_to(&mut self, id: u64) -> Value {
        self.answer_within(id, PATIENCE)
            .unwrap_or_else(|| panic!("the server did not answer request {id}"))
    }

    /// [`Agent::answer_to`], or `None` when no answer came within `wait`.
    pub fn answer_within(&mut self, id: u64, wait: Duration) -> Option<Value> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(answer) = self.answers.remove(&id) {
                return Some(answer);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if !self.take_one(left) {
                return self.answers.remove(&id);
            }
        }
    }

    /// Takes the next message of the server and sorts it: an answer is
    /// kept for whoever asks for it, a notification is kept, and a request
    /// is answered as the person would. False when nothing came in time.
    fn take_one(&mut self, wait: Duration) -> bool {
        let Some(message) = self.next_raw(wait) else {
            return false;
        };
        let method = message.get("method").and_then(Value::as_str);
        match (method, message.get("id")) {
            (Some(method), Some(id)) => self.answer_the_server(method, id.clone(), &message),
            (Some(_), None) => self.notifications.push(message),
            (None, Some(id)) => {
                if let Some(id) = id.as_u64() {
                    self.answers.insert(id, message);
                }
            }
            (None, None) => {}
        }
        true
    }

    /// Writes an answer to the server, if it still reads.
    fn reply(&mut self, message: &Value) {
        if let Some(input) = self.input.as_mut() {
            let _ = input
                .write_all(format!("{message}\n").as_bytes())
                .and_then(|()| input.flush());
        }
    }

    /// Answers a request of the server. The approval form is answered as
    /// the person would. Nothing else is something this client can do.
    fn answer_the_server(&mut self, method: &str, id: Value, request: &Value) {
        if method != "elicitation/create" {
            self.reply(&json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": "Method not found" }
            }));
            return;
        }
        let params = request["params"].clone();
        // The form's one field, from the form itself.
        let field = params["requestedSchema"]["required"][0]
            .as_str()
            .unwrap_or("decision")
            .to_owned();
        self.questions.push(params);
        let result = match &self.person {
            Human::Accepts => json!({ "action": "accept", "content": { field: "Accept" } }),
            Human::Declines => json!({ "action": "decline" }),
            Human::Cancels => json!({ "action": "cancel" }),
            Human::ChoosesDecline => {
                json!({ "action": "accept", "content": { field: "Decline" } })
            }
            Human::SubmitsNothing => json!({ "action": "accept" }),
            Human::Sends(result) => result.clone(),
            Human::Errors => {
                self.reply(&json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32603, "message": "the dialog could not be shown" }
                }));
                return;
            }
            Human::Silent => {
                self.open_questions.push(id);
                return;
            }
        };
        self.reply(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    // ----- The agent -----

    /// `tools/list`: the tools, as the server gives them.
    #[track_caller]
    pub fn tools(&mut self) -> Vec<Value> {
        self.request("tools/list", json!({}))["tools"]
            .as_array()
            .expect("tools/list gives its tools")
            .clone()
    }

    /// Calls a tool and returns its id, without waiting for the result.
    #[track_caller]
    pub fn begin_call(&mut self, tool: &str, arguments: Value) -> u64 {
        self.begin(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        )
    }

    /// The result of the call `id`. Panics when the server answered with a
    /// JSON-RPC error.
    #[track_caller]
    pub fn result_of(&mut self, id: u64) -> ToolResult {
        let answer = self.answer_to(id);
        match answer.get("result") {
            Some(result) => tool_result(result),
            None => panic!("the call was answered with an error: {answer}"),
        }
    }

    /// Calls a tool and returns its result.
    #[track_caller]
    pub fn call(&mut self, tool: &str, arguments: Value) -> ToolResult {
        let id = self.begin_call(tool, arguments);
        self.result_of(id)
    }

    /// Cancels a request that is under way, as an agent tool does when its
    /// user presses escape.
    #[track_caller]
    pub fn cancel(&mut self, id: u64) {
        self.send(&json!({
            "jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": { "requestId": id, "reason": "the user pressed escape" }
        }));
    }

    /// Waits until the server has sent `count` approval forms in all, and
    /// returns the parameters of the last one.
    #[track_caller]
    pub fn wait_for_question(&mut self, count: usize) -> Value {
        let deadline = Instant::now() + PATIENCE;
        while self.questions.len() < count {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(self.take_one(left), "the server never asked the person");
        }
        self.questions[count - 1].clone()
    }

    /// The next notification with this method that no test has looked at
    /// yet, waiting for it when it has not come.
    #[track_caller]
    pub fn notification(&mut self, method: &str) -> Value {
        self.notification_within(method, PATIENCE)
            .unwrap_or_else(|| panic!("the server never sent {method}"))
    }

    /// [`Agent::notification`], or `None` when none came within `wait`.
    pub fn notification_within(&mut self, method: &str, wait: Duration) -> Option<Value> {
        let deadline = Instant::now() + wait;
        loop {
            while self.seen_notifications < self.notifications.len() {
                let notification = self.notifications[self.seen_notifications].clone();
                self.seen_notifications += 1;
                if notification["method"] == method {
                    return Some(notification);
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if !self.take_one(left) {
                return None;
            }
        }
    }

    /// Reads whatever the server sends for a while, and answers it.
    pub fn listen_for(&mut self, time: Duration) {
        let until = Instant::now() + time;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || !self.take_one(left) {
                return;
            }
        }
    }

    // ----- The end -----

    /// Closes the server's standard input, as a client does that goes
    /// away, and leaves the process running.
    pub fn close_input(&mut self) {
        self.input = None;
    }

    /// Sends the server a signal, as `kill -<name> <pid>` does.
    #[track_caller]
    pub fn signal(&self, name: &str) {
        let sent = Command::new("kill")
            .arg(format!("-{name}"))
            .arg(self.pid().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        assert!(sent, "kill -{name} {} failed", self.pid());
    }

    /// Waits for the process to end by itself and returns what it left.
    /// Panics when it is still there after [`PATIENCE`].
    #[track_caller]
    pub fn ended(mut self) -> Ended {
        let started = Instant::now();
        let status = loop {
            match self.child.try_wait().expect("the server can be waited for") {
                Some(status) => break status.code(),
                None => {
                    assert!(
                        started.elapsed() < PATIENCE,
                        "the server did not end within {} seconds",
                        PATIENCE.as_secs()
                    );
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        };
        let took = started.elapsed();
        // The process is gone, so its pipes are closed: both readers end.
        let stderr = self
            .stderr
            .recv_timeout(PATIENCE)
            .expect("standard error closes with the process");
        while self.take_one(Duration::from_millis(200)) {}
        Ended {
            status,
            took,
            lines: self.lines.lock().unwrap().clone(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        }
    }

    /// Ends the session as a client does: closes the server's standard
    /// input, and waits for the process to end.
    #[track_caller]
    pub fn close(mut self) -> Ended {
        self.close_input();
        self.ended()
    }

    /// Sends a signal and waits for the process to end.
    #[track_caller]
    pub fn end_with(self, signal: &str) -> Ended {
        self.signal(signal);
        self.ended()
    }
}

/// Reads a `tools/call` result.
fn tool_result(result: &Value) -> ToolResult {
    let content = result["content"].as_array().cloned().unwrap_or_default();
    let text: Vec<&str> = content
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    ToolResult {
        text: text.join("\n"),
        is_error: result["isError"] == true,
        blocks: content.len(),
    }
}
