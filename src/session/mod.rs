//! Session actor: one task owns the socket and all mutable session state.
//!
//! # Architecture
//!
//! ```text
//!   ┌──────────────┐   mpsc<Command>   ┌─────────────────────────────────┐
//!   │ Client(Arc)  │ ────────────────► │ Session actor (one task)        │
//!   │ Clone / &self│ ◄──────────────── │  • OwnedReadHalf/WriteHalf      │
//!   └──────────────┘   oneshot replies │  • cache / ids                  │
//!          │                           │  • freshness / Outbound writer  │
//!          │ snapshot (Arc clone)      │  • single writer of state       │
//!          ▼                           └─────────────────────────────────┘
//!   ArcSwap<Snapshot>  ◄──────────────── publish on real change
//! ```
//!
//! What this gives *by construction*:
//!
//! 1. **Cancellation is harmless** — the caller's future only parks on a
//!    oneshot; dropping it never cancels a network operation or mutates
//!    session state. No poison guards, no tombstones.
//! 2. **Single writer** — cache/ids/freshness belong to the actor task
//!    alone; no guards are held across any await. Readers load the COW
//!    snapshot through an `arc_swap::ArcSwap` — a wait-free atomic load
//!    (no lock, no poison) — and publication can
//!    never be skipped.
//! 3. **Consistency without the app reading events** — `SignalUpdate`
//!    and `Ack` semantics are applied to state *inside the actor*;
//!    the broadcast stream is best-effort notification only.
//!    `DeviceListUpdated` is the deliberate exception: a hotplug push
//!    has no state to apply until the list is re-read, so it stays a
//!    pure notification — the app decides when to resync.
//! 4. **One validation point** — every geometry-dependent write (single
//!    or batch) passes [`validation::validate`] against the cached
//!    geometry before the frame reaches the wire; the check runs in the
//!    actor on the already-serialized payload. Admin packets (profiles,
//!    settings, log, rescan) and non-geometry device writes (e.g. the
//!    hidden flag) carry no geometry and skip the validator — where
//!    capability flags matter, the typed methods gate them
//!    client-side. The raw send path is crate-internal, so no public
//!    call can bypass the validator.
//! 5. **Serialized commands, pipelined batches** — the actor processes
//!    one *command* at a time, so no two commands can interleave their
//!    state changes. The one exception is by design: while a reply is
//!    awaited, write-only commands (LED frames, rescan) and pure
//!    in-memory queries are served immediately — they never wait on the
//!    wire, which is what keeps animations flowing behind a slow
//!    request. Within a command, descriptor fetches pipeline: every
//!    request goes on the wire before the first
//!    reply is awaited, and replies are matched by the (packet_id,
//!    device_id) header pair — unique per in-flight batch — so the
//!    ambiguity between concurrent requests still cannot arise. A
//!    request that receives no data before its deadline invalidates
//!    the session ([`SessionFault::RequestTimeout`]); whether the actor
//!    then reconnects depends on `auto_reconnect`.
//! 6. **Bounded write deadlines** — a fired write deadline is a session
//!    fault ([`SessionFault::WriteTimeout`]): the kernel may have taken
//!    part of the frame, so "not delivered" cannot be claimed and
//!    silently retrying would duplicate side effects.

pub mod errors;
pub mod snapshot;
pub mod validation;

mod actor;
mod addr;
mod command;
mod config;
mod framing;
mod handle;
mod handle_admin;
mod handle_config;
mod handle_leds;
mod handle_modes;
mod handle_search;
mod handshake;
mod stats;

pub use addr::Addr;
pub use config::SessionConfig;
pub use errors::{Error, Op, SessionFault, ValidationError};
pub use stats::{FaultSnapshot, FaultStats, StatsSnapshot};

/// Type alias for backwards compatibility with old test code that imported
/// `SessionError` from `session`.
pub type SessionError = Error;
pub use handle::{Client, EventStream, LookupError, RefreshReport};
pub use snapshot::{Freshness, Snapshot};
