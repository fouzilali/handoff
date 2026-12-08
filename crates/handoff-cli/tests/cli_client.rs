//! The client side of the local protocol (section 9, Daemon): talking to a
//! daemon that runs, and starting one when none does.
//!
//! The first half runs [`DaemonClient`] against the scripted daemon of
//! `tests/support`. The second half lets it start a daemon. No test starts
//! the real `handoff daemon`: the client is given a stand-in program, a small
//! shell script the test writes, which either does one thing and exits or
//! runs this very test program again as a daemon that only knows `hello`.

#![cfg(unix)]

#[path = "support/scripted_daemon.rs"]
mod scripted_daemon;

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use handoff_cli::client::{ClientError, DaemonClient, Launch, pipe_name};
use handoff_cli::daemon::core::FolderLock;
use handoff_cli::daemon::protocol::{
    Call, Done, ErrorCode, Hello, MAX_LINE_BYTES, NoticeKind, Push, Released, Request, Response,
    StatusInfo, Welcome,
};
use handoff_cli::paths::{HOME_VAR, Home, create_private_dir};
use handoff_core::api::MessageState;
use handoff_core::ids::{Address, DeviceId, Handle, MessageId, SessionId};
use handoff_core::keys::AccountKey;
use scripted_daemon::{ADDRESS, Answer, DEVICE, ScriptedDaemon, error, ok, welcome};
use serde_json::json;
use tempfile::TempDir;

/// How long a test waits for something that should happen at once. The
/// machine may be busy with other builds.
const WAIT: Duration = Duration::from_secs(60);

/// The variable that tells this test program to act as something else. See
/// [`standin`].
const ROLE: &str = "HANDOFF_TEST_ROLE";
/// The folder the stand-in works for.
const ROLE_HOME: &str = "HANDOFF_TEST_HOME";
/// The file the stand-in daemon writes its notes to.
const ROLE_NOTES: &str = "HANDOFF_TEST_NOTES";
/// The program the stand-in client gives to `connect_with`.
const ROLE_PROGRAM: &str = "HANDOFF_TEST_PROGRAM";

/// A temporary folder with a handoff folder in it.
struct Sandbox {
    dir: TempDir,
    home: Home,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = home_at(&dir.path().join("home"));
        create_private_dir(home.root()).unwrap();
        Self { dir, home }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Writes an executable shell script and returns its path.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.path(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    /// A stand-in for `handoff daemon` that counts how often it was started
    /// and then exits without listening.
    fn counting_program(&self) -> PathBuf {
        self.script(
            "count",
            &format!("echo started >> '{}'", self.path("launches").display()),
        )
    }

    /// A stand-in for `handoff daemon` that counts how often it was started
    /// and then becomes a daemon that knows `hello`: this test program, run
    /// again in the role of a daemon.
    fn daemon_program(&self) -> PathBuf {
        self.script(
            "daemon",
            &format!(
                "echo started >> '{launches}'\n\
                 {ROLE}=daemon {ROLE_HOME}='{home}' {ROLE_NOTES}='{notes}' \
                 exec '{exe}' standin --exact --nocapture --test-threads=1",
                launches = self.path("launches").display(),
                home = self.home.root().display(),
                notes = self.path("notes").display(),
                exe = std::env::current_exe().unwrap().display(),
            ),
        )
    }

    /// How often a stand-in program of this sandbox was started.
    fn launches(&self) -> usize {
        lines_of(&self.path("launches")).len()
    }

    /// The notes of the stand-in daemons of this sandbox that start with
    /// `word`.
    fn notes(&self, word: &str) -> Vec<String> {
        lines_of(&self.path("notes"))
            .into_iter()
            .filter(|line| line.split(' ').next() == Some(word))
            .collect()
    }
}

fn home_at(folder: &Path) -> Home {
    let folder = folder.to_path_buf();
    Home::resolve(move |name| (name == HOME_VAR).then(|| OsString::from(folder.as_os_str())))
        .unwrap()
}

fn lines_of(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn launch(program: PathBuf, wait: Duration) -> Launch {
    Launch { program, wait }
}

fn message_id() -> MessageId {
    MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap()
}

fn status_info() -> StatusInfo {
    StatusInfo {
        address: Address::parse(ADDRESS).unwrap(),
        hub: "http://localhost:8787".to_owned(),
        device: DeviceId::parse(DEVICE).unwrap(),
        device_name: "macbook".to_owned(),
        connected: true,
        reachable: true,
        removed: false,
        contacts: vec![Handle::parse("elena").unwrap()],
        devices: Vec::new(),
        sessions: None,
        waiting: 1,
        held: 0,
        queued: 0,
    }
}

/// Connects as a command to a daemon that must be running already: the
/// program it would start only counts. The daemon has all the time a busy
/// machine may need to answer.
async fn connect(sandbox: &Sandbox) -> Result<DaemonClient, ClientError> {
    DaemonClient::connect_with(
        &sandbox.home,
        Hello::Cli,
        &launch(sandbox.counting_program(), WAIT),
    )
    .await
}

// ----- A daemon that runs -----

#[tokio::test]
async fn connect_says_hello_as_a_command_before_anything_else() {
    let sandbox = Sandbox::new();
    let daemon = ScriptedDaemon::start(&sandbox.home, |_| ok(&status_info()));

    let mut client = connect(&sandbox).await.unwrap();
    assert_eq!(
        client.welcome(),
        &Welcome {
            address: Address::parse(ADDRESS).unwrap(),
            device: DeviceId::parse(DEVICE).unwrap(),
        }
    );
    let status: StatusInfo = client.call(Call::Status).await.unwrap();
    assert_eq!(status, status_info());

    let requests = daemon.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].call, Call::Hello(Hello::Cli));
    assert_eq!(requests[1].call, Call::Status);
    assert_ne!(
        requests[0].id, requests[1].id,
        "each request has its own id"
    );
    assert_eq!(daemon.faults(), Vec::<String>::new());
    assert_eq!(daemon.connections(), 1);
    assert_eq!(
        sandbox.launches(),
        0,
        "a daemon that answers is not started again"
    );
}

