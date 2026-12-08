//! A daemon that answers from a script, for the tests of the commands and of
//! the client side of the local protocol (section 9, Daemon).
//!
//! A test file includes this file by its path:
//!
//! ```ignore
//! #[path = "support/scripted_daemon.rs"]
//! mod scripted_daemon;
//! ```
//!
//! [`ScriptedDaemon`] listens on the socket of a temporary handoff folder, as
//! the real daemon does, and speaks the local protocol of
//! `daemon/protocol.rs`: one JSON object per line each way. It checks that
//! the first request of every connection is `hello`, records every line it
//! receives, and answers each request with what the test's script says.
//!
//! It owns no keys, no store and no connection to a hub. It runs on plain
//! threads, so a test with or without a Tokio runtime can use it, and it
//! stops when it is dropped.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use handoff_cli::daemon::protocol::{Call, ErrorCode, IpcError, Request, Response, Welcome};
use handoff_cli::paths::{Home, create_private_dir};
use handoff_core::ids::{Address, DeviceId};
use serde::Serialize;

/// What the scripted daemon does with one request.
#[derive(Clone, Debug)]
pub enum Answer {
    /// Answers `{"id": n, "ok": value}`.
    Ok(serde_json::Value),
    /// Answers `{"id": n, "error": {"code": ..., "message": ...}}`.
    Error(IpcError),
    /// Sends these lines exactly as they are, in place of an answer. `{id}`
    /// in a line stands for the id of the request. For what the real daemon
    /// never sends, and for pushes that come before an answer.
    Lines(Vec<String>),
    /// Sends nothing and closes the connection.
    Close,
    /// Sends nothing and keeps the connection open.
    Silence,
}

/// A success answer that carries `value`.
pub fn ok<T: Serialize>(value: &T) -> Answer {
    Answer::Ok(serde_json::to_value(value).unwrap())
}

/// A failure answer.
pub fn error(code: ErrorCode, message: &str) -> Answer {
    Answer::Error(IpcError::new(code, message))
}

/// What a scripted daemon answers to `hello`, unless the test chose another
/// answer.
pub fn welcome() -> Answer {
    ok(&Welcome {
        address: Address::parse(ADDRESS).unwrap(),
        device: DeviceId::parse(DEVICE).unwrap(),
    })
}

/// The address a scripted daemon says it is, unless the test chose another.
pub const ADDRESS: &str = "finley@localhost";
/// The device a scripted daemon says it is, unless the test chose another.
pub const DEVICE: &str = "dev_7k2m9q4x1c8p";

/// Everything a scripted daemon has seen.
#[derive(Default)]
struct Seen {
    /// Every line received, on any connection, in the order of arrival.
    lines: Vec<String>,
    /// The lines that were requests.
    requests: Vec<Request>,
    /// For each request, the `hello` its connection began with.
    greeted_as: Vec<Option<Call>>,
    /// How many connections were opened.
    connections: usize,
    /// What a client did that the protocol does not allow.
    faults: Vec<String>,
}

type Script = dyn Fn(&Call) -> Answer + Send + Sync;
type Greeting = dyn Fn(usize) -> Answer + Send + Sync;

/// How a scripted daemon is set up before it starts.
pub struct Builder {
    home: Home,
    hello: Arc<Greeting>,
}

impl Builder {
    /// What `hello` is answered with, in place of a [`Welcome`].
    pub fn hello(self, answer: Answer) -> Self {
        self.hello_with(move |_| answer.clone())
    }

    /// What `hello` is answered with on each connection: `answer` is given
    /// the number of the connection, counted from 1.
    pub fn hello_with(mut self, answer: impl Fn(usize) -> Answer + Send + Sync + 'static) -> Self {
        self.hello = Arc::new(answer);
        self
    }

    /// Starts listening. `script` is asked what to do with every request
    /// except `hello`.
    pub fn start(self, script: impl Fn(&Call) -> Answer + Send + Sync + 'static) -> ScriptedDaemon {
        ScriptedDaemon::listen(self.home, self.hello, Arc::new(script))
    }
}

