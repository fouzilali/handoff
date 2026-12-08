//! The WebSocket of live events (section 8, Live events).
//!
//! [`connect`] opens the stream and sends the `auth` frame. The handle it
//! returns sends `hello`, `bye` and `ping`, and receives the hub's events
//! until the stream ends. There is no reconnecting here: the daemon does
//! that, with backoff, and fetches what it missed from its cursor, because
//! events are hints (section 8, Delivery guarantees).
//!
//! Three things a caller should know about the hub's side:
//!
//! - The hub answers nothing to `auth`, `hello`, `bye` or `ping`. A proof it
//!   refuses shows only as the stream ending at once, so [`connect`]
//!   succeeding does not mean the device was accepted.
//! - When a device's stream is accepted, the hub first sends `message.new`
//!   for every message that device has not acknowledged.
//! - Any frame the hub does not expect makes it close the stream.
//!
//! Like the HTTP client, this module logs nothing, and nothing it returns or
//! prints holds a key or a signature. The WebSocket library underneath does
//! log every frame, through the `log` crate, at trace level. Whoever sets up
//! the daemon's log keeps the `tungstenite` target above that level, or the
//! `auth` frame and its signature would be written down.
//!
//! Unlike the HTTP client, the stream does not use a proxy from the
//! environment: it always connects directly. It follows no redirect either.

use std::fmt;
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use handoff_core::api::{ClientFrame, Event, SessionActivity};
use handoff_core::auth::{RequestAuth, Signer};
use handoff_core::ids::{DeviceId, NamedSessionId, SessionId};
use handoff_core::keys::SigningKey;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};

use crate::hub::{printable, unix_now};
use crate::hub_url::{HubUrl, STREAM_PATH};

/// How long [`connect`] waits for the stream to open: the connection, TLS,
/// the WebSocket handshake and the `auth` frame together.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// The largest frame read from the hub. An event is an id and a few words.
const MAX_FRAME_BYTES: usize = 64 * 1024;
/// How long the answer to the hub's close frame may take to leave.
const CLOSE_GRACE: Duration = Duration::from_secs(1);
/// How much of a reason from outside is kept.
const MAX_REASON_CHARS: usize = 200;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Why the stream could not be opened, or a frame could not be sent.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StreamError {
    /// The stream could not be opened: the hub was not reached, did not
    /// answer in time, or did not open a WebSocket at this address.
    #[error("the stream to the hub could not be opened: {reason}")]
    Unreachable {
        /// What went wrong, for a person.
        reason: String,
    },
    /// The stream has ended, so the frame was not sent.
    /// [`StreamEvents::next_event`] tells why it ended.
    #[error("the stream to the hub has ended")]
    Closed,
}

impl StreamError {
    fn unreachable(reason: impl Into<String>) -> Self {
        Self::Unreachable {
            reason: reason.into(),
        }
    }
}

/// Why a stream ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEnd {
    /// The hub closed the stream.
    Closed {
        /// The WebSocket close code, when the hub sent one.
        code: Option<u16>,
        /// The reason the hub gave, when it gave one, as one line of
        /// printable text.
        reason: Option<String>,
    },
    /// The stream ended without the hub closing it: the connection broke, or
    /// what arrived was not a WebSocket frame this client reads.
    Lost {
        /// What went wrong, for a person.
        reason: String,
    },
}

impl fmt::Display for StreamEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed {
                reason: Some(reason),
                ..
            } => write!(f, "the hub closed the stream: {reason}"),
            Self::Closed { reason: None, .. } => f.write_str("the hub closed the stream"),
            Self::Lost { reason } => write!(f, "the stream to the hub was lost: {reason}"),
        }
    }
}

/// An open stream: both halves together.
///
/// Use it as it is from one task, for example in a `select!` that waits for
/// [`HubStream::next_event`], a timer for [`HubStream::ping`] and the
/// daemon's own work. Or [`HubStream::split`] it, and let one task send while
/// another receives.
#[derive(Debug)]
pub struct HubStream {
    sender: StreamSender,
    events: StreamEvents,
}

/// The half of a stream that sends frames to the hub.
pub struct StreamSender {
    sink: SplitSink<Socket, Message>,
}

/// The half of a stream that receives the hub's events.
pub struct StreamEvents {
    stream: SplitStream<Socket>,
    /// Why the stream ended, once it has.
    ended: Option<StreamEnd>,
}

