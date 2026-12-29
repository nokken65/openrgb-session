//! Wire I/O for the session actor: request/reply, pipelined descriptor
//! batches and inbound frame routing.
//!
//! Inherent `Actor` methods in their own file — navigability only, no
//! architectural change: the actor stays a single struct owned by a
//! single task (the *component* split was deferred deliberately; see
//! the design notes in the parent module).

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use crate::events::{parse_event, AckStatus};
use crate::protocol::packets::ControllerData;
use crate::protocol::{ByteWriter, DeviceId, Header, PacketId};
use crate::session::command::Command;
use crate::session::errors::{CloneFault, Error, SessionFault};
use crate::session::framing;
use crate::session::handshake;

use super::{auto_ack_bytes, parse_ack_pair, Actor, PendingFrame};

/// How long a reply wait keeps reading after its data frame has
/// arrived, looking for the server's completion Ack (the *reply
/// envelope*).
///
/// The server answers every v6 request with `[data][Ack]`: the Ack
/// leaves right after the data frame, so it is the next thing on the
/// wire. Consuming it *inside* the wait — instead of leaving it
/// inbound — keeps the stream clean: the next request of the same
/// (packet_id, device) kind never has to tell a stale completion Ack
/// from its own rejection, which the header alone cannot do.
///
/// Expiry is not an error: the data arrived, so the wait resolves
/// with it. A peer that never sends the completion Ack costs one
/// window of latency per request; an Ack that shows up later is
/// routed as a plain event. The alternative — tracking "owed Acks" in
/// a set that the next same-kind wait consults — assumes the peer
/// never skips a completion Ack and always sends them in FIFO order:
/// against a plugin that skips one, a leaked entry absorbs a later
/// Ack and a request that *did* get its data times out and rebuilds
/// the session. The envelope resolves on the data unconditionally.
const ACK_ENVELOPE: Duration = Duration::from_millis(250);

/// Disarm value for the envelope timer: far enough in the future that
/// it can only fire if the user set `request_timeout` past a day, and
/// cheap (one timer-wheel entry) compared to `Option` acrobatics in
/// `select!`.
const ENVELOPE_DISARMED: Duration = Duration::from_secs(24 * 3600);

impl Actor {
    /// Fetch a controller descriptor from the wire and cache it.
    ///
    /// Does not publish the snapshot: publication happens at the point
    /// where the result becomes visible to the user — the command
    /// handler publishes right before the reply (see the publication
    /// policy on `publish_snapshot`).
    pub(super) async fn fetch_controller_data(
        &mut self,
        device: DeviceId,
        cmd_rx: &mut mpsc::Receiver<Command>,
    ) -> Result<Arc<ControllerData>, Error> {
        let mut w = ByteWriter::new();
        w.write_u32(handshake::PROTOCOL_VERSION);
        let payload = w.into_bytes();

        let reply = self
            .request_on_wire(PacketId::RequestControllerData, device, &payload, cmd_rx)
            .await?;
        let (data, colors) = ControllerData::parse(&reply)?;
        let arc = Arc::new(data);
        self.cache_controller_data(device, Arc::clone(&arc), colors);
        Ok(arc)
    }

    /// Pipelined descriptor fetch: every
    /// `RequestControllerData` goes out *before* the first reply is
    /// awaited, so a resync/refresh of N devices costs ~1×RTT for the
    /// batch instead of N sequential round trips. Replies are matched by
    /// the (packet_id, device) pair in the header — the server's
    /// per-client send queue answers in order, but header matching keeps
    /// correctness independent of that.
    ///
    /// Timeout: two deadlines guard the batch.
    /// `request_timeout` is an *idle* deadline, reset on every received
    /// frame — a batch of N slow-but-alive devices does not have to fit
    /// one request window, while a server that goes silent mid-batch
    /// still faults the session. `batch_timeout` is the *total* budget:
    /// it is never reset, so a server that keeps the batch "alive" with
    /// unrelated pushes cannot stall the actor forever. Either expiry
    /// is a session fault. Both budgets start *before* the batch is
    /// queued for sending, so a slow write counts against them instead
    /// of adding its own `drain_timeout` on top.
    ///
    /// Per-device problems (unparseable reply, rejecting Ack) do not
    /// abort the batch: the device stays uncached and every failure is
    /// returned as `(device, error)` once all replies arrived — callers
    /// decide (resync reports and keeps the old entry stale, refresh
    /// reports, searches tolerate).
    /// Session faults (timeout, IO, socket death) fault the session and
    /// abort immediately with `Err`.
    ///
    /// After the last data reply the wait drains the batch's completion
    /// Acks (bounded by [`ACK_ENVELOPE`]) so the stream is clean for the
    /// next request of the same kind — the same reply-envelope policy
    /// as [`request_on_wire`].
    ///
    /// Does not publish the snapshot: caching N descriptors inside the
    /// batch must not swap the snapshot N times — the caller publishes
    /// once, at the point where the batch result becomes visible to the
    /// user (command reply / end of connect).
    pub(super) async fn fetch_controller_data_batch(
        &mut self,
        ids: &[DeviceId],
        cmd_rx: &mut mpsc::Receiver<Command>,
    ) -> Result<Vec<(DeviceId, Error)>, Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        // One payload for every request: the protocol version.
        let mut w = ByteWriter::new();
        w.write_u32(handshake::PROTOCOL_VERSION);
        let payload = w.into_bytes();