/// A stand-in for the daemon of one handoff folder.
pub struct ScriptedDaemon {
    socket: PathBuf,
    seen: Arc<Mutex<Seen>>,
    stop: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl ScriptedDaemon {
    /// A scripted daemon for the folder `home`, not yet started.
    pub fn builder(home: &Home) -> Builder {
        Builder {
            home: home.clone(),
            hello: Arc::new(|_| welcome()),
        }
    }

    /// Starts a scripted daemon for the folder `home`. The folder is created
    /// with mode 0700 when it is missing. `script` is asked what to do with
    /// every request except `hello`, which is answered with a [`Welcome`].
    pub fn start(
        home: &Home,
        script: impl Fn(&Call) -> Answer + Send + Sync + 'static,
    ) -> ScriptedDaemon {
        Self::builder(home).start(script)
    }

    fn listen(home: Home, hello: Arc<Greeting>, script: Arc<Script>) -> ScriptedDaemon {
        create_private_dir(home.root()).unwrap();
        let socket = home.daemon_socket();
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        // Section 9: the daemon's socket has mode 0600.
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
        // The listening thread looks for a connection and for the sign to
        // stop in turns, so that it always ends when this is dropped.
        listener.set_nonblocking(true).unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let stop = Arc::new(AtomicBool::new(false));

        let accepting = {
            let seen = seen.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let Ok((connection, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    };
                    // On some systems a connection starts in the mode of
                    // the socket it was accepted on.
                    if connection.set_nonblocking(false).is_err() {
                        continue;
                    }
                    let number = {
                        let mut seen = seen.lock().unwrap();
                        seen.connections += 1;
                        seen.connections
                    };
                    let seen = seen.clone();
                    let script = script.clone();
                    let hello = hello(number);
                    std::thread::spawn(move || serve(connection, &seen, &hello, &*script));
                }
            })
        };
        ScriptedDaemon {
            socket,
            seen,
            stop,
            listener: Some(accepting),
        }
    }

    /// Every request received so far, `hello` included, in the order of
    /// arrival.
    pub fn requests(&self) -> Vec<Request> {
        self.seen.lock().unwrap().requests.clone()
    }

    /// Every request received so far that was not `hello`, each with the
    /// `hello` its own connection began with. Connections are open side by
    /// side, so this, and not the last `hello` that arrived, says who asked.
    pub fn calls_with_their_hello(&self) -> Vec<(Call, Call)> {
        let seen = self.seen.lock().unwrap();
        seen.requests
            .iter()
            .zip(&seen.greeted_as)
            .filter(|(request, _)| !matches!(request.call, Call::Hello(_)))
            .filter_map(|(request, hello)| Some((hello.clone()?, request.call.clone())))
            .collect()
    }

    /// Every request received so far except `hello`.
    pub fn calls(&self) -> Vec<Call> {
        self.requests()
            .into_iter()
            .map(|request| request.call)
            .filter(|call| !matches!(call, Call::Hello(_)))
            .collect()
    }

    /// The method names of [`ScriptedDaemon::calls`], such as
    /// `["describe", "accept"]`.
    pub fn methods(&self) -> Vec<String> {
        self.calls().iter().map(method_of).collect()
    }

    /// Every line received so far, exactly as it arrived. A test searches
    /// these for what must never reach the daemon.
    pub fn lines(&self) -> Vec<String> {
        self.seen.lock().unwrap().lines.clone()
    }

    /// How many connections were opened so far.
    pub fn connections(&self) -> usize {
        self.seen.lock().unwrap().connections
    }

    /// What clients did that the protocol does not allow: a first request
    /// that is not `hello`, a second `hello`, or a line that is no request.
    pub fn faults(&self) -> Vec<String> {
        self.seen.lock().unwrap().faults.clone()
    }
}

impl Drop for ScriptedDaemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// The name of a call's method, as it is written on the wire.
pub fn method_of(call: &Call) -> String {
    serde_json::to_value(call).unwrap()["method"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Serves one connection until the client closes it.
fn serve(connection: UnixStream, seen: &Mutex<Seen>, hello: &Answer, script: &Script) {
    let Ok(mut writer) = connection.try_clone() else {
        return;
    };
    let mut greeted = false;
    let mut greeted_as: Option<Call> = None;
    for line in BufReader::new(connection).lines() {
        let Ok(line) = line else {
            return;
        };
        seen.lock().unwrap().lines.push(line.clone());
        let request: Request = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(_) => {
                seen.lock()
                    .unwrap()
                    .faults
                    .push(format!("not a request: {line}"));
                let answer = Response::error(0, IpcError::new(ErrorCode::Invalid, "not a request"));
                if send(&mut writer, &serde_json::to_string(&answer).unwrap()).is_err() {
                    return;
                }
                continue;
            }
        };
        let is_hello = matches!(request.call, Call::Hello(_));
        if is_hello && greeted_as.is_none() {
            greeted_as = Some(request.call.clone());
        }
        {
            let mut seen = seen.lock().unwrap();
            seen.requests.push(request.clone());
            seen.greeted_as.push(greeted_as.clone());
        }

        let answer = match (greeted, is_hello) {
            (false, true) => {
                greeted = true;
                hello.clone()
            }
            (false, false) => {
                seen.lock().unwrap().faults.push(format!(
                    "the first request was {}, not hello",
                    method_of(&request.call)
                ));
                let refusal = Response::error(
                    request.id,
                    IpcError::new(ErrorCode::Invalid, "the first request must be hello"),
                );
                let _ = send(&mut writer, &serde_json::to_string(&refusal).unwrap());
                return;
            }
            (true, true) => {
                seen.lock()
                    .unwrap()
                    .faults
                    .push("hello was sent twice".to_owned());
                error(ErrorCode::Invalid, "hello was sent twice")
            }
            (true, false) => script(&request.call),
        };
        let lines = match answer {
            Answer::Ok(value) => vec![
                serde_json::to_string(&Response {
                    id: request.id,
                    ok: Some(value),
                    error: None,
                })
                .unwrap(),
            ],
            Answer::Error(error) => {
                vec![serde_json::to_string(&Response::error(request.id, error)).unwrap()]
            }
            Answer::Lines(lines) => lines
                .iter()
                .map(|line| line.replace("{id}", &request.id.to_string()))
                .collect(),
            Answer::Close => return,
            Answer::Silence => continue,
        };
        for line in lines {
            if send(&mut writer, &line).is_err() {
                return;
            }
        }
    }
}

fn send(writer: &mut UnixStream, line: &str) -> std::io::Result<()> {
    writer.write_all(line.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}