// The socket's own debug output would show its buffers.
impl fmt::Debug for StreamSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamSender").finish_non_exhaustive()
    }
}

impl fmt::Debug for StreamEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamEvents")
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

/// Opens the stream of `hub` for `device`, within [`CONNECT_TIMEOUT`].
///
/// Connects to [`HubUrl::stream_url`] and sends the `auth` frame first: the
/// proof of section 6, made with the device's signing key `key` as for a
/// `GET` of `/v1/stream` with an empty body. The key is used for that one
/// signature and is not kept.
pub async fn connect(
    hub: &HubUrl,
    device: &DeviceId,
    key: &SigningKey,
) -> Result<HubStream, StreamError> {
    connect_within(hub, device, key, CONNECT_TIMEOUT).await
}

/// [`connect`] with another limit on how long opening may take.
pub async fn connect_within(
    hub: &HubUrl,
    device: &DeviceId,
    key: &SigningKey,
    limit: Duration,
) -> Result<HubStream, StreamError> {
    let opening = async {
        // The hub's frames are small, so a large one is refused instead of
        // being held in memory.
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME_BYTES))
            .max_frame_size(Some(MAX_FRAME_BYTES));
        // Frames are few and short: each is sent at once, not gathered.
        let send_at_once = true;
        let (socket, _) = connect_async_with_config(hub.stream_url(), Some(config), send_at_once)
            .await
            .map_err(|error| StreamError::unreachable(describe(&error)))?;
        let (sink, stream) = socket.split();
        let mut sender = StreamSender { sink };

        let ts = unix_now();
        let auth = RequestAuth::sign(
            key,
            Signer::Device(device.clone()),
            "GET",
            STREAM_PATH,
            ts,
            b"",
        )
        .map_err(|error| StreamError::unreachable(error.to_string()))?;
        let frame = ClientFrame::Auth {
            device: device.clone(),
            ts: ts.to_string(),
            sig: auth.sig,
        };
        sender.send(&frame).await.map_err(|_| {
            StreamError::unreachable("the connection closed before the proof was sent")
        })?;

        Ok(HubStream {
            sender,
            events: StreamEvents {
                stream,
                ended: None,
            },
        })
    };
    match tokio::time::timeout(limit, opening).await {
        Ok(opened) => opened,
        Err(_) => Err(StreamError::unreachable("it did not open in time")),
    }
}

impl HubStream {
    /// Announces a session of this device. See [`StreamSender::hello`].
    pub async fn hello(
        &mut self,
        session: &SessionId,
        label: &str,
        client: &str,
        named: &NamedSessionId,
    ) -> Result<(), StreamError> {
        self.sender.hello(session, label, client, named).await
    }

    /// Announces a session of this device with initial presence state.
    pub async fn hello_with_presence(
        &mut self,
        session: &SessionId,
        label: &str,
        client: &str,
        named: &NamedSessionId,
        activity: Option<SessionActivity>,
        summary: Option<String>,
    ) -> Result<(), StreamError> {
        self.sender
            .hello_with_presence(session, label, client, named, activity, summary)
            .await
    }

    /// Updates a live session's activity and summary. See
    /// [`StreamSender::presence`].
    pub async fn presence(
        &mut self,
        session: &SessionId,
        activity: Option<SessionActivity>,
        summary: Option<String>,
    ) -> Result<(), StreamError> {
        self.sender.presence(session, activity, summary).await
    }

    /// Ends a session. See [`StreamSender::bye`].
    pub async fn bye(&mut self, session: &SessionId) -> Result<(), StreamError> {
        self.sender.bye(session).await
    }

    /// Sends the heartbeat. See [`StreamSender::ping`].
    pub async fn ping(&mut self) -> Result<(), StreamError> {
        self.sender.ping().await
    }

    /// The next event. See [`StreamEvents::next_event`].
    pub async fn next_event(&mut self) -> Result<Event, StreamEnd> {
        self.events.next_event().await
    }

    /// Takes the stream apart, so that one task can send while another
    /// receives.
    pub fn split(self) -> (StreamSender, StreamEvents) {
        (self.sender, self.events)
    }
}

