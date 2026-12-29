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

use tokio::sync::{mpsc, oneshot};

use crate::events::{parse_event, AckStatus};
use crate::protocol::packets::ControllerData;
use crate::protocol::{ByteReader, ByteWriter, DeviceId, Header, PacketId};
use crate::session::command::Command;
use crate::session::errors::{CloneFault, Error, SessionFault};
use crate::session::framing;
use crate::session::handshake;

use super::{auto_ack_bytes, parse_ack_pair, Actor, PendingFrame};

impl Actor {
    /// Fetch a controller descriptor from the wire and cache it.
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
        let mut r = ByteReader::new(&reply);
        let (data, colors) = ControllerData::parse(&mut r)?;
        if !r.is_empty() {
            log::warn!("{} trailing bytes in ControllerData", r.remaining());
        }
        let arc = Arc::new(data);
        self.cache_controller_data(device, Arc::clone(&arc), colors);
        self.publish_snapshot();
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
    /// is a session fault.
    ///
    /// Per-device problems (unparseable reply, rejecting Ack) do not
    /// abort the batch: the device stays uncached and every failure is
    /// returned as `(device, error)` once all replies arrived — callers
    /// decide (resync reports and keeps the old entry stale, refresh
    /// reports, searches tolerate).
    /// Session faults (timeout, IO, socket death) fault the session and
    /// abort immediately with `Err`.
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
        self.drain_outbound().await;
        // A failed write faulted the session (the fault is recorded in
        // the stats); surface the specific error to the caller.
        for rx in writes {
            match rx.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(e),
                Err(_) => return Err(Error::Session(SessionFault::Shutdown)),
            }
        }

        let idle = tokio::time::sleep(self.cfg.request_timeout);
        tokio::pin!(idle);
        // Total budget: never reset, so unrelated pushes cannot extend
        // the batch window (the idle deadline above resets on *any*
        // received frame).
        let total = tokio::time::sleep(self.cfg.batch_timeout);
        tokio::pin!(total);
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

                    // An Ack for one of the pending requests resolves it
                    // exactly like in `request_on_wire`: OK status → the
                    // data never arrived, non-OK → server rejection.
                    if header.packet_id == PacketId::Ack {
                        if let Some((acked, status)) = parse_ack_pair(&body) {
                            if acked == PacketId::RequestControllerData.as_raw() {
                                // Stray-Ack attribution (see
                                // `request_on_wire`): a marked pair means
                                // a previous same-kind fetch already
                                // received its data and the completion Ack
                                // is still inbound — consume it via the
                                // event path (clears the mark) and keep
                                // waiting for *our* data replies.
                                if self
                                    .outstanding_data_acks
                                    .contains(&(acked, header.device_id))
                                {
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
                        // The server's completion Ack for this reply is
                        // still inbound — mark the pair so a stray Ack
                        // (from this batch's own reply or an earlier
                        // same-kind fetch) is attributed instead of
                        // misresolved against a pending device.
                        self.outstanding_data_acks
                            .insert((PacketId::RequestControllerData.as_raw(), header.device_id));
                        let mut r = ByteReader::new(&body);
                        match ControllerData::parse(&mut r) {
                            Ok((data, colors)) => {
                                if !r.is_empty() {
                                    log::warn!(
                                        "{} trailing bytes in ControllerData",
                                        r.remaining()
                                    );
                                }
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
                    // Not a reply — event/push path. Auto-ACKs go through
                    // the bounded outbound drain (never inline).
                    if let Some(ack) = self.handle_frame(header, body) {
                        let (tx, _rx) = oneshot::channel();
                        self.control_queue.push_back(PendingFrame {
                            bytes: ack,
                            reply: tx,
                        });
                        self.drain_outbound().await;
                        if self.write.is_none() {
                            return Err(Error::Session(SessionFault::Shutdown));
                        }
                    }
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
        self.publish_snapshot();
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
        self.drain_outbound().await;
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
        self.control_queue
            .push_back(PendingFrame { bytes, reply: tx });
        Ok(rx)
    }

    /// Send a request and await its reply, bounded by the request deadline.
    ///
    /// A timeout is [`SessionFault::RequestTimeout`] — the session is
    /// dropped (the server may have received the request, and a late reply
    /// would be indistinguishable from one to a future request).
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
        self.send_request_frame(packet, device, payload).await?;

        let deadline = tokio::time::sleep(self.cfg.request_timeout);
        tokio::pin!(deadline);
        loop {
            // Owned result: the frame future borrows `self`, so mutation
            // happens only after the select resolves.
            enum ReqTick {
                Frame(Result<(Header, Vec<u8>), Error>),
                Timeout,
                Cmd(Option<Command>),
            }
            let tick = tokio::select! {
                frame = self.next_frame() => ReqTick::Frame(frame),
                _ = &mut deadline => ReqTick::Timeout,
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
                    // Stray-Ack attribution: an Ack for *this*
                    // (packet_id, device) pair whose data reply we
                    // already received for a *previous* request of the
                    // same kind is still inbound from that request (the
                    // server's FIFO per-client queue guarantees it
                    // precedes our data reply). Attribute it to the
                    // previous request — consume via the event path
                    // (which clears the mark) — and keep waiting. The
                    // header alone cannot tell the two Acks apart.
                    if header.packet_id == PacketId::Ack {
                        if let Some((acked, status)) = parse_ack_pair(&body) {
                            if acked == packet.as_raw() && header.device_id == device {
                                if self.outstanding_data_acks.contains(&(acked, device)) {
                                    let _ = self.handle_frame(header, body);
                                    continue;
                                }
                                // An Ack for *this* request resolves
                                // the wait immediately — a non-OK status
                                // becomes `ServerRejected`, an OK ack for
                                // a data request becomes
                                // `EmptyAckForDataRequest` (the data never
                                // arrived). Routing through `handle_frame`
                                // first keeps the event semantics: a
                                // rejecting Ack for a cache-mutating packet
                                // drops the optimistic cache entry. The
                                // session stays healthy — this is a normal
                                // server answer, not a fault.
                                let _ = self.handle_frame(header, body);
                                return Err(if status == 0 {
                                    Error::Protocol(
                                        crate::error::ProtocolError::EmptyAckForDataRequest,
                                    )
                                } else {
                                    Error::ServerRejected {
                                        packet,
                                        device,
                                        status: AckStatus::from_raw(status),
                                    }
                                });
                            }
                        }
                    }
                    if header.packet_id == packet && header.device_id == device {
                        // The server's completion Ack for this reply is
                        // still inbound — mark the pair so the *next*
                        // same-kind request attributes a stray Ack to us
                        // instead of resolving with it.
                        self.outstanding_data_acks.insert((packet.as_raw(), device));
                        return Ok(body);
                    }
                    // Not the reply — route as event/push.
                    if let Some(ack) = self.handle_frame(header, body) {
                        // Never write inline in the read
                        // loop — a full kernel send buffer would block the
                        // actor indefinitely (the request deadline does
                        // not apply to an inline write). Queue the ACK
                        // like the main loop does and flush through the
                        // outbound drain: bounded by `write_timeout`,
                        // partial writes resume, a failure faults the
                        // session. The server may block the reply we are
                        // awaiting on this ACK, so flush *now* instead of
                        // waiting for the post-command drain.
                        let (tx, _rx) = oneshot::channel();
                        self.control_queue.push_back(PendingFrame {
                            bytes: ack,
                            reply: tx,
                        });
                        self.drain_outbound().await;
                        if self.write.is_none() {
                            // The drain faulted (write deadline / IO
                            // error) and dropped the socket; the specific
                            // fault is recorded in the fault stats.
                            return Err(Error::Session(SessionFault::Shutdown));
                        }
                    }
                }
                ReqTick::Frame(Err(e)) => return Err(e),
                ReqTick::Timeout => {
                    let e = Error::Session(SessionFault::RequestTimeout(self.cfg.request_timeout));
                    let clone = e.clone_err();
                    self.on_fault(e);
                    return Err(clone);
                }
            }
        }
    }

    /// Serve a command received while a reply is being awaited.
    ///
    /// Write-only commands are applied right away and the outbound queue
    /// is drained *now*, so their frames reach the wire without waiting
    /// for the reply deadline — a silent server must not stall the
    /// animation loop. Everything else is deferred until the wait ends
    /// (serialized commands are the invariant that keeps reply matching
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
            self.deferred.push_back(cmd);
            return Ok(());
        }
        self.handle_write_command(cmd);
        self.drain_outbound().await;
        if self.read.is_none() || self.write.is_none() {
            // The drain faulted (write deadline / IO error) and dropped
            // the socket; the specific fault is recorded in the fault
            // stats and already delivered to the queued replies.
            return Err(Error::Session(SessionFault::Shutdown));
        }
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
        // Consuming an Ack clears its outstanding-data mark (stray-Ack
        // attribution): whoever reads the frame first owns it, so the
        // marks in `outstanding_data_acks` can never go stale.
        if header.packet_id == PacketId::Ack {
            if let Some((acked, _status)) = parse_ack_pair(&payload) {
                self.outstanding_data_acks
                    .remove(&(acked, header.device_id));
            }
        }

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