#[tokio::test]
async fn every_request_is_one_line_of_json() {
    let sandbox = Sandbox::new();
    let daemon = ScriptedDaemon::start(&sandbox.home, |_| ok(&Done {}));
    let mut client = connect(&sandbox).await.unwrap();

    let _: Done = client
        .call(Call::ContactsAdd {
            link: "a link\nwith a line feed\r\nand \u{2028} a separator".to_owned(),
            approved: handoff_core::ids::Handle::parse("elena").unwrap(),
        })
        .await
        .unwrap();

    let lines = daemon.lines();
    assert_eq!(lines.len(), 2, "hello and one request: {lines:?}");
    for line in &lines {
        let request: Request = serde_json::from_str(line).unwrap();
        assert_eq!(serde_json::to_string(&request).unwrap(), *line);
    }
    assert_eq!(
        daemon.calls(),
        [Call::ContactsAdd {
            link: "a link\nwith a line feed\r\nand \u{2028} a separator".to_owned(),
            approved: handoff_core::ids::Handle::parse("elena").unwrap(),
        }]
    );
}

#[tokio::test]
async fn an_answer_is_matched_to_its_request_by_id() {
    let sandbox = Sandbox::new();
    let released = Released {
        id: message_id(),
        state: MessageState::Waiting,
    };
    let answer = serde_json::to_value(&released).unwrap();
    let _daemon = ScriptedDaemon::start(&sandbox.home, move |_| {
        Answer::Lines(vec![
            // An answer to some other request comes first.
            json!({ "id": 4_000_000_000_u64, "error": { "code": "internal", "message": "not yours" } })
                .to_string(),
            format!("{{\"id\": {{id}}, \"ok\": {answer}}}"),
        ])
    });
    let mut client = connect(&sandbox).await.unwrap();

    let got: Released = client
        .call(Call::Release { id: message_id() })
        .await
        .unwrap();
    assert_eq!(got, released);
    // The connection is still good for the next request.
    let again: Released = client
        .call(Call::Release { id: message_id() })
        .await
        .unwrap();
    assert_eq!(again, released);
}

fn notice(kind: NoticeKind) -> Push {
    Push::Notice {
        kind,
        id: message_id(),
        from: Address::parse("elena@localhost").unwrap(),
        line: "Handoff from elena@localhost: \"hello\" (no files) msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV"
            .to_owned(),
    }
}

/// A script that sends two pushes, one of a kind this client does not know,
/// before each answer.
fn pushing_script() -> impl Fn(&Call) -> Answer + Send + Sync + 'static {
    |_| {
        Answer::Lines(vec![
            serde_json::to_string(&notice(NoticeKind::New)).unwrap(),
            json!({ "event": "something-newer", "detail": 1 }).to_string(),
            serde_json::to_string(&notice(NoticeKind::Cancelled)).unwrap(),
            "{\"id\": {id}, \"ok\": {}}".to_owned(),
        ])
    }
}

#[tokio::test]
async fn a_command_skips_what_the_daemon_sends_without_being_asked() {
    let sandbox = Sandbox::new();
    let _daemon = ScriptedDaemon::start(&sandbox.home, pushing_script());
    let mut client = connect(&sandbox).await.unwrap();

    for _ in 0..3 {
        let done: Done = client.call(Call::Invite).await.unwrap();
        assert_eq!(done, Done {});
    }
}

