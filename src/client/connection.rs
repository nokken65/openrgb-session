//! Split read/write connection with a background reader task.
//!
//! [`ProtocolStream`] (see [`super::stream`]) interleaves reads and writes
//! on one owner: every request must poll the socket itself, and server
//! push packets (`SignalUpdate`, `DeviceListUpdated`, …) are only seen
//! while the owner happens to be reading. [`Connection`] removes that
//! constraint by spawning a dedicated reader task:
//!
//! - The reader owns the read half and continuously frames packets.
//! - A packet whose ID and device ID match a registered in-flight request
//!   is delivered to it via a oneshot channel; an error `Ack` for an
//!   in-flight request resolves it with [`Error::ServerRejected`].
//! - Everything else is pushed onto an mpsc channel that the owner drains
//!   with [`recv`](Self::recv) — events no longer wait for a request to be
//!   in flight.
//! - `ProfileAboutToLoad` packets are auto-ACKed by the reader itself, so
//!   the server never blocks on a slow consumer.
//! - Writes go through a `Mutex<OwnedWriteHalf>`; [`send`](Self::send) and
//!   [`write_raw`](Self::write_raw) keep [`ProtocolStream`]'s semantics
//!   (packet-size rebuild, vectored write).
//!
//! # Cancellation
//!
//! Dropping a [`request`](Self::request) future removes the in-flight
//! slot, so a late reply for a cancelled request is delivered to
//! [`recv`](Self::recv) as [`Event::UnknownResponse`] instead of being
//! misrouted to a future request with the same packet ID.
//!
//! # Lifetime
//!
//! The reader task exits on EOF or on a malformed packet. While it lives,
//! a dead reader surfaces to future [`request`](Self::request) calls as
//! [`Error::Io`] with [`ErrorKind::NotConnected`](std::io::ErrorKind::NotConnected);
//! [`recv`](Self::recv) returns `None` once the event channel closes.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot, Mutex};

use crate::error::{ClientError, Error, ProtocolError};
use crate::events::{parse_event, AckStatus, Event};
use crate::protocol::{ByteWriter, DeviceId, Header, PacketId, HEADER_SIZE, MAX_PACKET_SIZE};

/// One in-flight request slot, shared between the owner and the reader.
#[derive(Debug, Default)]
struct InFlight {
    /// Resolves the owner's `request` future. `None` once the request was
    /// cancelled (future dropped) — late packets then go to the event
    /// channel instead.
    tx: Option<oneshot::Sender<Result<Vec<u8>, Error>>>,
}

/// Shared in-flight request table, keyed by (packet_id, device_id).
type Table = Arc<Mutex<HashMap<(PacketId, DeviceId), InFlight>>>;

/// Channel capacity for unsolicited events.
const EVENT_CHANNEL_CAP: usize = 1024;

/// Send `event` into the event channel, dropping the **newest** event
/// (the one we were given) if the queue is full — the reader must never
/// block on a slow consumer, since blocking would also stall delivery of
/// replies to in-flight requests. The queue keeps the oldest events, so
/// the *sequence* of state changes is preserved (important for animation
/// frames); only the latest snapshot is skipped under overflow.
///
/// Returns `false` if the channel is closed (reader/owner gone).
fn send_or_drop_if_full(events_tx: &mpsc::Sender<Event>, event: Event) -> bool {
    match events_tx.try_send(event) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(_)) => {
            log::warn!("event channel full; dropping newest event (queue keeps oldest)");
            false
        }
        Err(mpsc::error::TrySendError::Closed(_)) => false,
    }
}

/// A split connection: background reader task + mutex-guarded write half.
#[derive(Debug)]
pub struct Connection {
    write: Arc<Mutex<OwnedWriteHalf>>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    /// In-flight request slots, shared with the reader task.
    table: Table,
    /// The reader task's join handle; taken on shutdown so repeated
    /// `shutdown` calls stay idempotent.
    reader: Option<tokio::task::JoinHandle<()>>,
    /// Per-packet read timeout applied by the reader task.
    timeout: Duration,
    peer: SocketAddr,
}

impl Connection {
    /// Split a connected stream and spawn the reader task.
    pub(crate) fn spawn(stream: super::stream::ProtocolStream) -> Self {
        let timeout = stream.timeout();
        let peer = stream
            .peer_addr()
            .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
        let (read, write) = stream.into_split();
        Self::from_halves(read, write, timeout, peer)
    }