impl StreamSender {
    /// Sends `{ "type": "hello", "session", "label", "client" }`: announces
    /// one session of this device. Sent once for each session, and again for
    /// each on a new stream after a reconnect.
    ///
    /// `label` is the session's address form without the account,
    /// `<device>.<session>`, `client` the agent tool's name, and `named` the
    /// id of its named session (section 8, Live events). The hub refuses a
    /// `hello` by closing the stream. The hub of this repository does that
    /// for a label of more than 128 characters, a client name of more than
    /// 64, a control character in either, and a session id another device
    /// holds.
    pub async fn hello(
        &mut self,
        session: &SessionId,
        label: &str,
        client: &str,
        named: &NamedSessionId,
    ) -> Result<(), StreamError> {
        self.hello_with_presence(session, label, client, named, None, None)
            .await
    }

    /// Announces a session of this device, including initial presence state.
    pub async fn hello_with_presence(
        &mut self,
        session: &SessionId,
        label: &str,
        client: &str,
        named: &NamedSessionId,
        activity: Option<SessionActivity>,
        summary: Option<String>,
    ) -> Result<(), StreamError> {
        self.send(&ClientFrame::Hello {
            session: session.clone(),
            label: label.to_owned(),
            client: client.to_owned(),
            named: named.clone(),
            activity,
            summary,
        })
        .await
    }

    /// Sends `{ "type": "presence", "session", "activity", "summary" }`:
    /// updates a live session's presence state.
    pub async fn presence(
        &mut self,
        session: &SessionId,
        activity: Option<SessionActivity>,
        summary: Option<String>,
    ) -> Result<(), StreamError> {
        self.send(&ClientFrame::Presence {
            session: session.clone(),
            activity,
            summary,
        })
        .await
    }

    /// Sends `{ "type": "bye", "session" }`: the session has ended.
    pub async fn bye(&mut self, session: &SessionId) -> Result<(), StreamError> {
        self.send(&ClientFrame::Bye {
            session: session.clone(),
        })
        .await
    }

    /// Sends `{ "type": "ping" }`, the heartbeat of every session announced
    /// on this stream. The daemon sends it every 60 seconds: a claim lapses
    /// after 10 minutes without one (section 7).
    pub async fn ping(&mut self) -> Result<(), StreamError> {
        self.send(&ClientFrame::Ping).await
    }

    /// Sends one frame as JSON text. A call that is dropped before it
    /// returns may or may not have sent its frame.
    async fn send(&mut self, frame: &ClientFrame) -> Result<(), StreamError> {
        let text = serde_json::to_string(frame)
            .map_err(|_| StreamError::unreachable("a frame could not be written as JSON"))?;
        self.sink
            .send(Message::text(text))
            .await
            .map_err(|_| StreamError::Closed)
    }
}

impl StreamEvents {
    /// Waits for the next event, or for the stream to end.
    ///
    /// A frame that is not one of the four events of section 8 is skipped: a
    /// newer hub may send event types this client does not know, and since
    /// events are hints, nothing is lost by not reading one.
    ///
    /// Once the stream has ended, every call returns the same end. Dropping a
    /// call that is still waiting loses nothing, so this can be one branch of
    /// a `select!`.
    pub async fn next_event(&mut self) -> Result<Event, StreamEnd> {
        if let Some(end) = &self.ended {
            return Err(end.clone());
        }
        let end = loop {
            match self.stream.next().await {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(event) = serde_json::from_str::<Event>(text.as_str()) {
                        return Ok(event);
                    }
                }
                Some(Ok(Message::Close(frame))) => break closed_by_hub(frame),
                // Binary frames and the WebSocket's own pings and pongs.
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    break StreamEnd::Lost {
                        reason: describe(&error),
                    };
                }
                None => {
                    break StreamEnd::Lost {
                        reason: "the connection closed".to_owned(),
                    };
                }
            }
        };
        self.ended = Some(end.clone());
        if matches!(end, StreamEnd::Closed { .. }) {
            // The answer to the hub's close frame leaves when the socket is
            // read once more. The end is already recorded, so nothing depends
            // on how this turns out.
            let _ = tokio::time::timeout(CLOSE_GRACE, self.stream.next()).await;
        }
        Err(end)
    }
}

/// The end of a stream the hub closed with this frame.
fn closed_by_hub(frame: Option<CloseFrame>) -> StreamEnd {
    StreamEnd::Closed {
        code: frame.as_ref().map(|frame| u16::from(frame.code)),
        reason: frame
            .map(|frame| {
                printable(frame.reason.as_str(), MAX_REASON_CHARS)
                    .trim()
                    .to_owned()
            })
            .filter(|reason| !reason.is_empty()),
    }
}

