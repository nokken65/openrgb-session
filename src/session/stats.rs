//! Operation statistics: atomic counters and their plain-data snapshots.
//!
//! Observability without a metrics framework: the actor bumps atomics on
//! the hot path, readers take a `StatsSnapshot` whenever they like.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::session::errors::SessionFault;

/// Atomic operation counters (observability without a metrics framework).
#[derive(Debug, Default)]
pub struct Stats {
    /// Successful connects, the first one included.
    pub connects: AtomicU64,
    /// Session faults, one named counter per [`SessionFault`] variant.
    pub faults: FaultStats,
    /// LED frames replaced by a newer one before being sent.
    pub frames_coalesced: AtomicU64,
    /// Bytes written to the socket.
    pub bytes_tx: AtomicU64,
    /// Bytes read from the socket.
    pub bytes_rx: AtomicU64,
}

/// Session-fault counters, one per [`SessionFault`] variant (
/// named fields replace the old anonymous `[AtomicU64; 8]` slots).
#[derive(Debug, Default)]
pub struct FaultStats {
    /// Peer closed the connection ([`SessionFault::Eof`]).
    pub eof: AtomicU64,
    /// Bad header magic or malformed header ([`SessionFault::MalformedHeader`]).
    pub malformed_header: AtomicU64,
    /// Frame claimed a size beyond the safety limit
    /// ([`SessionFault::OversizedFrame`]).
    pub oversized_frame: AtomicU64,
    /// Write I/O error ([`SessionFault::WriteIo`]).
    pub write_io: AtomicU64,
    /// Read I/O error ([`SessionFault::ReadIo`]).
    pub read_io: AtomicU64,
    /// Request reply deadline expired ([`SessionFault::RequestTimeout`]).
    pub request_timeout: AtomicU64,
    /// Explicit shutdown ([`SessionFault::Shutdown`]).
    pub shutdown: AtomicU64,
    /// Planned reconnect replaced the session
    /// ([`SessionFault::Reconnecting`]).
    pub reconnecting: AtomicU64,
    /// Write deadline expired ([`SessionFault::WriteTimeout`] —
    /// a session fault, not a retry).
    pub write_timeout: AtomicU64,
}

/// Map a fault to its counter (the named replacement for the old
/// positional `fault_index`).
pub(crate) fn fault_cell<'a>(stats: &'a FaultStats, f: &SessionFault) -> &'a AtomicU64 {
    match f {
        SessionFault::Eof => &stats.eof,
        SessionFault::MalformedHeader { .. } => &stats.malformed_header,
        SessionFault::OversizedFrame { .. } => &stats.oversized_frame,
        SessionFault::WriteIo(_) => &stats.write_io,
        SessionFault::ReadIo(_) => &stats.read_io,
        SessionFault::RequestTimeout(_) => &stats.request_timeout,
        SessionFault::Shutdown => &stats.shutdown,
        SessionFault::Reconnecting => &stats.reconnecting,
        SessionFault::WriteTimeout(_) => &stats.write_timeout,
    }
}

impl Stats {
    /// Snapshot the counters.
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            connects: self.connects.load(Ordering::Relaxed),
            frames_coalesced: self.frames_coalesced.load(Ordering::Relaxed),
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
            faults: FaultSnapshot {
                eof: self.faults.eof.load(Ordering::Relaxed),
                malformed_header: self.faults.malformed_header.load(Ordering::Relaxed),
                oversized_frame: self.faults.oversized_frame.load(Ordering::Relaxed),
                write_io: self.faults.write_io.load(Ordering::Relaxed),
                read_io: self.faults.read_io.load(Ordering::Relaxed),
                request_timeout: self.faults.request_timeout.load(Ordering::Relaxed),
                shutdown: self.faults.shutdown.load(Ordering::Relaxed),
                reconnecting: self.faults.reconnecting.load(Ordering::Relaxed),
                write_timeout: self.faults.write_timeout.load(Ordering::Relaxed),
            },
        }
    }
}

/// Plain-data view of the actor's atomic operation counters.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatsSnapshot {
    /// Successful connects, the first one included.
    pub connects: u64,
    /// Coalesced LED frames.
    pub frames_coalesced: u64,
    /// Bytes written.
    pub bytes_tx: u64,
    /// Bytes read.
    pub bytes_rx: u64,
    /// Fault counts, named per variant.
    pub faults: FaultSnapshot,
}

/// Plain-data view of the actor's per-fault counters (the atomic
/// `FaultStats` store is internal; this is the readable snapshot).
#[derive(Debug, Clone, Copy, Default)]
pub struct FaultSnapshot {
    /// [`SessionFault::Eof`] count.
    pub eof: u64,
    /// [`SessionFault::MalformedHeader`] count.
    pub malformed_header: u64,
    /// [`SessionFault::OversizedFrame`] count.
    pub oversized_frame: u64,
    /// [`SessionFault::WriteIo`] count.
    pub write_io: u64,
    /// [`SessionFault::ReadIo`] count.
    pub read_io: u64,
    /// [`SessionFault::RequestTimeout`] count.
    pub request_timeout: u64,
    /// [`SessionFault::Shutdown`] count.
    pub shutdown: u64,
    /// [`SessionFault::Reconnecting`] count.
    pub reconnecting: u64,
    /// [`SessionFault::WriteTimeout`] count.
    pub write_timeout: u64,
}