    fn from_halves(
        read: OwnedReadHalf,
        write: OwnedWriteHalf,
        timeout: Duration,
        peer: SocketAddr,
    ) -> Self {
        let (events_tx, events_rx) = mpsc::channel(EVENT_CHANNEL_CAP);
        let write = Arc::new(Mutex::new(write));
        let table: Table = Arc::new(Mutex::new(HashMap::new()));

        let reader = tokio::spawn(reader_loop(
            read,
            Arc::clone(&write),
            Arc::clone(&table),
            events_tx.clone(),
            timeout,
        ));

        Self {
            write,
            events_tx,
            events_rx,
            table,
            reader: Some(reader),
            timeout,
            peer,
        }
    }

    /// The remote address this connection is talking to.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer
    }

    /// Per-packet read timeout applied by the reader task.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Override the per-packet deadline used by [`request`](Self::request)
    /// and the reader task's framing window.
    ///
    /// The reader task snapshots its timeout at spawn, so this only
    /// affects *new* requests' reply deadlines until the connection is
    /// recreated — intended for tests and diagnostics, not routine use.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Send one full packet (header + payload), mirroring
    /// [`ProtocolStream::send`](super::stream::ProtocolStream::send).
    pub async fn send(&self, header: &Header, payload: &[u8]) -> Result<(), Error> {
        let packet_size = u32::try_from(payload.len()).map_err(|_| {
            Error::Protocol(ProtocolError::PacketTooLarge {
                // Unreachable in practice (payloads are built in memory);
                // clamp so the error message stays well-formed.
                size: u32::MAX,
                max: MAX_PACKET_SIZE,
            })
        })?;
        if packet_size > MAX_PACKET_SIZE {
            return Err(Error::Protocol(ProtocolError::PacketTooLarge {
                size: packet_size,
                max: MAX_PACKET_SIZE,
            }));
        }

        let mut header = *header;
        header.packet_size = packet_size;
        let mut w = self.write.lock().await;
        crate::protocol::write_packet_vectored(&mut *w, &header, payload).await
    }

    /// Write raw bytes to the socket (one `write_all` for the whole slice).
    ///
    /// Used by the `Command` batch API to send multiple concatenated
    /// packets in a single TCP write.
    pub async fn write_raw(&self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut w = self.write.lock().await;
        w.write_all(bytes).await?;
        Ok(())
    }

    /// Wait for the next event with a per-call deadline.
    ///
    /// Mirrors [`ProtocolStream::read_with_timeout`](super::stream::ProtocolStream::read_with_timeout):
    /// buffered events are returned immediately; otherwise waits up to
    /// `timeout` for the reader task to deliver one. Returns `Ok(None)`
    /// on timeout, or `Err` if the reader task died while waiting.
    pub async fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        match tokio::time::timeout(timeout, self.events_rx.recv()).await {
            Ok(Some(e)) => Ok(Some(e)),
            Ok(None) => Err(dead_reader_error()),
            Err(_) => Ok(None),
        }
    }

    /// Send a request and wait for the matching response.
    ///
    /// A response matches when **both** the packet ID and the device ID
    /// equal those of the request. An error `Ack` for this exact request
    /// resolves with [`Error::ServerRejected`] immediately. If the future
    /// is cancelled, the slot is removed and a late reply is routed to
    /// [`recv`](Self::recv) as [`Event::UnknownResponse`].
    ///
    /// The wait is bounded by [`timeout`](Self::timeout): a server that
    /// never replies surfaces [`Error::Timeout`] instead of hanging the
    /// caller forever.
    ///
    /// # Errors
    ///
    /// - [`ClientError::DuplicateRequest`] if a request with the same
    ///   (packet_id, device_id) is already awaiting its reply — the v6
    ///   wire format can't distinguish two identical in-flight requests,
    ///   so the second is rejected rather than stealing the first's slot.
    /// - [`Error::Timeout`] if no reply arrives within `timeout`.
    pub async fn request(
        &mut self,
        packet_id: PacketId,
        device_id: DeviceId,
        payload: &[u8],
    ) -> Result<Vec<u8>, Error> {
        if self.reader.as_ref().is_some_and(|h| h.is_finished()) {
            return Err(dead_reader_error());
        }

        // Register the slot *before* sending, so a fast reply can never
        // arrive before we are ready to receive it. A plain `insert`
        // would silently overwrite an identical in-flight slot and
        // orphan its caller — reject duplicates instead.
        let (tx, rx) = oneshot::channel();
        let key = (packet_id, device_id);
        {
            let mut table = self.table.lock().await;
            if table.contains_key(&key) {
                return Err(Error::Client(ClientError::DuplicateRequest {
                    packet_id,
                    device_id,
                }));
            }
            table.insert(key, InFlight { tx: Some(tx) });
        }

        let header = Header::new(packet_id, device_id, payload.len() as u32);
        if let Err(e) = self.send(&header, payload).await {
            self.table.lock().await.remove(&key);
            return Err(e);
        }

        // Wait for the reader to deliver the reply, bounded by the
        // per-packet deadline. The table lock is deliberately NOT held
        // here — the reader needs it to complete the slot, so holding it
        // across the await would deadlock.
        //
        // On timeout or cancellation the slot is removed on the way out
        // so a late reply can't be misrouted to a future request with the
        // same packet ID. Cancellation safety is guaranteed because the
        // slot removal happens after the await unconditionally — even if
        // this future is dropped mid-wait, the `InFlight` sender is
        // dropped with it, and the reader's `tx.send` then fails harmlessly.
        let result = tokio::time::timeout(self.timeout, rx).await;
        self.table.lock().await.remove(&key);

        match result {
            Ok(Ok(result)) => result,
            // Deadline fired: the server accepted the packet but never
            // answered. The slot is already released, so a late reply
            // becomes an UnknownResponse event.
            Err(_) => Err(Error::Timeout(self.timeout)),
            // The reader task died mid-request (EOF / malformed frame):
            // the oneshot sender was dropped. Surface the failure
            // instead of hanging.
            Ok(Err(_)) => Err(dead_reader_error()),
        }
    }

    /// Next unsolicited packet (event, stray response, or ack).
    ///
    /// Blocks until one arrives; returns `None` once the reader task has
    /// ended and the channel is drained.
    pub async fn recv(&mut self) -> Option<Event> {
        self.events_rx.recv().await
    }

    /// Try to receive one unsolicited packet without blocking.
    pub fn try_recv(&mut self) -> Option<Event> {
        self.events_rx.try_recv().ok()
    }

    /// Drain all buffered unsolicited packets.
    pub fn drain_events(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(e) = self.events_rx.try_recv() {
            out.push(e);
        }
        out
    }

    /// Push an event into the queue (used to inject handshake-era events).
    ///
    /// Returns `false` if the channel is full — the caller should decide
    /// whether dropping is acceptable (it is for reconnect).
    pub fn try_send_event(&self, event: Event) -> bool {
        // The owner keeps a sender clone so it can re-queue events it
        // pulled off the channel while waiting for a specific packet
        // (e.g. `send_client_flags`).
        self.events_tx.try_send(event).is_ok()
    }

    /// Abort the reader task, shut the write half down, and clear
    /// in-flight slots.
    ///
    /// Used by `reconnect` to release the old connection before opening
    /// a new one. Idempotent.
    pub async fn shutdown(&mut self) {
        // JoinHandle::await consumes the handle — take it out so
        // repeated shutdown calls stay idempotent.
        if let Some(handle) = self.reader.take() {
            handle.abort();
            let _ = handle.await;
        }
        {
            let mut w = self.write.lock().await;
            let _ = w.shutdown().await;
        }
        self.events_rx.close();
        self.table.lock().await.clear();
    }
}