/// Says what went wrong with the WebSocket, without anything that was sent
/// or received on it.
fn describe(error: &WsError) -> String {
    let text = match error {
        WsError::ConnectionClosed | WsError::AlreadyClosed => "the connection closed".to_owned(),
        WsError::Io(error) => error.to_string(),
        WsError::Tls(error) => error.to_string(),
        WsError::Url(error) => error.to_string(),
        WsError::Protocol(error) => error.to_string(),
        WsError::Capacity(error) => error.to_string(),
        WsError::Http(response) => format!(
            "the hub answered HTTP {} instead of opening a WebSocket",
            response.status().as_u16()
        ),
        _ => "the WebSocket failed".to_owned(),
    };
    printable(&text, MAX_REASON_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    #[test]
    fn a_close_frame_gives_its_code_and_a_printable_reason() {
        assert_eq!(
            closed_by_hub(None),
            StreamEnd::Closed {
                code: None,
                reason: None
            }
        );
        let frame = |code: CloseCode, reason: &str| {
            Some(CloseFrame {
                code,
                reason: reason.into(),
            })
        };
        assert_eq!(
            closed_by_hub(frame(CloseCode::Normal, "")),
            StreamEnd::Closed {
                code: Some(1000),
                reason: None
            }
        );
        assert_eq!(
            closed_by_hub(frame(
                CloseCode::Policy,
                "the first frame must be a valid auth"
            )),
            StreamEnd::Closed {
                code: Some(1008),
                reason: Some("the first frame must be a valid auth".to_owned())
            }
        );
        assert_eq!(
            closed_by_hub(frame(CloseCode::Normal, "\n one\r\ntwo\u{1b} \n")),
            StreamEnd::Closed {
                code: Some(1000),
                reason: Some("one  two".to_owned())
            }
        );
        assert_eq!(
            closed_by_hub(frame(CloseCode::Away, "\n\t\u{2028}")),
            StreamEnd::Closed {
                code: Some(1001),
                reason: None
            }
        );
    }

    #[test]
    fn a_failure_is_described_without_what_was_sent() {
        assert_eq!(
            describe(&WsError::ConnectionClosed),
            "the connection closed"
        );
        let refused = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused\nhere");
        assert_eq!(describe(&WsError::Io(refused)), "refused here");
        // The frame that did not fit is not part of the text.
        let frame = Message::text("{\"type\":\"auth\",\"sig\":\"swordfish\"}");
        let full = describe(&WsError::WriteBufferFull(Box::new(frame)));
        assert_eq!(full, "the WebSocket failed");
    }

    #[test]
    fn a_stream_and_its_halves_can_be_handed_to_other_tasks() {
        // The daemon opens the stream in one task and may give each half to
        // a task of its own.
        fn movable<T: Send + 'static>() {}
        fn spawnable<T: Send>(_call: &T) {}
        movable::<HubStream>();
        movable::<StreamSender>();
        movable::<StreamEvents>();
        movable::<StreamError>();
        movable::<StreamEnd>();

        let hub = HubUrl::parse("http://localhost:8787").unwrap();
        let device = DeviceId::generate();
        let key = SigningKey::generate();
        // Nothing is opened: a call does nothing until it is awaited.
        spawnable(&connect(&hub, &device, &key));
    }

    #[test]
    fn the_end_of_a_stream_reads_as_a_sentence() {
        let closed = StreamEnd::Closed {
            code: Some(1000),
            reason: Some("the hub is shutting down".to_owned()),
        };
        assert_eq!(
            closed.to_string(),
            "the hub closed the stream: the hub is shutting down"
        );
        let bare = StreamEnd::Closed {
            code: Some(1000),
            reason: None,
        };
        assert_eq!(bare.to_string(), "the hub closed the stream");
        let lost = StreamEnd::Lost {
            reason: "the connection closed".to_owned(),
        };
        assert_eq!(
            lost.to_string(),
            "the stream to the hub was lost: the connection closed"
        );
        assert_eq!(
            StreamError::Closed.to_string(),
            "the stream to the hub has ended"
        );
        assert_eq!(
            StreamError::unreachable("it did not open in time").to_string(),
            "the stream to the hub could not be opened: it did not open in time"
        );
    }
}
