//! Work of the daemon that is not dropped half way (sections 6 and 7).
//!
//! Receiving, sending and accepting a message each take several steps, on
//! this device and on the hub. The engines keep the store right after every
//! step, so a daemon that is killed in the middle loses nothing. Short of
//! that, a step that was begun is finished: a claim that was won is
//! recorded, and a message that was composed is queued.
//!
//! So such work does not run in the task of whoever asked for it. A client
//! that hangs up ends the task of its connection, and a stream that is lost
//! ends the time of that stream. The work itself goes on in a task of its
//! own, to its end, and nothing sets it a time limit.
//!
//! [`Operations::start`] hands the work to the daemon's main task, which
//! starts it and owns it ([`Running`]). When the daemon exits, it first
//! waits a moment for the work under way (`serve`), and then drops what
//! still runs where it stands, as when the process is killed.

use std::future::Future;
use std::pin::Pin;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tracing::instrument::WithSubscriber;

/// Work that is ready to be started.
type Operation = Pin<Box<dyn Future<Output = ()> + Send>>;

/// What work comes to, for whoever waits for it. Waiting gives an error when
/// the daemon stopped before the work was done.
pub(crate) type Outcome<T> = oneshot::Receiver<T>;

/// Where work is handed in.
pub(crate) struct Operations {
    to_start: mpsc::UnboundedSender<Operation>,
}

impl Operations {
    /// The place to hand work in, and the work that runs, which the daemon's
    /// main task keeps.
    pub(crate) fn new() -> (Self, Running) {
        let (to_start, handed_in) = mpsc::unbounded_channel();
        let running = Running {
            handed_in,
            tasks: JoinSet::new(),
        };
        (Self { to_start }, running)
    }

    /// Starts `work` in a task of its own, and returns at once. The work
    /// goes on to its end when the returned value is dropped.
    ///
    /// The work writes to the log of the daemon that started it.
    pub(crate) fn start<T, F>(&self, work: F) -> Outcome<T>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let (done, outcome) = oneshot::channel();
        let operation = async move {
            // Nobody may be waiting any more. The work was done all the same.
            let _ = done.send(work.await);
        }
        .with_current_subscriber();
        // A daemon on its way out takes no more work: the work is dropped
        // here, and whoever waits for it is told.
        let _ = self.to_start.send(Box::pin(operation));
        outcome
    }

    /// Runs `work` in a task of its own, and waits for it. `None` when the
    /// daemon stopped before the work was done.
    ///
    /// Dropping a call that waits does not stop the work.
    pub(crate) async fn run<T, F>(&self, work: F) -> Option<T>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        self.start(work).await.ok()
    }
}

/// The work that runs. The daemon's main task owns it, so that all of it
/// ends with the daemon.
pub(crate) struct Running {
    handed_in: mpsc::UnboundedReceiver<Operation>,
    tasks: JoinSet<()>,
}

impl Running {
    /// Does the next thing there is to do: starts work that was handed in,
    /// or takes note of work that has ended. It waits until there is one.
    ///
    /// Dropping a call that waits loses nothing.
    pub(crate) async fn turn(&mut self) {
        tokio::select! {
            Some(operation) = self.handed_in.recv() => {
                self.tasks.spawn(operation);
            }
            Some(_) = self.tasks.join_next() => {}
            // Nobody can hand work in any more, and none runs.
            else => std::future::pending().await,
        }
    }

    /// True when no work runs and none waits to be started.
    pub(crate) fn is_idle(&self) -> bool {
        self.tasks.is_empty() && self.handed_in.is_empty()
    }

    /// Takes no more work, drops what still runs where it stands, and waits
    /// until all of it is gone.
    pub(crate) async fn stop(&mut self) {
        self.handed_in.close();
        while self.handed_in.try_recv().is_ok() {}
        self.tasks.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use tokio::sync::Notify;

    /// Keeps a daemon's work going for a test, as the daemon's main task
    /// does.
    fn keep_going(mut running: Running) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                running.turn().await;
            }
        })
    }

    #[tokio::test]
    async fn work_gives_its_result_to_whoever_waits() {
        let (operations, running) = Operations::new();
        let main = keep_going(running);
        assert_eq!(operations.run(async { 6 * 7 }).await, Some(42));
        main.abort();
    }

    #[tokio::test]
    async fn work_goes_on_to_its_end_when_nobody_waits_for_it_any_more() {
        let (operations, running) = Operations::new();
        let main = keep_going(running);
        let (go_on, done) = (Arc::new(Notify::new()), Arc::new(AtomicBool::new(false)));

        let work = {
            let (go_on, done) = (go_on.clone(), done.clone());
            async move {
                go_on.notified().await;
                done.store(true, Ordering::SeqCst);
            }
        };
        // Whoever asked gives up while the work is in the middle.
        let waiting = operations.run(work);
        let gave_up = tokio::time::timeout(Duration::from_millis(50), waiting).await;
        assert!(gave_up.is_err(), "the work is still under way");
        assert!(!done.load(Ordering::SeqCst));

        go_on.notify_one();
        // Work that is handed in later ends after it, on the same daemon.
        while !done.load(Ordering::SeqCst) {
            assert_eq!(operations.run(async {}).await, Some(()));
        }
        main.abort();
    }

    #[tokio::test]
    async fn work_is_dropped_where_it_stands_when_the_daemon_stops() {
        let (operations, mut running) = Operations::new();
        let dropped = Arc::new(AtomicBool::new(false));
        struct Flag(Arc<AtomicBool>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let flag = Flag(dropped.clone());
        let never_done = operations.start(async move {
            let _flag = flag;
            std::future::pending::<()>().await;
        });
        // The daemon's main task starts it, and then stops.
        running.turn().await;
        assert!(!running.is_idle());
        running.stop().await;
        assert!(running.is_idle());
        assert!(dropped.load(Ordering::SeqCst), "the work was dropped");
        assert!(never_done.await.is_err(), "whoever waited is told");

        // Work that is handed in afterwards is not run, and its waiter is
        // told at once.
        assert_eq!(operations.run(async { 1 }).await, None);
    }

    #[tokio::test]
    async fn a_turn_that_is_dropped_while_it_waits_loses_no_work() {
        let (operations, mut running) = Operations::new();
        // Nothing to do yet: the turn waits, and is dropped.
        let waited = tokio::time::timeout(Duration::from_millis(20), running.turn()).await;
        assert!(waited.is_err());
        assert!(running.is_idle());

        let outcome = operations.start(async { "done" });
        assert!(!running.is_idle(), "work waits to be started");
        running.turn().await;
        let mut outcome = Box::pin(outcome);
        let result = loop {
            tokio::select! {
                result = &mut outcome => break result,
                () = running.turn() => {}
            }
        };
        assert_eq!(result, Ok("done"));
    }
}