#[tokio::test]
async fn a_session_can_take_the_pushes_instead() {
    let sandbox = Sandbox::new();
    let daemon = ScriptedDaemon::start(&sandbox.home, pushing_script());
    let hello = Hello::Session {
        session: SessionId::parse("ses_7k2m9q4x1c8p").unwrap(),
        client: "test".to_owned(),
        cwd: sandbox.path("work"),
        custom_name: None,
    };
    let mut client = DaemonClient::connect_with(
        &sandbox.home,
        hello.clone(),
        &launch(sandbox.counting_program(), Duration::from_secs(1)),
    )
    .await
    .unwrap();
    let mut pushes = client
        .take_pushes()
        .expect("the pushes are there to take once");
    assert!(client.take_pushes().is_none(), "and only once");

    let _: Done = client.call(Call::Invite).await.unwrap();

    // Both known pushes arrive, in order. The unknown one is skipped.
    let first = tokio::time::timeout(WAIT, pushes.recv()).await.unwrap();
    assert_eq!(first, Some(notice(NoticeKind::New)));
    let second = tokio::time::timeout(WAIT, pushes.recv()).await.unwrap();
    assert_eq!(second, Some(notice(NoticeKind::Cancelled)));

    assert_eq!(daemon.requests()[0].call, Call::Hello(hello));

    // When the client is gone, so is the stream of pushes.
    drop(client);
    let end = tokio::time::timeout(WAIT, pushes.recv()).await.unwrap();
    assert_eq!(end, None);
}

#[tokio::test]
async fn the_daemons_error_keeps_its_code_and_its_message() {
    let sandbox = Sandbox::new();
    let _daemon = ScriptedDaemon::start(&sandbox.home, |_| {
        error(
            ErrorCode::AlreadyClaimed,
            "another session holds this message",
        )
    });
    let mut client = connect(&sandbox).await.unwrap();

    let failure = client
        .call::<Released>(Call::Release { id: message_id() })
        .await
        .unwrap_err();
    let ClientError::Daemon(ipc) = &failure else {
        panic!("not the daemon's error: {failure:?}");
    };
    assert_eq!(ipc.code, ErrorCode::AlreadyClaimed);
    assert_eq!(ipc.message, "another session holds this message");
    assert_eq!(failure.code(), Some(ErrorCode::AlreadyClaimed));
    // The daemon's text is what a person is shown, as it is.
    assert_eq!(failure.to_string(), "another session holds this message");
}

#[tokio::test]
async fn a_refused_hello_is_the_daemons_error_and_starts_nothing() {
    let sandbox = Sandbox::new();
    let _daemon = ScriptedDaemon::builder(&sandbox.home)
        .hello(error(
            ErrorCode::NotSignedIn,
            "Run `npx @handoffmd/cli init` in a terminal",
        ))
        .start(|_| ok(&Done {}));

    let failure = connect(&sandbox).await.expect_err("hello was refused");
    assert_eq!(failure.code(), Some(ErrorCode::NotSignedIn));
    assert_eq!(
        failure.to_string(),
        "Run `npx @handoffmd/cli init` in a terminal"
    );
    assert_eq!(sandbox.launches(), 0);
}

#[tokio::test]
async fn a_daemon_that_accepts_and_never_answers_is_an_error_not_a_wait() {
    let sandbox = Sandbox::new();
    let _daemon = ScriptedDaemon::builder(&sandbox.home)
        .hello(Answer::Silence)
        .start(|_| ok(&Done {}));

    // The client gives the daemon one second, and the test gives the client
    // much longer than that.
    let patient_for_a_second = launch(sandbox.counting_program(), Duration::from_secs(1));
    let connecting = DaemonClient::connect_with(&sandbox.home, Hello::Cli, &patient_for_a_second);
    let failure = tokio::time::timeout(WAIT, connecting)
        .await
        .expect("connecting must end when the daemon stays silent")
        .expect_err("hello was never answered");
    assert!(
        matches!(failure, ClientError::Unreachable { .. }),
        "{failure:?}"
    );
    assert!(failure.to_string().contains("did not answer"), "{failure}");
    assert!(failure.to_string().contains("daemon.log"), "{failure}");
    // A daemon is there. Starting another would not help.
    assert_eq!(sandbox.launches(), 0);
}