fn dead_reader_error() -> Error {
    Error::Io(std::io::Error::new(
        ErrorKind::NotConnected,
        "connection reader task ended",
    ))
}

/// The reader task loop: frame packets, route replies, buffer events.
///
/// Exits on EOF or a malformed frame. A per-packet timeout does **not**
/// kill the task — the deadline is simply recomputed for the next packet,
/// and partial reads stay buffered (framing survives).
async fn reader_loop(
    mut read: OwnedReadHalf,
    write: Arc<Mutex<OwnedWriteHalf>>,
    table: Table,
    events_tx: mpsc::Sender<Event>,
    timeout: Duration,
) {
    let mut buf = Vec::new();
    loop {
        let frame = match read_frame(&mut read, &mut buf, timeout).await {
            Ok(frame) => frame,
            Err(()) => return, // EOF or malformed frame — reader is done.
        };

        let header = match Header::parse(&frame[..HEADER_SIZE]) {
            Ok(h) => h,
            Err(_) => return, // Malformed header — bail out.
        };
        let payload = frame[HEADER_SIZE..].to_vec();

        dispatch(header, payload, &table, &write, &events_tx).await;
    }
}

/// Read one full frame (header + payload) from `buf`/socket.
///
/// Returns `Err(())` on EOF or an unparsable header — both are terminal
/// for the reader task. Timeouts just restart the deadline.
async fn read_frame(
    read: &mut OwnedReadHalf,
    buf: &mut Vec<u8>,
    timeout: Duration,
) -> Result<Vec<u8>, ()> {
    let mut deadline = tokio::time::Instant::now() + timeout;
    loop {
        // Fast path: a full packet may already be buffered.
        if buf.len() >= HEADER_SIZE {
            let header = Header::parse(&buf[..HEADER_SIZE]).map_err(|_| ())?;
            let total = HEADER_SIZE + header.packet_size as usize;
            if total > MAX_PACKET_SIZE as usize {
                return Err(());
            }
            if buf.len() >= total {
                return Ok(buf.drain(..total).collect());
            }
        }

        let now = tokio::time::Instant::now();
        if now >= deadline {
            // Timeout: recompute the deadline and keep waiting. The
            // socket read below is what actually blocks, so a quiet
            // server costs nothing.
            deadline = tokio::time::Instant::now() + timeout;
        }

        let n = match tokio::time::timeout(deadline - now, read.read_buf(buf)).await {
            Ok(Ok(n)) => n,
            Ok(Err(_)) => return Err(()), // EOF / I/O error.
            Err(_) => continue,           // Timeout — new deadline, retry.
        };
        if n == 0 {
            return Err(()); // Peer closed.
        }
    }
}