        let mut pending: HashSet<DeviceId> = ids.iter().copied().collect();
        // Devices whose data reply arrived and whose completion Ack is
        // still to come — drained after the main loop (see below).
        let mut awaiting_ack: HashSet<DeviceId> = HashSet::new();
        // The budgets start *before* the send phase: a slow write must
        // not add its `drain_timeout` on top of them. A send that
        // outlives the idle window leaves `idle` already fired — the
        // first select below faults the batch; the total budget keeps
        // running regardless.
        let idle = tokio::time::sleep(self.cfg.request_timeout);
        tokio::pin!(idle);
        // Total budget: never reset, so unrelated pushes cannot extend
        // the batch window (the idle deadline above resets on *any*
        // received frame).
        let total = tokio::time::sleep(self.cfg.batch_timeout);
        tokio::pin!(total);
        // Every request joins the outbound queue first, then a single
        // drain puts the whole batch on the wire (~1×RTT for the batch)
        // — and every write is deadline-bounded like any other frame.
        let mut writes = Vec::with_capacity(ids.len());
        for id in ids {
            writes.push(self.enqueue_request_frame(
                PacketId::RequestControllerData,
                *id,
                &payload,
            )?);
        }
        self.drain_outbound().await?;
        // A failed write faulted the session; the drain surfaces the
        // specific fault (the queued replies got it too, via
        // `fail_outbound`).
        for rx in writes {
            match rx.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(e),
                Err(_) => return Err(Error::Session(SessionFault::Shutdown)),
            }
        }

        let mut failed: Vec<(DeviceId, Error)> = Vec::new();
        while !pending.is_empty() {
            enum BatchTick {
                Frame(Result<(Header, Vec<u8>), Error>),
                Timeout,
                TotalTimeout,
                Cmd(Option<Command>),
            }
            let tick = tokio::select! {
                frame = self.next_frame() => BatchTick::Frame(frame),
                _ = &mut idle => BatchTick::Timeout,
                _ = &mut total => BatchTick::TotalTimeout,
                cmd = cmd_rx.recv() => BatchTick::Cmd(cmd),
            };
            match tick {
                BatchTick::TotalTimeout => {
                    let e = Error::Session(SessionFault::RequestTimeout(self.cfg.batch_timeout));
                    let clone = e.clone_err();
                    self.on_fault(e);
                    return Err(clone);
                }
                // A command arrived mid-batch: write-only ones are
                // served (and drained) right away, the rest is deferred
                // until the batch finishes.
                BatchTick::Cmd(cmd) => {
                    self.serve_command_while_waiting(cmd).await?;
                }
                BatchTick::Frame(Ok((header, body))) => {
                    self.shared
                        .stats
                        .bytes_rx
                        .fetch_add((header.packet_size as u64) + 16, Ordering::Relaxed);
                    // Any progress extends the idle window; the total
                    // budget keeps running regardless.
                    idle.as_mut()
                        .reset(tokio::time::Instant::now() + self.cfg.request_timeout);

                    // An Ack for one of the batch's devices:
                    // - data already arrived → it is the completion Ack
                    //   the reply envelope expects: consume it now so it
                    //   cannot leak into the next same-kind request.
                    // - data still owed → resolves the device exactly
                    //   like in `request_on_wire`: OK status → the data
                    //   never arrived, non-OK → server rejection.
                    if header.packet_id == PacketId::Ack {
                        if let Some((acked, status)) = parse_ack_pair(&body) {
                            if acked == PacketId::RequestControllerData.as_raw() {
                                if awaiting_ack.remove(&header.device_id) {
                                    let _ = self.handle_frame(header, body);
                                    continue;
                                }
                                if pending.contains(&header.device_id) {
                                    let device = header.device_id;
                                    let _ = self.handle_frame(header, body);
                                    pending.remove(&device);
                                    let e = if status == 0 {
                                        Error::Protocol(
                                            crate::error::ProtocolError::EmptyAckForDataRequest,
                                        )
                                    } else {
                                        Error::ServerRejected {
                                            packet: PacketId::RequestControllerData,
                                            device,
                                            status: AckStatus::from_raw(status),
                                        }
                                    };
                                    failed.push((device, e));
                                    continue;
                                }
                            }
                        }
                    }
                    if header.packet_id == PacketId::RequestControllerData
                        && pending.remove(&header.device_id)
                    {
                        // The completion Ack follows the data frame on
                        // the wire — remember the pair so the drain
                        // below consumes it before the batch resolves.
                        awaiting_ack.insert(header.device_id);
                        match ControllerData::parse(&body) {
                            Ok((data, colors)) => {
                                self.cache_controller_data(
                                    header.device_id,
                                    Arc::new(data),
                                    colors,
                                );
                            }
                            Err(e) => {
                                log::warn!(
                                    "unparseable ControllerData for {:?}: {e}",
                                    header.device_id
                                );
                                failed.push((header.device_id, Error::Protocol(e)));
                            }
                        }
                        continue;
                    }
                    // Not a reply — event/push path (auto-ACKs flushed
                    // through the bounded outbound drain, never inline).
                    self.route_and_flush(header, body).await?;
                }
                BatchTick::Frame(Err(e)) => return Err(e),
                BatchTick::Timeout => {
                    let e = Error::Session(SessionFault::RequestTimeout(self.cfg.request_timeout));
                    let clone = e.clone_err();
                    self.on_fault(e);
                    return Err(clone);
                }
            }
        }

        // Reply envelope: consume the completion Acks that follow the
        // last data frames before resolving. Bounded by
        // [`ACK_ENVELOPE`] — a peer that never sends them costs one
        // window here, and their late arrival is routed as a plain
        // event. Commands keep being served throughout.
        if !awaiting_ack.is_empty() {
            let drain = tokio::time::sleep(ACK_ENVELOPE);
            tokio::pin!(drain);
            while !awaiting_ack.is_empty() {
                enum DrainTick {
                    Frame(Result<(Header, Vec<u8>), Error>),
                    Window,
                    Cmd(Option<Command>),
                }
                let tick = tokio::select! {
                    frame = self.next_frame() => DrainTick::Frame(frame),
                    _ = &mut drain => DrainTick::Window,
                    cmd = cmd_rx.recv() => DrainTick::Cmd(cmd),
                };
                match tick {
                    DrainTick::Window => break,
                    DrainTick::Cmd(cmd) => {
                        self.serve_command_while_waiting(cmd).await?;
                    }
                    DrainTick::Frame(Ok((header, body))) => {
                        self.shared
                            .stats
                            .bytes_rx
                            .fetch_add((header.packet_size as u64) + 16, Ordering::Relaxed);
                        if header.packet_id == PacketId::Ack {
                            if let Some((acked, _)) = parse_ack_pair(&body) {
                                if acked == PacketId::RequestControllerData.as_raw()
                                    && awaiting_ack.remove(&header.device_id)
                                {
                                    let _ = self.handle_frame(header, body);
                                    continue;
                                }
                            }
                        }
                        self.route_and_flush(header, body).await?;
                    }
                    DrainTick::Frame(Err(_)) => {
                        // The stream died during the Ack drain. Every
                        // data reply already arrived and was cached,
                        // so the batch succeeded — the dead socket is
                        // discovered by the main loop's next read.
                        break;
                    }
                }
            }
        }

        Ok(failed)
    }

    /// Put one request frame on the wire through the bounded queue.
    ///
    /// The frame joins the same FIFO drain as every other outbound
    /// frame, so the write is deadline-bounded (`write_timeout`),
    /// partial writes resume, and a failure faults the session. A
    /// direct socket write here would bypass the deadline and could
    /// park the whole actor on a wedged TCP stream forever — the
    /// request would never be sent *and* the session never fault.
    ///
    /// The reply wait lives in [`request_on_wire`] /
    /// [`fetch_controller_data_batch`] — splitting the two lets a batch
    /// put *all* requests on the wire before awaiting any reply.
    pub(super) async fn send_request_frame(
        &mut self,
        packet: PacketId,
        device: DeviceId,
        payload: &[u8],
    ) -> Result<(), Error> {
        let rx = self.enqueue_request_frame(packet, device, payload)?;
        // The drain surfaces the specific fault (write timeout, IO
        // error) — not a generic shutdown.
        self.drain_outbound().await?;
        rx.await
            .map_err(|_| Error::Session(SessionFault::Shutdown))?
    }

    /// Serialize one request frame into the outbound queue (no flush).
    ///
    /// Returns the receiver that resolves with the write outcome once
    /// the frame has been fully written (or the session fault failed
    /// it). Returns `Err` immediately when the frame cannot be queued
    /// (oversized payload, no live socket).
    fn enqueue_request_frame(
        &mut self,
        packet: PacketId,
        device: DeviceId,
        payload: &[u8],
    ) -> Result<oneshot::Receiver<Result<(), Error>>, Error> {
        // One size check for every writer path.
        let size = framing::check_frame_size(payload.len())?;
        if self.write.is_none() {
            return Err(Error::Session(SessionFault::Shutdown));
        }
        // The header must carry the *real* payload size: the server
        // reads exactly `pkt_size` bytes after the header, so a zero
        // size would leave the payload in the stream and desynchronize
        // the connection (regression caught by the reconnect test).
        let mut bytes = Vec::with_capacity(crate::protocol::HEADER_SIZE + payload.len());
        bytes.extend_from_slice(&Header::new(packet, device, size).serialize());
        bytes.extend_from_slice(payload);
        let (tx, rx) = oneshot::channel();
        self.out_queue.push_back(PendingFrame {
            bytes,
            reply: tx,
            coalesce: None,
        });
        Ok(rx)
    }

    /// Send a request and await its reply, bounded by the request deadline.
    ///
    /// The deadline covers the send phase too: a slow write counts
    /// against `request_timeout` instead of adding its own drain
    /// budget on top of it.
    ///
    /// A timeout — with no data received at all — is
    /// [`SessionFault::RequestTimeout`]: the session is dropped (the
    /// server may have received the request, and a late reply would be
    /// indistinguishable from one to a future request). A request that
    /// *did* receive its data resolves with it even if the deadline
    /// fires while the envelope window is still open.
    ///
    /// The wait covers the whole *reply envelope*: after the data frame
    /// arrives it keeps reading for the server's completion Ack (bounded
    /// by [`ACK_ENVELOPE`]) and resolves only once the Ack is consumed
    /// or the window expires — so the Ack never leaks into the next
    /// request of the same kind. Expiry is not an error (the data
    /// arrived); see the constant's docs for the trade.
    ///
    /// The wait is *responsive*: the select also polls `cmd_rx`, so
    /// write-only commands (LED frames, control packets, rescan) are
    /// applied and drained while the reply is pending — an animation
    /// loop does not stall behind a slow request. Request-type commands
    /// are deferred (see [`serve_command_while_waiting`]).
    ///
    /// The socket halves are borrowed from `self` per iteration (never
    /// taken), and frame reads go through the persistent
    /// framer, so a timeout drop loses no stream bytes.
    pub(super) async fn request_on_wire(
        &mut self,
        packet: PacketId,
        device: DeviceId,
        payload: &[u8],
        cmd_rx: &mut mpsc::Receiver<Command>,
    ) -> Result<Vec<u8>, Error> {
        // The request budget starts *before* the send phase: a slow
        // write must not add its `drain_timeout` on top of
        // `request_timeout`. A send that outlives the budget leaves
        // the deadline already fired — the first select below
        // resolves the wait with a timeout (no data arrived).
        let deadline = tokio::time::sleep(self.cfg.request_timeout);
        tokio::pin!(deadline);

        self.send_request_frame(packet, device, payload).await?;

        // The data frame, once it arrives, and the envelope timer that
        // gives its completion Ack a chance to show up (see
        // `ACK_ENVELOPE`). The timer starts disarmed; the request
        // deadline always fires before the disarmed value in any
        // realistic configuration.
        let mut data: Option<Vec<u8>> = None;
        let envelope = tokio::time::sleep(ENVELOPE_DISARMED);
        tokio::pin!(envelope);
        loop {
            // Owned result: the frame future borrows `self`, so mutation
            // happens only after the select resolves.
            enum ReqTick {
                Frame(Result<(Header, Vec<u8>), Error>),
                Timeout,
                Envelope,
                Cmd(Option<Command>),
            }
            let tick = tokio::select! {
                frame = self.next_frame() => ReqTick::Frame(frame),
                _ = &mut deadline => ReqTick::Timeout,
                _ = &mut envelope => ReqTick::Envelope,
                cmd = cmd_rx.recv() => ReqTick::Cmd(cmd),
            };
            match tick {
                ReqTick::Cmd(cmd) => {
                    self.serve_command_while_waiting(cmd).await?;
                }
                ReqTick::Frame(Ok((header, body))) => {
                    self.shared
                        .stats
                        .bytes_rx
                        .fetch_add((header.packet_size as u64) + 16, Ordering::Relaxed);
                    // An Ack for *this* (packet_id, device) pair:
                    // - data already in hand → it is the completion Ack
                    //   the envelope is waiting for: consume it and
                    //   resolve with the data.
                    // - no data yet → the server rejected the request
                    //   (or answered without data): a non-OK status
                    //   becomes `ServerRejected`, an OK ack becomes
                    //   `EmptyAckForDataRequest`. Routing through
                    //   `handle_frame` first keeps the event semantics:
                    //   a rejecting Ack for a cache-mutating packet
                    //   drops the optimistic cache entry. The session
                    //   stays healthy — this is a normal server answer,
                    //   not a fault.
                    if header.packet_id == PacketId::Ack {
                        if let Some((acked, status)) = parse_ack_pair(&body) {
                            if acked == packet.as_raw() && header.device_id == device {
                                let _ = self.handle_frame(header, body);
                                return match data.take() {
                                    Some(body) => Ok(body),
                                    None if status == 0 => Err(Error::Protocol(
                                        crate::error::ProtocolError::EmptyAckForDataRequest,
                                    )),
                                    None => Err(Error::ServerRejected {
                                        packet,
                                        device,
                                        status: AckStatus::from_raw(status),
                                    }),
                                };
                            }
                        }
                    }
                    if header.packet_id == packet && header.device_id == device {
                        // The data reply: hold the wait open for the
                        // completion Ack that follows it on the wire
                        // instead of resolving now — a leftover Ack
                        // would be misread by the next same-kind
                        // request (the header cannot tell the two
                        // Acks apart).
                        data = Some(body);
                        envelope
                            .as_mut()
                            .reset(tokio::time::Instant::now() + ACK_ENVELOPE);
                        continue;
                    }
                    // Not the reply — route as event/push.
                    self.route_and_flush(header, body).await?;
                }
                ReqTick::Frame(Err(e)) => {
                    // The stream died while the envelope was being
                    // read. The data arrived *whole* before that, so
                    // the request itself succeeded — resolving with
                    // it matches the pre-envelope behavior (the wait
                    // used to resolve on the data frame and never
                    // read further). The dead socket is discovered by
                    // the main loop's next read, which faults and
                    // reconnects. An error *before* any data arrived
                    // is a real request failure.
                    match data.take() {
                        Some(body) => return Ok(body),
                        None => return Err(e),
                    }
                }
                ReqTick::Envelope => {
                    // The envelope window expired with no completion
                    // Ack: the data is the answer — resolve with it.
                    match data.take() {
                        Some(body) => return Ok(body),
                        // Unreachable in practice: the timer is only
                        // armed once data has arrived, and a request
                        // that never receives data is cut by the
                        // request deadline long before the disarmed
                        // value. Re-arm instead of spinning on a
                        // fired timer.
                        None => envelope
                            .as_mut()
                            .reset(tokio::time::Instant::now() + ENVELOPE_DISARMED),
                    }
                }
                ReqTick::Timeout => {
                    // The request deadline fired. If the data already
                    // arrived, the request succeeded — resolve with it
                    // (the envelope window is a courtesy read and its
                    // expiry is not a fault). Only a request that never
                    // received any data is a timeout.
                    if let Some(body) = data.take() {
                        return Ok(body);
                    }
                    let e = Error::Session(SessionFault::RequestTimeout(self.cfg.request_timeout));
                    let clone = e.clone_err();
                    self.on_fault(e);
                    return Err(clone);
                }
            }
        }
    }

    /// Route one non-reply frame and flush any auto-ACK it produced.
    ///
    /// The auto-ACK never goes inline: a full kernel send buffer would
    /// block the actor indefinitely (no request deadline applies to an
    /// inline write). It joins the outbound queue and is flushed
    /// through the bounded drain instead — `write_timeout`-bounded,
    /// partial writes resume, a failure faults the session. Returns
    /// the drain's fault when the flush faulted the session and
    /// dropped the socket, so the caller sees the real cause.
    async fn route_and_flush(&mut self, header: Header, body: Vec<u8>) -> Result<(), Error> {
        if let Some(ack) = self.handle_frame(header, body) {
            let (tx, _rx) = oneshot::channel();
            self.out_queue.push_back(PendingFrame {
                bytes: ack,
                reply: tx,
                coalesce: None,
            });
            self.drain_outbound().await?;
        }
        Ok(())
    }

    /// Serve a command received while a reply is being awaited.
    ///
    /// Write-only commands are applied right away and the outbound queue
    /// is drained *now*, so their frames reach the wire without waiting
    /// for the reply deadline — a silent server must not stall the
    /// animation loop. Pure in-memory queries are answered right away
    /// too: they touch no wire state that reply matching depends on, so
    /// deferring them behind a slow request would only add latency.
    /// Everything else is deferred until the wait ends (serialized
    /// commands are the invariant that keeps reply matching
    /// unambiguous). `None` — every handle dropped — ends the wait.
    async fn serve_command_while_waiting(&mut self, cmd: Option<Command>) -> Result<(), Error> {
        let Some(cmd) = cmd else {
            // All handles dropped: the actor is on its way out (the main
            // loop's next select sees the closed channel and runs the
            // graceful close). Fail the wait instead of parking on a
            // channel that will never deliver again.
            return Err(Error::Session(SessionFault::Shutdown));
        };
        if !cmd.is_write_only() {
            // Fingerprint lookups are pure actor-side queries — no wire
            // round trip — so a slow server must not stall them behind a
            // pending reply (a resync polling for a device would block
            // the whole wait for nothing).
            if let Command::FindFingerprint { fp, reply } = cmd {
                let ids = self.find_fingerprint_ids(&fp);
                let _ = reply.send(ids);
                return Ok(());
            }
            self.deferred.push_back(cmd);
            return Ok(());
        }
        self.handle_write_command(cmd);
        // The drain surfaces the specific fault (write timeout, IO
        // error) instead of a generic shutdown.
        self.drain_outbound().await?;
        Ok(())
    }

    /// Route one inbound frame: event semantics + broadcast.
    ///
    /// Returns the serialized auto-ACK when the packet is a
    /// [`ProfileAboutToLoad`](PacketId::ProfileAboutToLoad) (the server
    /// blocks on it before continuing), or `None` for every other packet.
    /// The *caller* flushes it: [`request_on_wire`](Self::request_on_wire)
    /// writes it immediately (the awaited reply is gated on it), while the
    /// main loop queues it with the other outbound frames.
    pub(super) fn handle_frame(&mut self, header: Header, payload: Vec<u8>) -> Option<Vec<u8>> {
        // Auto-ACK packets the server blocks on (the
        // table lives on PacketId::requires_inbound_ack).
        let ack = header
            .packet_id
            .requires_inbound_ack()
            .then(|| auto_ack_bytes(header.packet_id, header.device_id));

        match parse_event(header.packet_id, header.device_id, &payload) {
            Some(Ok(event)) => {
                // Publish only when the event actually changed state.
                if self.apply_event(&event) {
                    self.publish_snapshot();
                }
                // Best-effort notification (semantics already applied).
                let _ = self.shared.events.send(event);
            }
            Some(Err(e)) => {
                log::warn!("unparseable event packet {:?}: {e}", header.packet_id);
            }
            None => {
                log::debug!(
                    "stray packet {:?} for device {:?} (no in-flight request)",
                    header.packet_id,
                    header.device_id
                );
            }
        }
        ack
    }
}