#[tokio::test]
async fn a_daemon_that_hangs_up_on_hello_counts_as_no_daemon() {
    let sandbox = Sandbox::new();
    // A daemon on its way out takes a connection and closes it. Here the
    // first two connections end that way, and the third is answered.
    let daemon = ScriptedDaemon::builder(&sandbox.home)
        .hello_with(|connection| {
            if connection <= 2 {
                Answer::Close
            } else {
                welcome()
            }
        })
        .start(|_| ok(&Done {}));

    let mut client = DaemonClient::connect_with(
        &sandbox.home,
        Hello::Cli,
        &launch(sandbox.counting_program(), WAIT),
    )
    .await
    .unwrap();
    let _: Done = client.call(Call::Invite).await.unwrap();

    assert_eq!(daemon.connections(), 3, "it tried until it was answered");
    // After the first hang-up the client started a daemon, as it does when
    // nothing answers. The program may still be on its way to say so.
    let deadline = Instant::now() + WAIT;
    while sandbox.launches() == 0 {
        assert!(Instant::now() < deadline, "no daemon was started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn an_answer_this_client_cannot_read_is_blamed_on_another_version_of_the_daemon() {
    // The text `Response::into_result` gives for an answer of the wrong shape.
    let expected = Response {
        id: 1,
        ok: Some(json!({ "unexpected": true })),
        error: None,
    }
    .into_result::<Released>()
    .unwrap_err()
    .message;
    assert!(expected.contains("older daemon"), "{expected}");

    for odd in [
        // An answer whose result has another shape.
        "{\"id\": {id}, \"ok\": {\"unexpected\": true}}".to_owned(),
        // An answer with neither a result nor an error.
        "{\"id\": {id}}".to_owned(),
        // An error with a code this version does not know.
        "{\"id\": {id}, \"error\": {\"code\": \"brand_new\", \"message\": \"m\"}}".to_owned(),
        // Something that is not an answer at all.
        "{\"hello\": \"there\"}".to_owned(),
        "not json".to_owned(),
        "".to_owned(),
    ] {
        let sandbox = Sandbox::new();
        let line = odd.clone();
        let _daemon =
            ScriptedDaemon::start(&sandbox.home, move |_| Answer::Lines(vec![line.clone()]));
        let mut client = connect(&sandbox).await.unwrap();

        let failure = tokio::time::timeout(
            WAIT,
            client.call::<Released>(Call::Release { id: message_id() }),
        )
        .await
        .unwrap_or_else(|_| panic!("no answer to {odd:?}"))
        .unwrap_err();
        assert!(
            matches!(failure, ClientError::Unreadable),
            "{odd:?}: {failure:?}"
        );
        assert_eq!(failure.to_string(), expected, "{odd:?}");
        assert_eq!(failure.code(), None, "the daemon did not say this: {odd:?}");
    }
}

#[tokio::test]
async fn a_connection_that_ends_before_the_answer_is_an_error_not_a_wait() {
    let sandbox = Sandbox::new();
    let _daemon = ScriptedDaemon::start(&sandbox.home, |_| Answer::Close);
    let mut client = connect(&sandbox).await.unwrap();

    let failure = tokio::time::timeout(
        WAIT,
        client.call::<Released>(Call::Release { id: message_id() }),
    )
    .await
    .expect("the call must end when the connection does")
    .unwrap_err();
    assert!(
        matches!(failure, ClientError::Disconnected { .. }),
        "{failure:?}"
    );
    assert_eq!(failure.code(), None);

    // And every later call fails the same way, at once.
    let again = tokio::time::timeout(WAIT, client.call::<Done>(Call::Invite))
        .await
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(again, ClientError::Disconnected { .. }),
        "{again:?}"
    );
}

/// The limit is the one the daemon reads by, `MAX_LINE_BYTES`: a request of
/// one byte more is not sent, and one of exactly that many bytes is.
#[tokio::test]
async fn a_request_too_large_for_one_line_of_the_protocol_is_not_sent() {
    let sandbox = Sandbox::new();
    let daemon = ScriptedDaemon::start(&sandbox.home, |_| ok(&Done {}));
    let mut client = connect(&sandbox).await.unwrap();
    // A request with a link of `n` bytes is this much longer than `n`. The
    // ids of the requests made here have one digit each.
    let around_the_link = serde_json::to_vec(&Request {
        id: 2,
        call: Call::ContactsAdd {
            link: String::new(),
            approved: handoff_core::ids::Handle::parse("elena").unwrap(),
        },
    })
    .unwrap()
    .len();
    let largest = MAX_LINE_BYTES - around_the_link;

    let failure = client
        .call::<Done>(Call::ContactsAdd {
            link: "x".repeat(largest + 1),
            approved: handoff_core::ids::Handle::parse("elena").unwrap(),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(failure, ClientError::NotSent { .. }),
        "{failure:?}"
    );
    assert!(failure.to_string().contains("2 MiB"), "{failure}");
    assert_eq!(daemon.calls(), [], "nothing of it was sent");

    // The connection is still good, and the largest request there is goes
    // out as one line of exactly the limit.
    let _: Done = client
        .call(Call::ContactsAdd {
            link: "x".repeat(largest),
            approved: handoff_core::ids::Handle::parse("elena").unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(daemon.calls().len(), 1);
    assert_eq!(daemon.lines().last().unwrap().len(), MAX_LINE_BYTES);
}

/// Section 9: the folder has mode 0700. In a folder other users can get
/// into, whatever listens on the socket may be anybody's, and a request may
/// hold a message body or an invite link.
#[tokio::test]
async fn a_folder_other_users_can_get_into_is_not_connected_to() {
    let sandbox = Sandbox::new();
    let daemon = ScriptedDaemon::start(&sandbox.home, |_| ok(&Done {}));
    let folder = sandbox.home.root();

    for mode in [0o750, 0o705, 0o701, 0o777] {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
        let failure = connect(&sandbox).await.expect_err("the folder is open");
        assert!(
            matches!(failure, ClientError::FolderOpen(_)),
            "{mode:o}: {failure:?}"
        );
        assert_eq!(
            failure.to_string(),
            format!("{folder:?} is open to other users. To fix it, run: chmod 700 {folder:?}")
        );
        assert_eq!(failure.code(), None);
    }
    assert_eq!(daemon.connections(), 0, "nothing was connected to");
    assert_eq!(sandbox.launches(), 0, "nothing was started");

    // Closed again, the folder is as good as any.
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    connect(&sandbox).await.unwrap();
}

// ----- Starting the daemon -----

#[tokio::test]
async fn connect_starts_the_daemon_once_and_connects() {
    let sandbox = Sandbox::new();
    let program = sandbox.daemon_program();
    assert!(!sandbox.home.daemon_socket().exists());

    let first =
        DaemonClient::connect_with(&sandbox.home, Hello::Cli, &launch(program.clone(), WAIT))
            .await
            .unwrap();
    assert_eq!(sandbox.launches(), 1);
    assert_eq!(sandbox.notes("listening").len(), 1);

    // The next client finds that daemon and starts nothing.
    let second = DaemonClient::connect_with(&sandbox.home, Hello::Cli, &launch(program, WAIT))
        .await
        .unwrap();
    assert_eq!(second.welcome(), first.welcome());
    assert_eq!(sandbox.launches(), 1);
    assert_eq!(sandbox.notes("listening").len(), 1);
}

#[tokio::test]
async fn two_clients_at_once_end_up_on_one_daemon() {
    let sandbox = Sandbox::new();
    let program = sandbox.daemon_program();

    let one = launch(program.clone(), WAIT);
    let two = launch(program, WAIT);
    let (first, second) = tokio::join!(
        DaemonClient::connect_with(&sandbox.home, Hello::Cli, &one),
        DaemonClient::connect_with(&sandbox.home, Hello::Cli, &two),
    );
    let (first, second) = (first.unwrap(), second.unwrap());

    // Each may have started a daemon, and more than one. Only one of those
    // stays, and both clients talk to it.
    assert_eq!(first.welcome().device, second.welcome().device);
    assert!(sandbox.launches() >= 1);
    assert_eq!(sandbox.notes("listening").len(), 1);
    // Every other one found the folder in use and left. The last of them
    // may still be on its way out.
    let deadline = Instant::now() + WAIT;
    while sandbox.notes("lost").len() != sandbox.launches() - 1 {
        assert!(
            Instant::now() < deadline,
            "{} were started, and {:?} left",
            sandbox.launches(),
            sandbox.notes("lost")
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(sandbox.notes("listening").len(), 1);
}

/// A daemon that is on its way out has removed its socket and holds the
/// folder's lock a moment longer. A daemon started in that moment finds the
/// folder in use and exits. The client must not be left waiting for it.
#[tokio::test]
async fn a_daemon_that_found_the_folder_still_in_use_is_started_again() {
    let sandbox = Sandbox::new();
    let program = sandbox.daemon_program();
    // The daemon that is leaving: it holds the lock, and no socket.
    let leaving = FolderLock::try_acquire(&sandbox.home).unwrap().unwrap();
    let notes = sandbox.path("notes");
    // It lets go once a new daemon has found the folder in use.
    let holder = std::thread::spawn(move || {
        let deadline = Instant::now() + WAIT;
        while !lines_of(&notes)
            .iter()
            .any(|line| line.starts_with("lost "))
        {
            assert!(Instant::now() < deadline, "no daemon was started");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(leaving);
    });

    let client = DaemonClient::connect_with(&sandbox.home, Hello::Cli, &launch(program, WAIT))
        .await
        .unwrap();
    holder.join().unwrap();

    assert_eq!(client.welcome().address.to_string(), "standin@localhost");
    assert!(!sandbox.notes("lost").is_empty());
    assert_eq!(sandbox.notes("listening").len(), 1);
    assert!(sandbox.launches() >= 2, "{}", sandbox.launches());
}

#[tokio::test]
async fn a_socket_file_nobody_listens_on_does_not_keep_the_daemon_from_starting() {
    let sandbox = Sandbox::new();
    // What a daemon that was killed leaves behind.
    drop(UnixListener::bind(sandbox.home.daemon_socket()).unwrap());
    assert!(sandbox.home.daemon_socket().exists());

    let client = DaemonClient::connect_with(
        &sandbox.home,
        Hello::Cli,
        &launch(sandbox.daemon_program(), WAIT),
    )
    .await
    .unwrap();
    assert_eq!(client.welcome().address.to_string(), "standin@localhost");
    assert_eq!(sandbox.launches(), 1);
}

#[tokio::test]
async fn a_program_that_never_listens_gives_the_error_that_names_the_log() {
    let sandbox = Sandbox::new();
    let started = Instant::now();

    let failure = DaemonClient::connect_with(
        &sandbox.home,
        Hello::Cli,
        &launch(sandbox.counting_program(), Duration::from_secs(2)),
    )
    .await
    .expect_err("nothing listens");

    assert!(
        started.elapsed() >= Duration::from_secs(2),
        "it kept trying"
    );
    assert!(
        matches!(failure, ClientError::Unreachable { .. }),
        "{failure:?}"
    );
    // The program was started. On a busy machine it may take a while to
    // say so.
    let deadline = Instant::now() + WAIT;
    while sandbox.launches() == 0 {
        assert!(Instant::now() < deadline, "no daemon was started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // A daemon that has gone is started again after a pause that doubles:
    // a few times in two seconds, and not once for every try to connect.
    assert!(sandbox.launches() <= 5, "{}", sandbox.launches());
    assert_eq!(failure.code(), None);
    let text = failure.to_string();
    assert!(
        text.contains("no daemon came up within 2 seconds"),
        "{text}"
    );
    assert!(text.contains("daemon.log"), "{text}");
    assert!(
        text.contains(&sandbox.home.daemon_log().display().to_string()),
        "{text}"
    );
    assert!(text.contains("`handoff daemon`"), "{text}");
    assert!(text.contains("foreground"), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");
}

/// A line of `daemon.log` as the daemon writes it: when, how grave, which
/// module, and then what happened with its reason code.
fn log_line(what: &str) -> String {
    format!("2026-11-26T10:00:00.000000Z ERROR handoff_cli::daemon: {what}")
}

/// Section 9, Daemon: "A daemon that cannot start writes the reason code to
/// `daemon.log` when it can open the file, so a command that waited for it
/// in vain can point there."
#[tokio::test]
async fn a_daemon_that_could_not_start_is_reported_with_what_it_wrote_to_its_log() {
    let sandbox = Sandbox::new();
    let log = sandbox.home.daemon_log();
    // What an earlier daemon left in the log.
    let old = log_line("the daemon stopped reason=\"idle\"");
    std::fs::write(&log, format!("{old}\n")).unwrap();
    // A stand-in for a daemon that cannot start: it writes why to the log,
    // as the daemon does, and exits.
    let wrote = log_line("the daemon could not start reason=\"device_key_open_to_others\"");
    let program = sandbox.script(
        "cannot-start",
        &format!("echo '{wrote}' >> '{}'", log.display()),
    );

    let failure = DaemonClient::connect_with(&sandbox.home, Hello::Cli, &launch(program, WAIT))
        .await
        .expect_err("nothing listens");

    assert!(
        matches!(failure, ClientError::Unreachable { .. }),
        "{failure:?}"
    );
    let text = failure.to_string();
    // The command does not wait for a daemon that has ended and said why.
    assert!(
        text.starts_with(
            "could not reach the handoff daemon: the daemon ended as soon as it was started"
        ),
        "{text}"
    );
    assert!(!text.contains("came up within"), "{text}");
    // What the daemon's last line reports, without when and by which module.
    assert!(
        text.contains(
            "The last line of its log says: the daemon could not start \
             reason=\"device_key_open_to_others\". "
        ),
        "{text}"
    );
    assert!(!text.contains("2026-11-26T10:00:00"), "{text}");
    assert!(!text.contains("ERROR"), "{text}");
    assert!(!text.contains("idle"), "{text}");
    // It still names the log and the way to see the whole reason.
    assert!(text.contains(&log.display().to_string()), "{text}");
    assert!(text.contains("`handoff daemon`"), "{text}");
    assert!(text.contains("foreground"), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");
}

#[tokio::test]
async fn a_line_that_was_in_the_log_before_the_command_is_not_given_as_the_reason() {
    let sandbox = Sandbox::new();
    // What a daemon wrote that ran and went, long before this command.
    std::fs::write(
        sandbox.home.daemon_log(),
        format!("{}\n", log_line("the daemon stopped reason=\"idle\"")),
    )
    .unwrap();

    // The daemon this command starts writes nothing: it cannot open its log.
    let failure = DaemonClient::connect_with(
        &sandbox.home,
        Hello::Cli,
        &launch(sandbox.counting_program(), Duration::from_secs(1)),
    )
    .await
    .expect_err("nothing listens");

    let text = failure.to_string();
    assert!(text.contains("no daemon came up within"), "{text}");
    assert!(!text.contains("The last line of its log"), "{text}");
    assert!(!text.contains("the daemon stopped"), "{text}");
    assert!(!text.contains("idle"), "{text}");
    assert!(text.contains("daemon.log"), "{text}");
}

/// What a log line holds is printed in a terminal. It is the daemon's own
/// file, and still nothing in it moves the cursor or fills the screen.
#[tokio::test]
async fn what_is_quoted_from_the_log_is_one_short_line_without_control_characters() {
    let sandbox = Sandbox::new();
    let log = sandbox.home.daemon_log();
    // A line with an escape sequence in it, and far too long. `printf`
    // writes the escape character itself.
    let long = "x".repeat(2000);
    let program = sandbox.script(
        "cannot-start",
        &format!(
            "printf 'when ERROR handoff_cli::daemon: the daemon could not start \\033[2J {long}\\n' >> '{}'",
            log.display()
        ),
    );

    // The client stops as soon as the daemon it started has ended and said
    // why, so the time given here is only an upper bound for a busy machine.
    let started = Instant::now();
    let failure = DaemonClient::connect_with(&sandbox.home, Hello::Cli, &launch(program, WAIT * 6))
        .await
        .expect_err("nothing listens");
    assert!(
        started.elapsed() < WAIT * 5,
        "the client waited to the end for a daemon that had said it could not start"
    );

    let text = failure.to_string();
    assert!(
        text.contains("The last line of its log says: the daemon "),
        "{text:?}"
    );
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(text.chars().all(|c| !c.is_control()), "{text:?}");
    assert!(text.len() < 1000, "{}", text.len());
    assert!(text.contains("`handoff daemon`"), "{text:?}");
}

#[tokio::test]
async fn a_program_that_cannot_be_started_is_an_error_at_once() {
    let sandbox = Sandbox::new();
    let started = Instant::now();

    let failure = DaemonClient::connect_with(
        &sandbox.home,
        Hello::Cli,
        &launch(sandbox.path("no-such-program"), WAIT),
    )
    .await
    .expect_err("there is no such program");

    assert!(started.elapsed() < WAIT, "nothing to wait for");
    assert!(
        matches!(failure, ClientError::Unreachable { .. }),
        "{failure:?}"
    );
    assert!(failure.to_string().contains("daemon.log"), "{failure}");
}

#[test]
fn the_started_daemon_has_its_own_process_group_and_no_standard_streams() {
    let sandbox = Sandbox::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = runtime
        .block_on(DaemonClient::connect_with(
            &sandbox.home,
            Hello::Cli,
            &launch(sandbox.daemon_program(), WAIT),
        ))
        .unwrap();

    // The stand-in noted its process id, its process group and whether its
    // standard streams are the null device.
    let notes = sandbox.notes("listening");
    assert_eq!(notes.len(), 1, "{notes:?}");
    let words: Vec<&str> = notes[0].split(' ').collect();
    let [_, pid, group, streams] = words[..] else {
        panic!("{notes:?}");
    };
    assert_eq!(group, pid, "the daemon leads a process group of its own");
    assert_ne!(
        group,
        process_group_of(std::process::id()),
        "so Ctrl-C at the terminal of the command does not reach it"
    );
    assert_eq!(streams, "null,null,null");
    assert_eq!(
        client.welcome().device.as_str(),
        format!("dev_{:0>12}", pid)
    );
}

/// Section 11, requirement 2: the account key is never sent to the daemon.
/// A daemon started by a command that was given the key in
/// `HANDOFF_ACCOUNT_KEY` must not inherit it: it would keep the key for as
/// long as it runs.
#[test]
fn req_02_a_daemon_the_client_starts_does_not_inherit_the_account_key() {
    let sandbox = Sandbox::new();
    let account_key = AccountKey::generate().to_display_string().to_string();
    let seen = sandbox.path("environment");
    // The stand-in for `handoff daemon` writes its environment to a file,
    // which gets its name only when it is complete.
    let program = sandbox.script(
        "env",
        &format!(
            "env > '{seen}.part' && mv '{seen}.part' '{seen}'",
            seen = seen.display()
        ),
    );

    // A command with the key in its environment: this test program again,
    // in the role of a client that connects and so starts the daemon.
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["standin", "--exact", "--nocapture", "--test-threads=1"])
        .env(ROLE, "client")
        .env(ROLE_HOME, sandbox.home.root())
        .env(ROLE_PROGRAM, &program)
        .env("HANDOFF_ACCOUNT_KEY", &account_key)
        .env("HANDOFF_TEST_MARKER", "passed on")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "the stand-in client failed: {status}");

    let deadline = Instant::now() + WAIT;
    while !seen.exists() {
        assert!(Instant::now() < deadline, "the stand-in daemon never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    let environment = std::fs::read_to_string(&seen).unwrap();

    assert!(
        !environment.contains("HANDOFF_ACCOUNT_KEY"),
        "the variable was passed on"
    );
    assert!(!environment.contains(&account_key), "the key was passed on");
    assert!(
        !environment.contains(&account_key[5..]),
        "the key was passed on"
    );
    // The rest of the environment is the command's own.
    assert!(
        environment
            .lines()
            .any(|line| line == "HANDOFF_TEST_MARKER=passed on"),
        "{environment}"
    );
    assert!(
        environment
            .lines()
            .any(|line| line == format!("{ROLE}=client")),
        "{environment}"
    );
}

#[test]
fn the_pipe_of_a_folder_is_named_after_a_hash_of_its_path() {
    let one = home_at(Path::new("/home/a/.handoff"));
    let other = home_at(Path::new("/home/b/.handoff"));

    let name = pipe_name(&one);
    let hex = name
        .strip_prefix(r"\\.\pipe\handoff-")
        .unwrap_or_else(|| panic!("{name}"));
    assert_eq!(hex.len(), 32, "16 bytes in hex: {name}");
    assert!(
        hex.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "{name}"
    );
    assert_eq!(name, pipe_name(&one), "the same folder, the same pipe");
    assert_ne!(name, pipe_name(&other), "another folder, another pipe");
    // The first 16 bytes of the BLAKE2b hash, with its 32-byte output, of
    // the path as UTF-8. This value was worked out apart from this crate,
    // with Python: hashlib.blake2b(b"/home/a/.handoff", digest_size=32).
    assert_eq!(hex, "534df5e225f55e32a896738e08e240d0");
}

// ----- The stand-ins -----

/// Not a test of its own. When [`ROLE`] is set, this test program was
/// started as a stand-in: as the daemon a client starts, or as a command
/// that connects. Without it, as in every ordinary test run, it does
/// nothing.
#[test]
fn standin() {
    match std::env::var(ROLE).ok().as_deref() {
        Some("daemon") => standin_daemon(),
        Some("client") => standin_client(),
        _ => {}
    }
}

/// A command with the environment its test gave it, which connects to the
/// daemon of a folder and thereby starts one.
fn standin_client() {
    let home = home_at(Path::new(&std::env::var_os(ROLE_HOME).unwrap()));
    let program = PathBuf::from(std::env::var_os(ROLE_PROGRAM).unwrap());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // The program it starts never listens, so this ends with an error. What
    // counts is the environment that program was given.
    let outcome = runtime.block_on(DaemonClient::connect_with(
        &home,
        Hello::Cli,
        &launch(program, Duration::from_millis(300)),
    ));
    assert!(matches!(outcome, Err(ClientError::Unreachable { .. })));
}

/// The least a daemon is to a client: it takes the folder's lock or exits,
/// listens on the folder's socket, answers `hello`, and leaves when its
/// clients have gone.
fn standin_daemon() {
    let home = home_at(Path::new(&std::env::var_os(ROLE_HOME).unwrap()));
    let notes = PathBuf::from(std::env::var_os(ROLE_NOTES).unwrap());
    let note = |line: String| {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&notes)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    };
    let pid = std::process::id();

    // Only one daemon stays for a folder (section 9, Daemon). The one that
    // does not get the lock leaves the socket alone.
    let Some(_lock) = FolderLock::try_acquire(&home).unwrap() else {
        note(format!("lost {pid}"));
        std::process::exit(0);
    };
    let socket = home.daemon_socket();
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    note(format!(
        "listening {pid} {} {}",
        process_group_of(pid),
        standard_streams()
    ));

    let active = Arc::new(AtomicUsize::new(0));
    let served = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let mut idle_since = Instant::now();
    loop {
        match listener.accept() {
            Ok((connection, _)) => {
                connection.set_nonblocking(false).unwrap();
                active.fetch_add(1, Ordering::SeqCst);
                served.store(true, Ordering::SeqCst);
                let active = active.clone();
                std::thread::spawn(move || {
                    answer_hello(connection, pid);
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
        if active.load(Ordering::SeqCst) > 0 {
            idle_since = Instant::now();
        }
        let clients_gone =
            served.load(Ordering::SeqCst) && idle_since.elapsed() > Duration::from_millis(500);
        // No process outlives its test for long, also when the test died.
        if clients_gone || started.elapsed() > Duration::from_secs(120) {
            let _ = std::fs::remove_file(&socket);
            std::process::exit(0);
        }
    }
}

fn answer_hello(connection: std::os::unix::net::UnixStream, pid: u32) {
    let mut writer = connection.try_clone().unwrap();
    for line in BufReader::new(connection).lines() {
        let Ok(line) = line else { return };
        let Ok(request) = serde_json::from_str::<Request>(&line) else {
            return;
        };
        let answer = match request.call {
            Call::Hello(_) => Response::ok(
                request.id,
                &Welcome {
                    address: Address::parse("standin@localhost").unwrap(),
                    device: DeviceId::parse(&format!("dev_{pid:0>12}")).unwrap(),
                },
            ),
            _ => Response::ok(request.id, &Done {}),
        };
        let mut line = serde_json::to_string(&answer).unwrap();
        line.push('\n');
        if writer.write_all(line.as_bytes()).is_err() {
            return;
        }
    }
}

/// The process group of a process, as `ps` reports it.
fn process_group_of(pid: u32) -> String {
    let output = std::process::Command::new("ps")
        .args(["-o", "pgid=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// `null` for each of the three standard streams that is the null device,
/// and `open` for each that is something else.
fn standard_streams() -> String {
    let null = std::fs::metadata("/dev/null").unwrap();
    let streams: Vec<&str> = (0..3)
        .map(
            |stream| match std::fs::metadata(format!("/dev/fd/{stream}")) {
                Ok(file) if file.rdev() == null.rdev() && file.ino() == null.ino() => "null",
                _ => "open",
            },
        )
        .collect();
    streams.join(",")
}
