//! The outbound write queue: serialization, deadline-bounded drains and
//! failure/reset handling.
//!
//! Inherent `Actor` methods in their own file — navigability only; no
//! component split (see the design notes in the parent module).

use std::sync::atomic::Ordering;

use tokio::io::AsyncWriteExt;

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
    ///
    /// Returns the fault that ended the drain, so callers surface the
    /// *real* cause (write timeout, IO error, socket death) instead of
    /// a generic shutdown.
    pub(super) async fn drain_outbound(&mut self) -> Result<(), Error> {
        let started = std::time::Instant::now();
        loop {
            // Serialize pending work into out_buf when exhausted.
            if self.out_off >= self.out_buf.len() && !self.serialize_pending() {
                return Ok(()); // nothing to send
            }

            let spent = started.elapsed();
            if spent >= self.cfg.drain_timeout {
                // Same reasoning as a fired per-write deadline: partial
                // delivery cannot be ruled out, so the session faults.
                let e = Error::Session(SessionFault::WriteTimeout(self.cfg.drain_timeout));
                let clone = e.clone_err();
                self.on_fault(e);
                return Err(clone);
            }
            let write_budget = self.cfg.write_timeout.min(self.cfg.drain_timeout - spent);

            let write = match self.write.as_mut() {
                Some(w) => w,
                None => {
                    let e = Error::Session(SessionFault::Shutdown);
                    self.fail_outbound(e.clone_err());
                    return Err(e);
                }
            };

            let remaining = &self.out_buf[self.out_off..];
            let result = tokio::time::timeout(write_budget, write.write(remaining)).await;

            match result {
                Ok(Ok(0)) => {
                    // Kernel accepted nothing — treat as WriteZero fault.
                    let e = Error::Session(SessionFault::WriteIo(std::io::Error::other(
                        "write zeroed while sending",
                    )));
                    let clone = e.clone_err();
                    self.on_fault(e);
                    return Err(clone);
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
                    let e = Error::Session(SessionFault::WriteIo(e));
                    let clone = e.clone_err();
                    self.on_fault(e);
                    return Err(clone);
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
                    // Report the *effective* budget: when the drain
                    // remainder clips it, claiming the full
                    // `write_timeout` would misdescribe the deadline
                    // that actually fired.
                    let e = Error::Session(SessionFault::WriteTimeout(write_budget));
                    let clone = e.clone_err();
                    self.on_fault(e);
                    return Err(clone);
                }
            }
        }
    }

    /// Serialize queued frames into `out_buf`. Returns false when there
    /// is nothing pending.
    pub(super) fn serialize_pending(&mut self) -> bool {
        if self.out_queue.is_empty() {
            return false;
        }
        self.out_buf.clear();
        self.out_off = 0;
        self.out_replies.clear();

        // One FIFO for every outbound frame, in call order: a later
        // call is never overtaken by an earlier one queued after it —
        // that ordering is what makes a full-device write issued after
        // a zone write win their overlap. LED frames coalesce by
        // (device, target) at push time (see `Actor::push_out_frame`),
        // so the queue holds at most one frame per LED target.
        //
        // Frames are pre-serialized at the inlet, so this is a pure
        // memcpy.
        while let Some(frame) = self.out_queue.pop_front() {
            self.out_buf.extend_from_slice(&frame.bytes);
            self.out_replies.push(frame.reply);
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
