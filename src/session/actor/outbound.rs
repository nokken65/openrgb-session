//! The outbound write queue: serialization, deadline-bounded drains and
//! failure/reset handling.
//!
//! Inherent `Actor` methods in their own file — navigability only; no
//! component split (see the design notes in the parent module).

use std::sync::atomic::Ordering;

use tokio::io::AsyncWriteExt;

use crate::protocol::{Header, PacketId};
use crate::session::errors::{CloneFault, Error, SessionFault};

use super::Actor;

impl Actor {
    /// Serialize queued frames into `out_buf` and write with a deadline.
    ///
    /// # Write deadlines
    /// Every single write is bounded by `write_timeout`, and the whole
    /// drain pass by the total `drain_timeout` budget — a peer that
    /// accepts bytes dribblingly (a little every few seconds) would
    /// otherwise stretch the pass, and with it the actor loop,
    /// indefinitely. A fired deadline is a *session fault*
    /// ([`SessionFault::WriteTimeout`](crate::session::SessionFault::WriteTimeout)):
    /// the kernel may have accepted part of the frame, so the bytes cannot
    /// be un-sent and silently retrying them would duplicate side effects
    /// (FLASH ops). The fault fails every queued reply and the actor
    /// reconnects.
    pub(super) async fn drain_outbound(&mut self) {
        let started = std::time::Instant::now();
        loop {
            // Serialize pending work into out_buf when exhausted.
            if self.out_off >= self.out_buf.len() && !self.serialize_pending() {
                return; // nothing to send
            }

            let spent = started.elapsed();
            if spent >= self.cfg.drain_timeout {
                // Same reasoning as a fired per-write deadline: partial
                // delivery cannot be ruled out, so the session faults.
                self.on_fault(Error::Session(SessionFault::WriteTimeout(
                    self.cfg.drain_timeout,
                )));
                return;
            }
            let write_budget = self.cfg.write_timeout.min(self.cfg.drain_timeout - spent);

            let write = match self.write.as_mut() {
                Some(w) => w,
                None => {
                    self.fail_outbound(Error::Session(SessionFault::Shutdown));
                    return;
                }
            };

            let remaining = &self.out_buf[self.out_off..];
            let result = tokio::time::timeout(write_budget, write.write(remaining)).await;

            match result {
                Ok(Ok(0)) => {
                    // Kernel accepted nothing — treat as WriteZero fault.
                    self.on_fault(Error::Session(SessionFault::WriteIo(
                        std::io::Error::other("write zeroed while sending"),
                    )));
                    return;
                }
                Ok(Ok(n)) => {
                    self.out_off += n;
                    self.shared
                        .stats
                        .bytes_tx
                        .fetch_add(n as u64, Ordering::Relaxed);
                    if self.out_off >= self.out_buf.len() {
                        for tx in self.out_replies.drain(..) {
                            let _ = tx.send(Ok(()));
                        }
                        self.out_buf.clear();
                        self.out_off = 0;
                    }
                    // Partial write: loop and continue with the remainder.
                }
                Ok(Err(e)) => {
                    self.on_fault(Error::Session(SessionFault::WriteIo(e)));
                    return;
                }
                Err(_) => {
                    // Write deadline fired — the kernel may have taken
                    // part of the frame, so the delivery question cannot
                    // be answered in place. Fault the session: every
                    // queued reply gets the fault, the socket is dropped
                    // and the actor reconnects. The old behaviour (keep
                    // `out_off`, retry behind the caller's back) broke
                    // the "error means not delivered" contract and could
                    // duplicate FLASH-mutating operations. The counter
                    // lives in `faults.write_timeout` — on_fault counts
                    // it (one counter per fault variant).
                    self.on_fault(Error::Session(SessionFault::WriteTimeout(
                        self.cfg.write_timeout,
                    )));
                    return;
                }
            }
        }
    }

    /// Serialize LED frames + control frames into `out_buf`.
    /// Returns false when there is nothing pending.
    pub(super) fn serialize_pending(&mut self) -> bool {
        if self.led_frames.is_empty() && self.control_queue.is_empty() {
            return false;
        }
        self.out_buf.clear();
        self.out_off = 0;
        self.out_replies.clear();

        // Control frames first (FIFO, ordering matters for config ops).
        while let Some(frame) = self.control_queue.pop_front() {
            self.out_buf.extend_from_slice(&frame.bytes);
            self.out_replies.push(frame.reply);
        }

        // Then LED frames (latest state wins; older queued frames for the
        // same device were already replaced at insert time).
        //
        // Frames are pre-serialized at the inlet
        // (`set_leds_unchecked` → `UpdateLeds::serialize_colors`), so
        // this is a pure memcpy — and the size bound came with it: the
        // `u16` counter was validated there, far below `MAX_PACKET_SIZE`.
        for (device, (payload, tx)) in self.led_frames.drain() {
            let header = Header::new(PacketId::UpdateLeds, device, payload.len() as u32);
            self.out_buf.extend_from_slice(&header.serialize());
            self.out_buf.extend_from_slice(&payload);
            self.out_replies.push(tx);
        }

        true
    }

    /// Fail everything queued in `out_buf` with `e`.
    pub(super) fn fail_outbound(&mut self, e: Error) {
        for tx in self.out_replies.drain(..) {
            let _ = tx.send(Err(e.clone_err()));
        }
        self.out_buf.clear();
        self.out_off = 0;
    }

    /// Reset outbound state (session dropped/re-established).
    pub(super) fn reset_outbound(&mut self) {
        self.out_buf.clear();
        self.out_off = 0;
        self.out_replies.clear();
    }
}