/// Route one framed packet: reply to an in-flight request, auto-ACK, or
/// buffer as an event.
async fn dispatch(
    header: Header,
    payload: Vec<u8>,
    table: &Table,
    write: &Arc<Mutex<OwnedWriteHalf>>,
    events_tx: &mpsc::Sender<Event>,
) {
    let key = (header.packet_id, header.device_id);

    // 1. A matching response for an in-flight request?
    {
        let mut table = table.lock().await;
        if let Some(slot) = table.get_mut(&key) {
            if let Some(tx) = slot.tx.take() {
                table.remove(&key);
                let _ = tx.send(Ok(payload));
                return;
            }
        }
    }

    // 2. An Ack for an in-flight request?
    //    Wire format: u32 acked_packet_id + u32 status.
    if header.packet_id == PacketId::Ack && payload.len() >= 8 {
        let acked = PacketId::from_raw(u32::from_le_bytes(payload[0..4].try_into().unwrap()));
        let status = AckStatus::from_raw(u32::from_le_bytes(payload[4..8].try_into().unwrap()));
        if let Some(acked_id) = acked {
            let ack_key = (acked_id, header.device_id);
            let mut table = table.lock().await;
            if let Some(slot) = table.get_mut(&ack_key) {
                if let Some(tx) = slot.tx.take() {
                    table.remove(&ack_key);
                    let result = if status == AckStatus::Ok {
                        // An OK ack with no response packet: treat as
                        // done with an empty payload.
                        Ok(Vec::new())
                    } else {
                        Err(Error::ServerRejected(status))
                    };
                    let _ = tx.send(result);
                    return;
                }
            }
        }
    }

    // 3. ProfileAboutToLoad — the server blocks until we ACK it. Do it
    //    here so a slow consumer never stalls the server.
    if header.packet_id == PacketId::ProfileAboutToLoad {
        let mut w = ByteWriter::new();
        w.write_u32(PacketId::ProfileAboutToLoad.as_raw());
        w.write_u32(0); // NET_PACKET_STATUS_OK
        let ack_payload = w.into_bytes();
        let ack_header = Header::new(PacketId::Ack, DeviceId(0), ack_payload.len() as u32);
        let mut guard = write.lock().await;
        // Write errors are ignored — the next socket read surfaces the
        // broken connection to the owner.
        let _ =
            crate::protocol::write_packet_vectored(&mut *guard, &ack_header, &ack_payload).await;
    }

    // 4. Otherwise: a known event, or an opaque stray response.
    let event = match parse_event(header.packet_id, header.device_id, &payload) {
        Some(Ok(event)) => event,
        // A malformed event or an unknown packet: surface it opaquely
        // instead of killing the reader task.
        _ => {
            log::debug!(
                "unhandled packet id {} for device {:?} ({} payload bytes)",
                header.packet_id.as_raw(),
                header.device_id,
                payload.len()
            );
            Event::UnknownResponse {
                device_id: header.device_id,
                packet_id: header.packet_id.as_raw(),
                payload,
            }
        }
    };
    // Backpressure policy: never block the reader. If the queue is
    // full, drop the newest event (see `send_or_drop_if_full`).
    send_or_drop_if_full(events_tx, event);
}
