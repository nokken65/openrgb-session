//! Actor regressions: golden-wire frames, lifecycle, fault handling and
//! the mock-server reconnect/lifecycle suite.
//!
//! Moved verbatim out of the pre-split `actor.rs`; `use super::*` reaches
//! the actor module exactly as the inline `mod tests` used to.

use super::*;
use crate::session::EventStream;

fn test_shared() -> Arc<SessionShared> {
    let (events, _rx) = broadcast::channel(4);
    Arc::new(SessionShared {
        snapshot: arc_swap::ArcSwap::from_pointee(Snapshot::empty()),
        events,
        dead: AtomicBool::new(false),
        stats: Stats::default(),
    })
}

/// An actor with default config and shared state (the first-connect
/// oneshot is dropped by the test — nobody is waiting for it).
fn test_actor() -> Actor {
    let (ftx, _frx) = oneshot::channel();
    Actor::new(SessionConfig::default(), test_shared(), ftx)
}

/// An *open* command channel for tests that call methods polling
/// `cmd_rx` while waiting (request waits, connect/sync). The sender is
/// returned so the caller keeps it alive — bind it as `_cmd_tx`;
/// dropping it would close the channel and end those waits early.
fn open_cmd_rx() -> (mpsc::Sender<Command>, mpsc::Receiver<Command>) {
    mpsc::channel(1)
}

/// Golden-wire regression: the actor-spliced
/// `UpdateLeds` frame must be the wire payload (u32 data_size, u16
/// num_colors, [r,g,b,0]*n — produced at the inlet by
/// `UpdateLeds::serialize_colors`) behind a header carrying the
/// *target* device. The old (wrong) layout was u32 1 + u32 device +
/// u32 count + colors with a hardcoded DeviceId(0) header.
// Uses the feature-gated `test-utils` mock descriptor.
#[cfg(feature = "test-utils")]
#[tokio::test]
async fn golden_update_leds_frame() {
    let mut actor = test_actor();
    actor.ids = vec![DeviceId(1)];
    actor.cache_controller_data(
        DeviceId(1),
        Arc::new(ControllerData::mock_simple("KB", 2)),
        vec![],
    );
    let (tx, mut rx) = oneshot::channel();
    // The inlet-serialized payload for two colors (red, green).
    let payload: Vec<u8> = vec![
        0x0E, 0x00, 0x00, 0x00, // data_size = 14
        0x02, 0x00, // 2 colors
        0xFF, 0x00, 0x00, 0x00, // red
        0x00, 0xFF, 0x00, 0x00, // green
    ];
    let (_cmd_tx, mut cmd_rx) = open_cmd_rx();
    actor
        .handle_command(
            Command::SetLeds {
                device: DeviceId(1),
                payload,
                reply: tx,
            },
            &mut cmd_rx,
        )
        .await;

    assert!(actor.serialize_pending());

    // header: magic | device 1 | UpdateLeds (1050) | size 14
    let header: Vec<u8> = vec![
        0x4F, 0x52, 0x47, 0x42, 0x01, 0x00, 0x00, 0x00, 0x1A, 0x04, 0x00, 0x00, 0x0E, 0x00, 0x00,
        0x00,
    ];
    let mut expected = header;
    expected.extend_from_slice(&[
        0x0E, 0x00, 0x00, 0x00, 0x02, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00,
    ]);
    assert_eq!(actor.out_buf, expected);
    // The caller's reply slot is queued for post-write resolution.
    assert_eq!(actor.out_replies.len(), 1);
    assert!(matches!(
        rx.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
}

/// Golden-wire regression: the auto-ACK for
/// ProfileAboutToLoad must be a full 8-byte Ack payload — u32
/// acked_packet_id (159) + u32 status (0) — not an empty Ack (the old
/// behaviour made the peer read two u32s past the packet).
#[test]
fn golden_auto_ack_bytes() {
    let bytes = auto_ack_bytes(PacketId::ProfileAboutToLoad, DeviceId(3));
    // header: magic | device 3 | Ack (10) | size 8
    let header: Vec<u8> = vec![
        0x4F, 0x52, 0x47, 0x42, 0x03, 0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00,
        0x00,
    ];
    // payload: acked 159 (ProfileAboutToLoad) | status ok
    let payload: Vec<u8> = vec![0x9F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    let mut expected = header;
    expected.extend_from_slice(&payload);
    assert_eq!(bytes, expected);
}

/// `handle_frame` must return the ACK bytes for ProfileAboutToLoad (the
/// caller flushes them) and `None` for everything else.
#[test]
fn handle_frame_returns_ack_only_for_profile_about_to_load() {
    let mut actor = test_actor();

    let ack = actor.handle_frame(
        Header::new(PacketId::ProfileAboutToLoad, DeviceId(1), 0),
        Vec::new(),
    );
    assert_eq!(
        ack,
        Some(auto_ack_bytes(PacketId::ProfileAboutToLoad, DeviceId(1)))
    );

    // Unknown packets parse to no event and need no ACK.
    assert!(actor
        .handle_frame(
            Header::new(PacketId::Unknown(9999), DeviceId(1), 0),
            Vec::new()
        )
        .is_none());
}

/// The jitter keeps the sleep inside ±25% of the requested interval —
/// enough to desynchronize retrying sessions, never enough to matter
/// on its own.
#[test]
fn jittered_backoff_stays_within_bounds() {
    let base = Duration::from_millis(1000);
    for _ in 0..1000 {
        let j = jittered_backoff(base);
        assert!(
            j >= Duration::from_millis(750) && j <= Duration::from_millis(1250),
            "jittered backoff out of bounds: {j:?}"
        );
    }
}

/// The retry interval returns to the minimum only after a long stable
/// connection — a short-lived session must not earn the reset (that is
/// what made a connect → fault → reconnect loop run at the minimum
/// interval forever).
#[test]
fn settle_backoff_resets_only_after_stability() {
    let mut actor = test_actor();
    actor.backoff = Duration::from_secs(4);
    let now = std::time::Instant::now();
    actor.connected_at = Some(now);

    // 10s of uptime: not stable yet, the interval stays.
    actor.settle_backoff(now + Duration::from_secs(10));
    assert_eq!(actor.backoff, Duration::from_secs(4));
    assert!(actor.connected_at.is_some());

    // 30s+: stable — the interval goes back to the minimum.
    actor.settle_backoff(now + BACKOFF_RESET_AFTER);
    assert_eq!(actor.backoff, BACKOFF_MIN);
    assert!(actor.connected_at.is_none());
}

/// Regression: freshly connected streams carry SO_KEEPALIVE, and
/// TCP_NODELAY — set *after* the keepalive round trip (the round trip
/// can reset other socket options; the pre-actor client hit exactly
/// that, commit `6885bee`) — survives.
#[tokio::test]
async fn enable_keepalive_sets_so_keepalive() {
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // Connect completes via the listener backlog; no accept needed —
    // enable_keepalive performs no I/O on the peer.
    let stream = TcpStream::connect(addr).await.unwrap();

    let stream = Actor::enable_keepalive(stream).unwrap();
    stream.set_nodelay(true).unwrap();

    // Inspect through a duplicated fd (socket2 takes ownership).
    let std_stream = stream.into_std().unwrap();
    let dup = std_stream.try_clone().unwrap();
    let sock = socket2::Socket::from(dup);
    assert!(sock.keepalive().unwrap(), "SO_KEEPALIVE must be set");
    assert!(sock.tcp_nodelay().unwrap(), "TCP_NODELAY must survive");
}

// (The old `serialize_pending_rejects_oversized_led_frame` test is
// gone: oversize is now impossible by construction — the
// inlet serializes through `UpdateLeds::serialize_colors`, which
// rejects > u16::MAX colors with `TooManyItems` before a command is
// ever queued; see `protocol::packets::update_leds` tests.)

/// Regression: a frame read future dropped mid-frame (the `select!`
/// cmd branch won) must not lose the bytes already consumed — a command
/// processed between the drop and the resume, then the frame completes
/// exactly where it stopped.
#[tokio::test]
async fn partial_frame_survives_command_handling() {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut actor = test_actor();
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut peer, _accepted) = listener.accept().await.unwrap();
    let (read, write) = stream.into_split();
    actor.read = Some(read);
    actor.write = Some(write);

    // Peer sends one frame, split mid-payload.
    let payload = [1u8, 2, 3, 4, 5, 6, 7, 8];
    let header = Header::new(PacketId::Ack, DeviceId(1), payload.len() as u32);
    let mut frame = Vec::new();
    frame.extend_from_slice(&header.serialize());
    frame.extend_from_slice(&payload);
    let split = crate::protocol::HEADER_SIZE + 4;
    peer.write_all(&frame[..split]).await.unwrap();

    // The frame future loses the select: dropped mid-read.
    let dropped = tokio::time::timeout(Duration::from_millis(50), actor.next_frame()).await;
    assert!(
        dropped.is_err(),
        "frame incomplete — future must stay pending"
    );

    // A concurrent command is processed between drop and resume.
    let (tx, _rx) = oneshot::channel();
    let (_cmd_tx, mut cmd_rx) = open_cmd_rx();
    let outcome = actor
        .handle_command(
            Command::SendControl {
                packet: PacketId::RequestRescanDevices,
                device: DeviceId(1),
                payload: vec![7],
                target: None,
                reply: tx,
            },
            &mut cmd_rx,
        )
        .await;
    assert!(matches!(outcome, LoopOutcome::Continue));
    assert_eq!(actor.out_queue.len(), 1);

    // Resume: the rest arrives; the frame must reassemble intact.
    peer.write_all(&frame[split..]).await.unwrap();
    let (h, body) = actor.next_frame().await.unwrap();
    assert_eq!(h.packet_id, PacketId::Ack);
    assert_eq!(body, payload);
    // ...and the command state was not clobbered by the read.
    assert_eq!(actor.out_queue.len(), 1);
}

/// Regression: a session fault clears the socket halves *and they
/// stay cleared* — there is no take/restore path that could resurrect
/// stale halves over a replaced session.
#[tokio::test]
async fn fault_clears_socket_and_fails_waiters() {
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stream = TcpStream::connect(addr).await.unwrap();
    let (_peer, _accepted) = listener.accept().await.unwrap();

    let mut actor = test_actor();
    let (read, write) = stream.into_split();
    actor.read = Some(read);
    actor.write = Some(write);

    let (ltx, mut lrx) = oneshot::channel();
    // Minimal valid UpdateLeds payload (0 colors) — content is
    // irrelevant, the fault must fail the reply anyway.
    actor.out_queue.push_back(PendingFrame {
        bytes: led_frame_bytes(PacketId::UpdateLeds, DeviceId(1), vec![6, 0, 0, 0, 0, 0]),
        reply: ltx,
        coalesce: Some((DeviceId(1), LedSlot::All)),
    });
    let (ctx, mut crx) = oneshot::channel();
    actor.out_queue.push_back(PendingFrame {
        bytes: vec![0; 16],
        reply: ctx,
        coalesce: None,
    });

    actor.on_fault(Error::Session(SessionFault::Eof));

    assert!(actor.read.is_none() && actor.write.is_none());
    assert!(actor.out_queue.is_empty());
    match crx.try_recv() {
        Ok(Err(Error::Session(SessionFault::Eof))) => {}
        other => panic!("control reply must get the fault, got {other:?}"),
    }
    match lrx.try_recv() {
        Ok(Err(Error::Session(SessionFault::Eof))) => {}
        other => panic!("LED reply must get the fault, got {other:?}"),
    }
}

/// Regression: a failed *first* connect kills the actor instead of
/// lurking as an orphan retry loop (the handle side observes `dead`).
#[tokio::test]
async fn first_connect_failure_kills_actor() {
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener); // port closed: connect is refused

    let cfg = SessionConfig {
        addr: addr.into(),
        auto_reconnect: true, // old behaviour: retry forever in background
        ..Default::default()
    };
    let (shared, _cmd_tx, first) = spawn(cfg);

    // The real first-connect error (connection refused → Io) is
    // reported through the oneshot, not swallowed into Shutdown.
    let outcome = tokio::time::timeout(Duration::from_secs(2), first)
        .await
        .expect("actor never reported the first-connect outcome")
        .expect("actor dropped the first-connect sender");
    assert!(
        matches!(outcome, Err(Error::Io(_))),
        "expected the real I/O error, got {outcome:?}"
    );

    // ...and the actor is gone, not an orphan retry loop.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !shared.dead.load(Ordering::SeqCst) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "actor became an orphan retry loop"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A stream created after the actor exits must still observe the
/// closure: the terminal broadcast is not replayed to late
/// subscribers, so `next()` synthesises [`Event::SessionClosed`] from
/// the `dead` flag instead of parking forever.
#[tokio::test]
async fn event_stream_after_actor_exit_resolves_session_closed() {
    let shared = test_shared();
    shared.dead.store(true, Ordering::SeqCst);

    let mut stream = EventStream::from_shared(Arc::clone(&shared));
    let ev = tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .expect("next() hung on a dead session")
        .unwrap();
    assert_eq!(ev, Event::SessionClosed);

    // Subsequent calls resolve with the channel-closed error — not
    // another event, not a hang.
    let err = tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .expect("next() hung after the closure was observed")
        .unwrap_err();
    assert!(matches!(err, Error::Io(_)), "unexpected error: {err:?}");
}

/// Sanity: while the session is alive the stream delivers events
/// normally — the dead-check must not swallow or short-circuit them.
#[tokio::test]
async fn event_stream_delivers_events_while_alive() {
    let shared = test_shared();
    let mut stream = EventStream::from_shared(Arc::clone(&shared));

    shared.events.send(Event::DeviceListUpdated).unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .expect("next() hung on a live session")
        .unwrap();
    assert_eq!(ev, Event::DeviceListUpdated);
}

/// Slow reader: events were broadcast before the actor exited, but
/// the stream has not read them yet. `next()` must drain the buffer
/// before it falls back to the synthesised [`Event::SessionClosed`] —
/// a dead-check that short-circuits would silently discard events
/// that were already delivered to this subscriber.
#[tokio::test]
async fn event_stream_drains_buffer_before_dead_check() {
    let shared = test_shared();
    let mut stream = EventStream::from_shared(Arc::clone(&shared));

    shared.events.send(Event::DeviceListUpdated).unwrap();
    shared.dead.store(true, Ordering::SeqCst);

    // The buffer holds an event broadcast before the session died:
    // it must come out first, not be skipped for the terminal event.
    let ev = tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .expect("next() hung with a buffered event")
        .unwrap();
    assert_eq!(ev, Event::DeviceListUpdated);

    // Only once the buffer is drained does the synthesised terminal
    // event follow.
    let ev = tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .expect("next() hung after the buffer was drained")
        .unwrap();
    assert_eq!(ev, Event::SessionClosed);
}

/// Mock-server-backed regressions (reconnect-in-place, lifecycle).
#[cfg(feature = "test-utils")]
mod mock {
    use super::*;
    use crate::protocol::packets::ZoneData;
    use crate::protocol::ControllerList;
    use crate::session::Client;
    use crate::test_utils::MockServer;
    use tokio::io::AsyncWriteExt;

    fn cfg_for(server: &MockServer) -> SessionConfig {
        SessionConfig {
            addr: server.addr().into(),
            request_timeout: Duration::from_secs(2),
            ..Default::default()
        }
    }

    /// Wait until the published snapshot reaches `gen` (or fail).
    async fn wait_generation(shared: &Arc<SessionShared>, gen: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if shared.snapshot.load().generation >= gen {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "generation never reached {gen}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Wait until the actor task has exited (or fail).
    async fn wait_dead(shared: &Arc<SessionShared>) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !shared.dead.load(Ordering::SeqCst) {
            assert!(tokio::time::Instant::now() < deadline, "actor did not exit");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Regression: `Reconnect` replaces the socket *in place* and the
    /// new session serves requests. (The old take/restore loop put the
    /// stale, already-dead halves back after the reconnect.)
    #[tokio::test]
    async fn reconnect_replaces_socket_and_session_works() {
        let server = MockServer::start().await.unwrap();
        let (shared, cmd_tx, _first) = spawn(cfg_for(&server));
        wait_generation(&shared, 1).await;

        let (tx, rx) = oneshot::channel();
        cmd_tx.send(Command::Reconnect { reply: tx }).await.unwrap();
        let r = tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("reconnect hung")
            .unwrap();
        assert!(r.is_ok(), "reconnect failed: {r:?}");
        wait_generation(&shared, 2).await;

        // The session is alive: a request round-trips on the NEW socket.
        let mut w = ByteWriter::new();
        w.write_u32(crate::session::handshake::PROTOCOL_VERSION);
        let (tx, rx) = oneshot::channel();
        cmd_tx
            .send(Command::Request {
                packet: PacketId::RequestControllerCount,
                device: DeviceId(0),
                payload: w.into_bytes(),
                reply: tx,
            })
            .await
            .unwrap();
        let r = tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("request hung")
            .unwrap();
        assert!(r.is_ok(), "request on new session failed: {r:?}");
        assert!(!shared.dead.load(Ordering::SeqCst));

        server.shutdown().await;
    }

    /// Regression: a write accepted against the *old* session's cache/ids
    /// while the actor sits in reconnect backoff must fail honestly —
    /// not be flushed onto the new socket, where the DeviceId assignments
    /// may differ (the frame would then paint the wrong device).
    #[tokio::test]
    async fn writes_queued_during_backoff_fail_not_forwarded() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(7), ControllerData::mock_simple("KB", 2))
            .await;
        let (shared, cmd_tx, _first) = spawn(cfg_for(&server));
        wait_generation(&shared, 1).await;

        let device = *shared
            .snapshot
            .load()
            .ids
            .iter()
            .next()
            .expect("no devices");
        assert_eq!(device, DeviceId(7));

        // Kill the connection: the actor faults and starts backing off.
        server.disconnect().await;
        // Wait until the fault is recorded — the actor has left the
        // steady state and the backoff (>= ~190ms even with jitter) is
        // still running.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while shared.stats.faults.eof.load(Ordering::Relaxed) == 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "no fault recorded after disconnect"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // A write served during the backoff (validated against the
        // still-present old cache) queues up instead of failing at the
        // call site.
        let (tx, rx) = oneshot::channel();
        cmd_tx
            .send(Command::SendControl {
                packet: PacketId::Unknown(0x77),
                device,
                payload: vec![0xAA],
                target: None,
                reply: tx,
            })
            .await
            .unwrap();

        // The reconnect happens; the queued frame must fail with an
        // explicit Reconnecting — never ride the new socket.
        wait_generation(&shared, 2).await;
        let outcome = tokio::time::timeout(Duration::from_secs(2), rx)
            .await
            .expect("queued frame's reply never resolved")
            .expect("reply sender dropped without a result");
        assert!(
            matches!(outcome, Err(Error::Session(SessionFault::Reconnecting))),
            "queued frame resolved as {outcome:?}"
        );
        assert!(
            !server
                .state()
                .received()
                .await
                .iter()
                .any(|(p, _, _)| *p == PacketId::Unknown(0x77)),
            "stale frame was flushed into the new socket"
        );

        server.shutdown().await;
    }

    /// Regression: `Command::Close` actually terminates the actor.
    #[tokio::test]
    async fn close_command_terminates_actor() {
        let server = MockServer::start().await.unwrap();
        let (shared, cmd_tx, _first) = spawn(cfg_for(&server));
        wait_generation(&shared, 1).await;

        let (tx, rx) = oneshot::channel();
        cmd_tx.send(Command::Close { reply: tx }).await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("close hung")
            .expect("actor died without replying to Close");
        assert!(reply.is_ok());

        wait_dead(&shared).await;
        server.shutdown().await;
    }

    /// Regression: dropping every command sender (all `Client`
    /// handles) closes the channel and stops the actor — no leak.
    #[tokio::test]
    async fn dropping_senders_terminates_actor() {
        let server = MockServer::start().await.unwrap();
        let (shared, cmd_tx, _first) = spawn(cfg_for(&server));
        wait_generation(&shared, 1).await;

        drop(cmd_tx);
        wait_dead(&shared).await;
        server.shutdown().await;
    }

    /// The actor announces its own exit with a terminal
    /// [`Event::SessionClosed`]: the broadcast sender lives in
    /// `SessionShared` (an `Arc` every handle holds), so without it a
    /// stream waiter would hang forever on a dead session.
    #[tokio::test]
    async fn actor_exit_emits_terminal_session_closed_event() {
        let server = MockServer::start().await.unwrap();
        let (shared, cmd_tx, _first) = spawn(cfg_for(&server));
        wait_generation(&shared, 1).await;

        let mut rx = shared.events.subscribe();
        let (tx, reply) = oneshot::channel();
        cmd_tx.send(Command::Close { reply: tx }).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), reply)
            .await
            .expect("close hung")
            .unwrap()
            .unwrap();

        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("no terminal event after close")
            .expect("event channel closed before SessionClosed");
        assert_eq!(ev, Event::SessionClosed);
        wait_dead(&shared).await;
        server.shutdown().await;
    }

    /// Regression: a stream created *after* the actor exits — the
    /// terminal broadcast already gone — still observes the closure
    /// instead of parking on a channel that will never deliver again.
    #[tokio::test]
    async fn event_stream_after_close_resolves_session_closed() {
        let server = MockServer::start().await.unwrap();
        let (shared, cmd_tx, _first) = spawn(cfg_for(&server));
        wait_generation(&shared, 1).await;

        let (tx, reply) = oneshot::channel();
        cmd_tx.send(Command::Close { reply: tx }).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), reply)
            .await
            .expect("close hung")
            .unwrap()
            .unwrap();
        wait_dead(&shared).await;

        let mut stream = EventStream::from_shared(Arc::clone(&shared));
        let ev = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("next() hung after the actor exited")
            .unwrap();
        assert_eq!(ev, Event::SessionClosed);
        server.shutdown().await;
    }

    /// Regression: a session fault reconnects only with `auto_reconnect`
    /// — the same gate as a failed connect. With it disabled the actor
    /// must exit on the first fault instead of silently reconnecting.
    #[tokio::test]
    async fn fault_without_auto_reconnect_exits_actor() {
        let server = MockServer::start().await.unwrap();
        let cfg = SessionConfig {
            auto_reconnect: false,
            ..cfg_for(&server)
        };
        let (shared, _cmd_tx, _first) = spawn(cfg);
        wait_generation(&shared, 1).await;

        let mut rx = shared.events.subscribe();
        // Drop the server's write half → the actor's read sees EOF.
        server.disconnect().await;

        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("actor neither exited nor announced SessionClosed")
            .expect("event channel closed before SessionClosed");
        assert_eq!(ev, Event::SessionClosed);
        wait_dead(&shared).await;
        server.shutdown().await;
    }

    /// Regression: the reconnect backoff watches the command channel.
    /// With a dead server the actor retries with exponential backoff;
    /// dropping every handle *during* the backoff must stop it — an
    /// orphan retry loop would outlive all handles forever.
    #[tokio::test]
    async fn dropping_handles_during_reconnect_backoff_exits_actor() {
        let server = MockServer::start().await.unwrap();
        let (shared, cmd_tx, _first) = spawn(cfg_for(&server));
        wait_generation(&shared, 1).await;

        // Kill the server entirely: the connection drops (fault) and
        // the port closes (every reconnect attempt is refused), so the
        // actor settles into the backoff loop.
        server.shutdown().await;
        // Let the fault + first failed reconnect land inside the
        // backoff sleep before dropping the handles.
        tokio::time::sleep(Duration::from_millis(400)).await;
        drop(cmd_tx);

        wait_dead(&shared).await;
    }

    /// Regression: a client name with an internal NUL fails cleanly
    /// (a local protocol error before the name is sent) instead of
    /// truncating server-side and leaving the remaining bytes in the
    /// stream — a framing desync. `write_null_terminated` rejects it;
    /// the old hand-rolled payload did not.
    #[tokio::test]
    async fn client_name_with_internal_nul_fails_cleanly() {
        let server = MockServer::start().await.unwrap();
        let cfg = SessionConfig {
            addr: server.addr().into(),
            client_name: "bad\0name".to_string(),
            ..Default::default()
        };
        let outcome = tokio::time::timeout(Duration::from_secs(2), Client::connect_with(cfg))
            .await
            .expect("connect hung on a NUL client name")
            .expect_err("NUL client name must fail, not connect");
        assert!(
            matches!(
                outcome,
                Error::Protocol(crate::error::ProtocolError::StringContainsNul)
            ),
            "expected a clean StringContainsNul error, got {outcome:?}"
        );
        server.shutdown().await;
    }

    /// Regression: a cache-mutating packet marks the descriptor
    /// Stale, and the next layout-dependent write is refused with
    /// LayoutUnavailable until the descriptor is re-fetched
    /// (Confirmed). An accepted `SetLeds` marks PendingWrite.
    #[tokio::test]
    async fn cache_mutating_write_marks_stale_and_gates_next_write() {
        let mut actor = test_actor();
        actor.ids = vec![DeviceId(1)];
        actor.cache_controller_data(
            DeviceId(1),
            Arc::new(ControllerData::mock_simple("KB", 2)),
            vec![],
        );
        assert_eq!(actor.freshness[&DeviceId(1)], Freshness::Confirmed);

        // SetHidden changes server-side state; the cached entry is
        // suspect from now on (published Stale for the handle side).
        let (tx, _rx) = oneshot::channel();
        let (_cmd_tx, mut cmd_rx) = open_cmd_rx();
        actor
            .handle_command(
                Command::SendControl {
                    packet: PacketId::SetHidden,
                    device: DeviceId(1),
                    payload: vec![0],
                    target: None,
                    reply: tx,
                },
                &mut cmd_rx,
            )
            .await;
        assert_eq!(actor.freshness[&DeviceId(1)], Freshness::Stale);

        // A geometry-dependent write is refused until re-fetch.
        let (tx, mut rx) = oneshot::channel();
        let (_cmd_tx, mut cmd_rx) = open_cmd_rx();
        actor
            .handle_command(
                Command::SetLeds {
                    device: DeviceId(1),
                    payload: vec![
                        0x0E, 0x00, 0x00, 0x00, // data_size 14
                        0x02, 0x00, // 2 colors
                        0x01, 0x02, 0x03, 0x00, 0x01, 0x02, 0x03, 0x00,
                    ],
                    reply: tx,
                },
                &mut cmd_rx,
            )
            .await;
        assert!(matches!(
            rx.try_recv(),
            Ok(Err(Error::Validation(ValidationError::LayoutUnavailable(
                DeviceId(1)
            ))))
        ));

        // Re-fetch the descriptor (Confirmed) → the write goes
        // through and is marked PendingWrite until the UPDATELEDS
        // echo arrives.
        actor.cache_controller_data(
            DeviceId(1),
            Arc::new(ControllerData::mock_simple("KB", 2)),
            vec![],
        );
        let (tx, mut rx) = oneshot::channel();
        actor
            .handle_command(
                Command::SetLeds {
                    device: DeviceId(1),
                    payload: vec![
                        0x0E, 0x00, 0x00, 0x00, // data_size 14
                        0x02, 0x00, // 2 colors
                        0x01, 0x02, 0x03, 0x00, 0x01, 0x02, 0x03, 0x00,
                    ],
                    reply: tx,
                },
                &mut cmd_rx,
            )
            .await;
        assert!(
            matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "accepted write resolves the reply after the flush"
        );
        assert!(actor
            .out_queue
            .iter()
            .any(|f| f.coalesce == Some((DeviceId(1), LedSlot::All))));
        assert_eq!(actor.freshness[&DeviceId(1)], Freshness::PendingWrite);
    }

    /// Regression: an UPDATELEDS SignalUpdate applies the new colors
    /// to the color map and confirms a pending LED write, without
    /// touching the (immutable) descriptor.
    #[test]
    fn updateleds_signal_update_applies_colors_and_confirms() {
        let mut actor = test_actor();
        actor
            .cache
            .insert(DeviceId(1), Arc::new(ControllerData::mock_simple("KB", 2)));
        actor.freshness.insert(DeviceId(1), Freshness::PendingWrite);

        // Color Description payload: u16 count + [r,g,b,0] × n —
        // exactly what `Event::signal_update_colors` parses.
        let mut w = ByteWriter::new();
        w.write_u16(2);
        w.write_colors(&[
            crate::protocol::Color::new(1, 2, 3),
            crate::protocol::Color::new(4, 5, 6),
        ]);
        let event = Event::SignalUpdate {
            device_id: DeviceId(1),
            reason: crate::events::signal_reason::UPDATELEDS,
            payload: w.into_bytes(),
        };
        actor.apply_event(&event);

        assert_eq!(
            &*actor.colors[&DeviceId(1)],
            &[
                crate::protocol::Color::new(1, 2, 3),
                crate::protocol::Color::new(4, 5, 6),
            ]
        );
        assert_eq!(
            actor.freshness[&DeviceId(1)],
            Freshness::Confirmed,
            "the UPDATELEDS echo confirms a pending LED write"
        );
    }

    /// Colors apply, but geometry is *not* blessed — a Stale
    /// descriptor (e.g. after a resize) stays Stale through a
    /// color-only update.
    #[test]
    fn updateleds_does_not_confirm_stale_geometry() {
        let mut actor = test_actor();
        actor
            .cache
            .insert(DeviceId(1), Arc::new(ControllerData::mock_simple("KB", 2)));
        actor.freshness.insert(DeviceId(1), Freshness::Stale);

        let mut w = ByteWriter::new();
        w.write_u16(1);
        w.write_colors(&[crate::protocol::Color::new(9, 9, 9)]);
        let event = Event::SignalUpdate {
            device_id: DeviceId(1),
            reason: crate::events::signal_reason::UPDATELEDS,
            payload: w.into_bytes(),
        };
        actor.apply_event(&event);

        assert_eq!(actor.colors[&DeviceId(1)].len(), 1);
        assert_eq!(actor.freshness[&DeviceId(1)], Freshness::Stale);
    }

    /// Error-Ack eviction policy:
    /// - a rejection of a cache-mutating packet evicts the optimistic
    ///   cache entry — the geometry the server just rejected is no
    ///   longer trusted, so later layout-dependent writes must not
    ///   validate against it;
    /// - an `ErrorInvalidId` rejection evicts the *whole* ID-keyed
    ///   view whatever the packet was — the server says the device is
    ///   not at that ID, and keeping the entry would let writes to a
    ///   dead device keep passing validation forever. `UpdateMode`
    ///   rejections included: their Ack must not be swallowed by the
    ///   mode-patch logic first;
    /// - any other rejection of a packet that does not mutate the
    ///   cache leaves the entry alone: the server rejected the
    ///   *payload*, not the geometry or the device.
    #[test]
    fn error_ack_eviction_policy() {
        let mut actor = test_actor();
        actor.ids = vec![DeviceId(1)];
        actor.cache_controller_data(
            DeviceId(1),
            Arc::new(ControllerData::mock_simple("KB", 2)),
            vec![],
        );
        assert!(actor.cache.contains_key(&DeviceId(1)));
        assert!(actor.fingerprints.contains_key(&DeviceId(1)));

        // ConfigureDevice mutates the cache; a rejection invalidates it
        // (but the ID itself stays valid — only the geometry is gone).
        let changed = actor.apply_event(&Event::Ack {
            device_id: DeviceId(1),
            acked_packet_id: PacketId::ConfigureDevice.as_raw(),
            status: crate::events::AckStatus::ErrorInvalidData,
        });
        assert!(changed, "eviction must publish a change");
        assert!(!actor.cache.contains_key(&DeviceId(1)));
        assert!(!actor.fingerprints.contains_key(&DeviceId(1)));
        assert!(!actor.colors.contains_key(&DeviceId(1)));
        assert_eq!(actor.freshness[&DeviceId(1)], Freshness::Stale);
        assert!(actor.ids.contains(&DeviceId(1)));

        // Re-cache, then an error Ack for UpdateLeds (not cache-mutating,
        // ID still valid): the entry must survive.
        actor.cache_controller_data(
            DeviceId(1),
            Arc::new(ControllerData::mock_simple("KB", 2)),
            vec![],
        );
        let changed = actor.apply_event(&Event::Ack {
            device_id: DeviceId(1),
            acked_packet_id: PacketId::UpdateLeds.as_raw(),
            status: crate::events::AckStatus::ErrorGeneric,
        });
        assert!(!changed);
        assert!(actor.cache.contains_key(&DeviceId(1)));
        assert_eq!(actor.freshness[&DeviceId(1)], Freshness::Confirmed);

        // Same entry, but the server rejects the *ID* (ErrorInvalidId):
        // the device is gone from this ID, so the whole ID-keyed view
        // goes — and the descriptor is preserved in `retired` under its
        // fingerprint, keyed by the ID it was last seen under.
        let fp = actor.cache[&DeviceId(1)].fingerprint();
        let changed = actor.apply_event(&Event::Ack {
            device_id: DeviceId(1),
            acked_packet_id: PacketId::UpdateLeds.as_raw(),
            status: crate::events::AckStatus::ErrorInvalidId,
        });
        assert!(changed, "invalid-ID eviction must publish a change");
        assert!(!actor.ids.contains(&DeviceId(1)));
        assert!(!actor.cache.contains_key(&DeviceId(1)));
        assert!(!actor.fingerprints.contains_key(&DeviceId(1)));
        assert!(!actor.colors.contains_key(&DeviceId(1)));
        assert!(!actor.freshness.contains_key(&DeviceId(1)));
        assert!(
            actor
                .retired
                .get(&fp)
                .is_some_and(|(id, _)| *id == DeviceId(1)),
            "descriptor should be retired under its fingerprint"
        );

        // Same again, but the rejection is for the UpdateMode packet
        // itself: its Ack must reach the invalid-ID eviction, not be
        // consumed by the mode-patch logic — and the in-flight mode
        // queue must go with the device (a stale entry would be
        // popped by a future UpdateMode Ack after ID reassignment).
        actor.ids = vec![DeviceId(1)];
        actor.cache_controller_data(
            DeviceId(1),
            Arc::new(ControllerData::mock_simple("KB", 2)),
            vec![],
        );
        actor.pending_mode.insert(DeviceId(1), VecDeque::from([1]));
        let changed = actor.apply_event(&Event::Ack {
            device_id: DeviceId(1),
            acked_packet_id: PacketId::UpdateMode.as_raw(),
            status: crate::events::AckStatus::ErrorInvalidId,
        });
        assert!(changed, "invalid-ID eviction must publish a change");
        assert!(!actor.ids.contains(&DeviceId(1)));
        assert!(!actor.cache.contains_key(&DeviceId(1)));
        assert!(!actor.pending_mode.contains_key(&DeviceId(1)));
    }

    /// A real TCP pair with a tiny send buffer: the peer accepts and
    /// never reads, so any write beyond the buffer parks and the write
    /// deadline fires. (std's buffer setter is unstable — socket2 does
    /// the job; this is the dependency's one use.)
    ///
    /// The peer stream is returned so the caller *holds* it for the
    /// whole test — dropping it would close the connection and turn
    /// the parked write into an immediate EPIPE.
    fn wedged_stream() -> (
        tokio::net::tcp::OwnedReadHalf,
        tokio::net::tcp::OwnedWriteHalf,
        std::net::TcpStream,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = std::net::TcpStream::connect(addr).unwrap();
        let sock = socket2::Socket::from(client.try_clone().unwrap());
        sock.set_send_buffer_size(4096).unwrap();
        drop(sock);
        let (server, _addr) = listener.accept().unwrap(); // hold, never read
        client.set_nonblocking(true).unwrap();
        let stream = tokio::net::TcpStream::from_std(client).unwrap();
        let (read, write) = stream.into_split();
        (read, write, server)
    }

    /// Regression: a fired write deadline faults the session — the
    /// kernel may have taken part of the frame, so the old "keep the
    /// offset and retry silently" behaviour broke the "error means
    /// not delivered" contract (a FLASH duplicate hazard). The queued
    /// reply gets the fault and the socket is dropped.
    #[tokio::test]
    async fn write_timeout_faults_session() {
        let (read, write, _server) = wedged_stream();

        let mut actor = test_actor();
        actor.cfg.write_timeout = Duration::from_millis(100);
        actor.read = Some(read);
        actor.write = Some(write);
        let (tx, mut rx) = oneshot::channel();
        actor.out_queue.push_back(PendingFrame {
            bytes: vec![0u8; 256 * 1024], // far beyond the send buffer
            reply: tx,
            coalesce: None,
        });

        // The drain surfaces the *real* fault to its caller, not a
        // generic shutdown — the caller's request fails with the cause.
        match actor.drain_outbound().await {
            Err(Error::Session(SessionFault::WriteTimeout(_))) => {}
            other => panic!("expected a WriteTimeout fault from the drain, got {other:?}"),
        }

        assert!(actor.read.is_none(), "fault must drop the socket");
        assert!(actor.write.is_none());
        match rx.try_recv() {
            Ok(Err(Error::Session(SessionFault::WriteTimeout(_)))) => {}
            other => panic!("expected a WriteTimeout fault on the reply, got {other:?}"),
        }
        assert_eq!(
            actor
                .shared
                .stats
                .faults
                .write_timeout
                .load(Ordering::Relaxed),
            1
        );
    }

    /// Regression: the request path goes through the same bounded
    /// drain as every other frame. A direct socket write there had no
    /// deadline — a wedged TCP stream parked the whole actor forever
    /// (the request never sent *and* the session never faulted). Now
    /// the write deadline fires and the request fails with the fault.
    #[tokio::test]
    async fn request_write_deadline_faults_session() {
        let (read, write, _server) = wedged_stream();

        let mut actor = test_actor();
        actor.cfg.write_timeout = Duration::from_millis(100);
        actor.read = Some(read);
        actor.write = Some(write);

        // Payload far beyond the send buffer *and* the peer's default
        // receive buffer (the peer holds the connection but never
        // reads): the write parks and the deadline fires. Smaller
        // payloads fit in the peer's kernel receive buffer even
        // unread — the write would "succeed" and the test would hang
        // on the reply wait instead.
        let payload = vec![0u8; 256 * 1024];

        let (_cmd_tx, mut cmd_rx) = open_cmd_rx();
        let outcome = tokio::time::timeout(
            Duration::from_secs(2),
            actor.request_on_wire(
                PacketId::RequestControllerData,
                DeviceId(1),
                &payload,
                &mut cmd_rx,
            ),
        )
        .await
        .expect("request parked forever on a wedged socket")
        .expect_err("wedged write must fault, not succeed");
        assert!(
            matches!(outcome, Error::Session(SessionFault::WriteTimeout(_))),
            "expected WriteTimeout, got {outcome:?}"
        );
        assert!(actor.write.is_none(), "fault must drop the socket");
    }

    /// Regression: a write-only command arriving *while a reply is
    /// being awaited* is served immediately — its frame reaches the
    /// wire and the caller's reply resolves — instead of stalling
    /// behind the request deadline. This is what keeps an LED
    /// animation flowing during a slow request: the old actor only
    /// polled the command channel between commands, so a silent
    /// server froze every queued write for the full request timeout.
    #[tokio::test]
    async fn write_command_served_during_request_wait() {
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = TcpStream::connect(addr).await.unwrap();
        let (mut peer, _accepted) = listener.accept().await.unwrap();
        let (read, write) = stream.into_split();

        let mut actor = test_actor();
        actor.ids = vec![DeviceId(1)];
        actor.cache_controller_data(
            DeviceId(1),
            Arc::new(ControllerData::mock_simple("KB", 2)),
            vec![],
        );
        // Short enough that the request definitely times out before
        // the test ends, long enough for the command round below.
        actor.cfg.request_timeout = Duration::from_millis(400);
        actor.read = Some(read);
        actor.write = Some(write);

        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Command>(4);
        let (led_tx, mut led_rx) = oneshot::channel();

        // The peer never replies, so the wait can only end by
        // timeout — everything below must happen inside the wait.
        let req = actor.request_on_wire(
            PacketId::RequestControllerData,
            DeviceId(1),
            &[0x03, 0x00, 0x00, 0x00], // protocol version
            &mut cmd_rx,
        );
        tokio::pin!(req);

        // Send an LED frame 50 ms into the wait.
        let send = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            // UpdateLeds payload: u32 data_size, u16 count, colors.
            let payload: Vec<u8> = vec![
                0x0E, 0x00, 0x00, 0x00, // data_size = 14
                0x02, 0x00, // 2 colors
                0x01, 0x02, 0x03, 0x00, 0x01, 0x02, 0x03, 0x00,
            ];
            cmd_tx
                .send(Command::SetLeds {
                    device: DeviceId(1),
                    payload,
                    reply: led_tx,
                })
                .await
                .unwrap();
        };
        tokio::pin!(send);

        // Collect whatever the peer receives while the wait runs;
        // stop as soon as the UPDATELEDS packet id shows up (or the
        // session dies and the peer sees EOF).
        let mut received = Vec::new();
        let collect = async {
            let mut chunk = [0u8; 512];
            loop {
                let Ok(Ok(n)) =
                    tokio::time::timeout(Duration::from_millis(50), peer.read(&mut chunk)).await
                else {
                    continue;
                };
                if n == 0 {
                    break; // EOF: the timed-out request dropped the socket
                }
                received.extend_from_slice(&chunk[..n]);
                if received.windows(4).any(|w| w == [0x1A, 0x04, 0x00, 0x00]) {
                    break; // UpdateLeds (1050) header seen
                }
            }
        };

        let req_outcome = tokio::join!(req, send, collect).0;

        assert!(
            matches!(
                req_outcome,
                Err(Error::Session(SessionFault::RequestTimeout(_)))
            ),
            "silent peer must time out the request, got {req_outcome:?}"
        );
        assert!(
            received.windows(4).any(|w| w == [0x1A, 0x04, 0x00, 0x00]),
            "the LED frame never reached the wire during the wait: {received:?}"
        );
        // Its caller's reply resolved: the drain ran inside the wait,
        // not after it (the socket is gone by now — nothing else
        // could have flushed the frame).
        assert!(
            matches!(led_rx.try_recv(), Ok(Ok(()))),
            "the LED caller's reply must resolve during the wait"
        );
    }

    /// Regression: a fingerprint lookup issued while a reply is pending
    /// is answered during the wait, not deferred behind it. The query
    /// is pure in-memory state — deferring it would stall the caller
    /// (e.g. a resync polling for a device) for the whole request
    /// timeout while nothing on the wire is gained.
    #[tokio::test]
    async fn fingerprint_query_served_during_request_wait() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = TcpStream::connect(addr).await.unwrap();
        let (_peer, _accepted) = listener.accept().await.unwrap();
        let (read, write) = stream.into_split();

        let mut actor = test_actor();
        actor.ids = vec![DeviceId(1)];
        actor.cache_controller_data(
            DeviceId(1),
            Arc::new(ControllerData::mock_simple("KB", 2)),
            vec![],
        );
        let fp = actor.cache[&DeviceId(1)].fingerprint();
        // Short enough that the request definitely times out before
        // the test ends, long enough for the command round below.
        actor.cfg.request_timeout = Duration::from_millis(400);
        actor.read = Some(read);
        actor.write = Some(write);

        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Command>(4);
        let (fp_tx, fp_rx) = oneshot::channel();

        // The peer never replies, so the wait can only end by timeout;
        // nothing drains `deferred` in this test, so a deferred query
        // would never resolve at all.
        let req = actor.request_on_wire(
            PacketId::RequestControllerData,
            DeviceId(1),
            &[0x03, 0x00, 0x00, 0x00], // protocol version
            &mut cmd_rx,
        );
        tokio::pin!(req);

        // Send the query 50 ms into the wait.
        let send = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cmd_tx
                .send(Command::FindFingerprint { fp, reply: fp_tx })
                .await
                .unwrap();
        };
        tokio::pin!(send);

        let req_outcome = tokio::join!(req, send).0;
        assert!(
            matches!(
                req_outcome,
                Err(Error::Session(SessionFault::RequestTimeout(_)))
            ),
            "silent peer must time out the request, got {req_outcome:?}"
        );

        let ids = tokio::time::timeout(Duration::from_secs(1), fp_rx)
            .await
            .expect(
                "the fingerprint query was never served — it must not be \
                 deferred behind a pending reply",
            )
            .expect("actor dropped the query sender");
        assert_eq!(ids, vec![DeviceId(1)]);
    }

    /// Regression: latest-wins LED coalescing resolves the evicted
    /// caller's reply. Dropping the oneshot left that caller parked on
    /// a dead channel, which surfaced as a bogus session shutdown.
    #[tokio::test]
    async fn coalesced_led_write_resolves_evicted_caller() {
        let mut actor = test_actor();
        actor.ids = vec![DeviceId(1)];
        actor.cache_controller_data(
            DeviceId(1),
            Arc::new(ControllerData::mock_simple("KB", 2)),
            vec![],
        );

        // UpdateLeds payload: u32 data_size, u16 count, two colors.
        let payload: Vec<u8> = vec![
            0x0E, 0x00, 0x00, 0x00, // data_size = 14
            0x02, 0x00, // 2 colors
            0x01, 0x02, 0x03, 0x00, 0x01, 0x02, 0x03, 0x00,
        ];
        let (tx1, mut rx1) = oneshot::channel();
        let (_cmd_tx, mut cmd_rx) = open_cmd_rx();
        actor
            .handle_command(
                Command::SetLeds {
                    device: DeviceId(1),
                    payload: payload.clone(),
                    reply: tx1,
                },
                &mut cmd_rx,
            )
            .await;
        // Second write for the same device before any drain: the first
        // frame is superseded (latest-wins).
        let (tx2, mut rx2) = oneshot::channel();
        actor
            .handle_command(
                Command::SetLeds {
                    device: DeviceId(1),
                    payload,
                    reply: tx2,
                },
                &mut cmd_rx,
            )
            .await;

        assert!(
            matches!(rx1.try_recv(), Ok(Ok(()))),
            "the evicted caller must resolve, not hang on a dropped sender"
        );
        assert_eq!(
            actor.shared.stats.frames_coalesced.load(Ordering::Relaxed),
            1
        );
        // The newer frame is the one queued; its reply still waits
        // for the drain.
        assert!(actor
            .out_queue
            .iter()
            .any(|f| f.coalesce == Some((DeviceId(1), LedSlot::All))));
        assert!(matches!(
            rx2.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }

    /// A mock with two zones (1 + 3 of 4 LEDs): `mock_simple` only ever
    /// builds a single-zone controller, and the zone-ordering test
    /// needs a second, distinct zone index.
    fn mock_two_zones() -> ControllerData {
        let mut data = ControllerData::mock_simple("KB", 4);
        let template = data.zones.remove(0);
        data.zones = vec![1u32, 3]
            .into_iter()
            .map(|count| ZoneData {
                leds_min: count,
                leds_max: count,
                leds_count: count,
                ..template.clone()
            })
            .collect();
        data
    }

    /// `UpdateZoneLeds` payload: u32 data_size, u32 zone_idx, u16
    /// num_colors, colors (4 bytes each). The actor does not parse it —
    /// validation runs on the command's `zone_idx`/`color_count` fields —
    /// but the bytes stay realistic for byte-level assertions.
    fn zone_payload(zone: u32, colors: &[u8]) -> Vec<u8> {
        let mut v = Vec::with_capacity(10 + colors.len());
        v.extend_from_slice(&((10 + colors.len()) as u32).to_le_bytes());
        v.extend_from_slice(&zone.to_le_bytes());
        v.extend_from_slice(&((colors.len() / 4) as u16).to_le_bytes());
        v.extend_from_slice(colors);
        v
    }

    /// Zone writes coalesce *per zone*: a second frame for the same
    /// zone replaces the queued one in place (the evicted caller
    /// resolves `Ok`), while an out-of-range zone is refused by the
    /// actor's validation backstop and never reaches the queue.
    #[tokio::test]
    async fn zone_writes_coalesce_per_zone() {
        let mut actor = test_actor();
        actor.ids = vec![DeviceId(1)];
        actor.cache_controller_data(
            DeviceId(1),
            Arc::new(ControllerData::mock_simple("KB", 2)),
            vec![],
        );
        let (_cmd_tx, mut cmd_rx) = open_cmd_rx();
        let colors = [0x01u8, 0x02, 0x03, 0x00, 0x04, 0x05, 0x06, 0x00];

        let (tx1, mut rx1) = oneshot::channel();
        actor
            .handle_command(
                Command::SetZoneLeds {
                    device: DeviceId(1),
                    zone_idx: 0,
                    color_count: 2,
                    payload: zone_payload(0, &colors),
                    reply: tx1,
                },
                &mut cmd_rx,
            )
            .await;
        // Same zone again before any drain: the first frame is
        // superseded in place (latest-wins).
        let (tx2, mut rx2) = oneshot::channel();
        let newer = zone_payload(0, &[0x0A, 0x0B, 0x0C, 0x00, 0x0D, 0x0E, 0x0F, 0x00]);
        actor
            .handle_command(
                Command::SetZoneLeds {
                    device: DeviceId(1),
                    zone_idx: 0,
                    color_count: 2,
                    payload: newer.clone(),
                    reply: tx2,
                },
                &mut cmd_rx,
            )
            .await;

        assert!(
            matches!(rx1.try_recv(), Ok(Ok(()))),
            "the evicted zone caller must resolve"
        );
        assert_eq!(
            actor.shared.stats.frames_coalesced.load(Ordering::Relaxed),
            1
        );
        assert_eq!(actor.out_queue.len(), 1, "same-zone frames coalesce");
        // The queued frame carries the *newer* payload.
        assert!(actor.out_queue[0]
            .bytes
            .windows(newer.len())
            .any(|w| w == &newer[..]));
        assert!(matches!(
            rx2.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));

        // The actor re-validates: a zone the device does not have is
        // refused and leaves the queue untouched.
        let (tx3, mut rx3) = oneshot::channel();
        actor
            .handle_command(
                Command::SetZoneLeds {
                    device: DeviceId(1),
                    zone_idx: 99,
                    color_count: 2,
                    payload: zone_payload(99, &colors),
                    reply: tx3,
                },
                &mut cmd_rx,
            )
            .await;
        assert!(matches!(
            rx3.try_recv(),
            Ok(Err(Error::Validation(ValidationError::ZoneIndex {
                idx: 99,
                count: 1
            })))
        ));
        assert_eq!(actor.out_queue.len(), 1);
        assert_eq!(
            actor.shared.stats.frames_coalesced.load(Ordering::Relaxed),
            1
        );
    }

    /// Frames for *different* targets keep their call order: zone,
    /// full-device, and second-zone writes queue side by side, and a
    /// late same-zone rewrite replaces its frame **in place** — its
    /// position among the other frames survives (a full-device write
    /// issued after a zone write must still win their overlap).
    #[tokio::test]
    async fn led_frames_keep_call_order_across_targets() {
        let mut actor = test_actor();
        actor.ids = vec![DeviceId(1)];
        actor.cache_controller_data(DeviceId(1), Arc::new(mock_two_zones()), vec![]);
        let (_cmd_tx, mut cmd_rx) = open_cmd_rx();

        // Zone 0 (1 LED), then the whole device (4 LEDs), then zone 1.
        let (tx0, _rx0) = oneshot::channel();
        actor
            .handle_command(
                Command::SetZoneLeds {
                    device: DeviceId(1),
                    zone_idx: 0,
                    color_count: 1,
                    payload: zone_payload(0, &[0x01, 0x02, 0x03, 0x00]),
                    reply: tx0,
                },
                &mut cmd_rx,
            )
            .await;
        // Full-device write: u32 data_size, u16 count, 4 colors.
        let mut all_payload = vec![0x16, 0x00, 0x00, 0x00, 0x04, 0x00];
        for i in 0..4u32 {
            all_payload.extend_from_slice(&[i as u8, 0x80, 0xFF, 0x00]);
        }
        let (txall, _rxall) = oneshot::channel();
        actor
            .handle_command(
                Command::SetLeds {
                    device: DeviceId(1),
                    payload: all_payload,
                    reply: txall,
                },
                &mut cmd_rx,
            )
            .await;
        let (tx1, _rx1) = oneshot::channel();
        actor
            .handle_command(
                Command::SetZoneLeds {
                    device: DeviceId(1),
                    zone_idx: 1,
                    color_count: 3,
                    payload: zone_payload(
                        1,
                        &[
                            0x01, 0x02, 0x03, 0x00, 0x04, 0x05, 0x06, 0x00, 0x07, 0x08, 0x09, 0x00,
                        ],
                    ),
                    reply: tx1,
                },
                &mut cmd_rx,
            )
            .await;
        assert_eq!(
            actor
                .out_queue
                .iter()
                .map(|f| f.coalesce)
                .collect::<Vec<_>>(),
            vec![
                Some((DeviceId(1), LedSlot::Zone(0))),
                Some((DeviceId(1), LedSlot::All)),
                Some((DeviceId(1), LedSlot::Zone(1))),
            ]
        );

        // A late rewrite of zone 0 replaces its frame *in place* —
        // position 0, ahead of the full-device frame.
        let (tx0b, _rx0b) = oneshot::channel();
        let newer = zone_payload(0, &[0xAA, 0xBB, 0xCC, 0x00]);
        actor
            .handle_command(
                Command::SetZoneLeds {
                    device: DeviceId(1),
                    zone_idx: 0,
                    color_count: 1,
                    payload: newer.clone(),
                    reply: tx0b,
                },
                &mut cmd_rx,
            )
            .await;
        assert_eq!(
            actor
                .out_queue
                .iter()
                .map(|f| f.coalesce)
                .collect::<Vec<_>>(),
            vec![
                Some((DeviceId(1), LedSlot::Zone(0))),
                Some((DeviceId(1), LedSlot::All)),
                Some((DeviceId(1), LedSlot::Zone(1))),
            ],
            "the replacement must keep the original position"
        );
        assert_eq!(
            actor.shared.stats.frames_coalesced.load(Ordering::Relaxed),
            1
        );

        // The drain preserves the queue order on the wire.
        assert!(actor.serialize_pending());
        assert_eq!(actor.out_queue.len(), 0);
        let packet_at =
            |off: usize| u32::from_le_bytes(actor.out_buf[off + 8..off + 12].try_into().unwrap());
        assert_eq!(packet_at(0), 1051); // UpdateZoneLeds (the newer zone-0 payload)
        assert!(actor.out_buf[16..].starts_with(&newer[..]));
        assert_eq!(packet_at(30), 1050); // UpdateLeds
        assert_eq!(packet_at(68), 1051); // UpdateZoneLeds (zone 1)
    }

    /// Single-LED frames coalesce per LED index; the actor's
    /// validation backstop refuses an out-of-range index without
    /// touching the queue.
    #[tokio::test]
    async fn single_led_frames_coalesce_per_led() {
        let mut actor = test_actor();
        actor.ids = vec![DeviceId(1)];
        actor.cache_controller_data(
            DeviceId(1),
            Arc::new(ControllerData::mock_simple("KB", 2)),
            vec![],
        );
        let (_cmd_tx, mut cmd_rx) = open_cmd_rx();

        let led_payload = |idx: u32, color: u32| -> Vec<u8> {
            let mut v = Vec::with_capacity(8);
            v.extend_from_slice(&idx.to_le_bytes());
            v.extend_from_slice(&color.to_le_bytes());
            v
        };

        let (tx1, mut rx1) = oneshot::channel();
        actor
            .handle_command(
                Command::SetSingleLed {
                    device: DeviceId(1),
                    led_idx: 0,
                    payload: led_payload(0, 0x00FF0000),
                    reply: tx1,
                },
                &mut cmd_rx,
            )
            .await;
        // Same LED again: superseded in place.
        let (tx2, mut rx2) = oneshot::channel();
        actor
            .handle_command(
                Command::SetSingleLed {
                    device: DeviceId(1),
                    led_idx: 0,
                    payload: led_payload(0, 0x0000FF00),
                    reply: tx2,
                },
                &mut cmd_rx,
            )
            .await;
        assert!(matches!(rx1.try_recv(), Ok(Ok(()))));
        assert_eq!(
            actor.shared.stats.frames_coalesced.load(Ordering::Relaxed),
            1
        );
        // A different LED is a different target: both frames stay.
        let (tx3, _rx3) = oneshot::channel();
        actor
            .handle_command(
                Command::SetSingleLed {
                    device: DeviceId(1),
                    led_idx: 1,
                    payload: led_payload(1, 0x000000FF),
                    reply: tx3,
                },
                &mut cmd_rx,
            )
            .await;
        assert_eq!(actor.out_queue.len(), 2);
        assert_eq!(
            actor
                .out_queue
                .iter()
                .map(|f| f.coalesce)
                .collect::<Vec<_>>(),
            vec![
                Some((DeviceId(1), LedSlot::Led(0))),
                Some((DeviceId(1), LedSlot::Led(1))),
            ]
        );

        // Out-of-range index: refused, queue untouched.
        let (tx4, mut rx4) = oneshot::channel();
        actor
            .handle_command(
                Command::SetSingleLed {
                    device: DeviceId(1),
                    led_idx: 7,
                    payload: led_payload(7, 0),
                    reply: tx4,
                },
                &mut cmd_rx,
            )
            .await;
        assert!(matches!(
            rx4.try_recv(),
            Ok(Err(Error::Validation(ValidationError::LedIndex {
                idx: 7,
                count: 2
            })))
        ));
        assert_eq!(actor.out_queue.len(), 2);
        assert!(matches!(
            rx2.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }

    /// Regression: server pushes that arrive *during* the handshake
    /// are replayed through the event path instead of being dropped
    /// forever. Observable via the auto-ACK: the server pushes
    /// ProfileAboutToLoad mid-negotiation; the old code skipped the
    /// frame and no ACK would ever arrive.
    #[tokio::test]
    async fn handshake_pushes_are_replayed() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();

            // Push ProfileAboutToLoad immediately — before answering
            // the protocol request.
            let header = Header::new(PacketId::ProfileAboutToLoad, DeviceId(0), 0);
            stream.write_all(&header.serialize()).await.unwrap();

            // Complete the handshake: answer the protocol request,
            // then wait for SetClientFlags and send the server flags.
            loop {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                match header.packet_id {
                    PacketId::RequestProtocolVersion => {
                        let mut w = ByteWriter::new();
                        w.write_u32(handshake::PROTOCOL_VERSION);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::RequestProtocolVersion,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                    }
                    PacketId::SetClientFlags => {
                        let mut w = ByteWriter::new();
                        w.write_u32(0);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::SetServerFlags,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                        break;
                    }
                    _ => {}
                }
            }

            // Wait (bounded) for the replayed auto-ACK, answering the
            // controller-count request on the way. With the unified
            // outbound queue the replayed ACK is written *before* the
            // count request (FIFO: the replay queued it during
            // connect), so keep reading until both have arrived and
            // assert the order at the end.
            let got = tokio::time::timeout(Duration::from_secs(2), async {
                let mut order: Vec<PacketId> = Vec::new();
                let mut ack = None;
                let mut saw_count = false;
                while ack.is_none() || !saw_count {
                    let (header, body) =
                        crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                            .await
                            .unwrap();
                    order.push(header.packet_id);
                    if header.packet_id == PacketId::RequestControllerCount {
                        saw_count = true;
                        let payload = [0u8; 4]; // empty list
                        let h = Header::new(PacketId::RequestControllerCount, header.device_id, 4);
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                    }
                    if header.packet_id == PacketId::Ack {
                        ack = Some((header, body));
                    }
                }
                (order, ack.unwrap())
            })
            .await;
            assert!(got.is_ok(), "auto-ACK for the replayed push never arrived");

            let (order, (header, body)) = got.unwrap();
            assert_eq!(header.device_id, DeviceId(0));
            // Payload: acked 159 (ProfileAboutToLoad) + status ok.
            assert_eq!(body, vec![0x9F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
            // The replayed ACK must precede the refresh request on the
            // wire: the server blocks on the ACK before processing
            // requests, so an ACK that lands after them can deadlock
            // the session.
            let ack_pos = order
                .iter()
                .position(|p| *p == PacketId::Ack)
                .expect("no Ack in the stream");
            let count_pos = order
                .iter()
                .position(|p| *p == PacketId::RequestControllerCount)
                .expect("no controller-count request in the stream");
            assert!(
                ack_pos < count_pos,
                "auto-ACK must be written before the refresh request, got {order:?}"
            );
        });

        let cfg = SessionConfig {
            addr: addr.into(),
            ..Default::default()
        };
        let _client = Client::connect_with(cfg).await.unwrap();

        // The server task carries the assertions; awaiting it fails
        // the test on a panic.
        server.await.unwrap();
    }

    /// Regression: the handshake reads under the *configured* frame
    /// limit, not just the wire limit. A hostile server claiming a
    /// 1 MiB payload (far below the 4 MiB wire limit, far above the
    /// configured 4 KiB) must fail the connection before any payload
    /// buffer is allocated — previously the negotiation frames slipped
    /// past the configured bound.
    #[tokio::test]
    async fn handshake_respects_configured_frame_limit() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            // Claim a huge payload right after accept — before the
            // client's protocol-version request is even written.
            let header = Header::new(PacketId::GetSettings, DeviceId(0), 1 << 20);
            stream.write_all(&header.serialize()).await.unwrap();
            // Hold the socket open until the client gives up.
            let _ = tokio::time::sleep(Duration::from_secs(30)).await;
        });

        let cfg = SessionConfig::new(addr).with_max_frame_size(4096);
        let err = Client::connect_with(cfg).await.unwrap_err();
        // 1 << 20, spelled out: shift operators are not patterns.
        assert!(matches!(
            err,
            Error::Session(SessionFault::OversizedFrame {
                size: 1048576,
                max: 4096
            })
        ));
        server.abort();
    }

    /// Regression: an auto-ACK for a push that arrives
    /// *while a request is in flight* must be flushed during the wait —
    /// the old code wrote it inline in the read loop (`write_all`),
    /// an unbounded block when the kernel send buffer is full (the
    /// request deadline does not apply to it). The ACK now goes
    /// through the bounded outbound drain, and the request still
    /// completes.
    #[tokio::test]
    async fn auto_ack_flushed_during_inflight_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();

            // Handshake: answer the protocol request, then the client
            // flags (same shape as the replay test above).
            loop {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                match header.packet_id {
                    PacketId::RequestProtocolVersion => {
                        let mut w = ByteWriter::new();
                        w.write_u32(handshake::PROTOCOL_VERSION);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::RequestProtocolVersion,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                    }
                    PacketId::SetClientFlags => {
                        let mut w = ByteWriter::new();
                        w.write_u32(0);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::SetServerFlags,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                        break;
                    }
                    _ => {}
                }
            }

            // The initial sync (connect_and_sync) sends
            // RequestControllerCount; answer it with an empty list,
            // then wait for the test's RequestControllerData. The
            // request is sent only once its command is being handled,
            // so the push below is guaranteed to land *during* the
            // request wait.
            let header = loop {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                if header.packet_id == PacketId::RequestControllerCount {
                    let payload = [0u8; 4]; // empty list
                    let h = Header::new(PacketId::RequestControllerCount, header.device_id, 4);
                    stream.write_all(&h.serialize()).await.unwrap();
                    stream.write_all(&payload).await.unwrap();
                    continue;
                }
                break header;
            };
            assert_eq!(header.packet_id, PacketId::RequestControllerData);
            let h = Header::new(PacketId::ProfileAboutToLoad, DeviceId(0), 0);
            stream.write_all(&h.serialize()).await.unwrap();

            // Answer with a minimal descriptor.
            let data = ControllerData::mock_simple("Bench", 0);
            let mut w = ByteWriter::new();
            data.serialize(&[], &mut w).unwrap();
            let payload = w.into_bytes();
            let h = Header::new(
                PacketId::RequestControllerData,
                header.device_id,
                payload.len() as u32,
            );
            stream.write_all(&h.serialize()).await.unwrap();
            stream.write_all(&payload).await.unwrap();

            // The auto-ACK must arrive within the bounded window —
            // no deadlock behind the in-flight request.
            let got = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let (header, body) =
                        crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                            .await
                            .unwrap();
                    if header.packet_id == PacketId::Ack {
                        return (header, body);
                    }
                }
            })
            .await;
            assert!(got.is_ok(), "auto-ACK for the in-flight push never arrived");

            let (header, body) = got.unwrap();
            assert_eq!(header.device_id, DeviceId(0));
            // Payload: acked 159 (ProfileAboutToLoad) + status ok.
            assert_eq!(body, vec![0x9F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        });

        let client = Client::connect_with(SessionConfig {
            addr: addr.into(),
            request_timeout: Duration::from_secs(2),
            ..Default::default()
        })
        .await
        .unwrap();

        let result = client.controller_data(DeviceId(1)).await;
        assert!(
            result.is_ok(),
            "request must complete despite the interleaved push: {result:?}"
        );

        // The server task carries the assertions; awaiting it fails
        // the test on a panic.
        server.await.unwrap();
    }

    /// Stray-Ack cross-match regression (found via a flaky
    /// `live_settings_manager_roundtrip`): the server answers every
    /// v6 request with `[reply][Ack]`, the completion Ack going out
    /// right after the data frame. When the next request of the *same*
    /// (packet_id, device) kind is sent before that Ack is consumed,
    /// the header alone cannot tell the stale Ack from the new
    /// request's own — a wait that resolves on any same-pair Ack would
    /// read the stale one as "the data never arrived"
    /// (`EmptyAckForDataRequest`). The reply wait therefore keeps
    /// reading after its data frame arrives (bounded by
    /// `ACK_ENVELOPE`) and consumes the completion Ack *inside* the
    /// wait, so the stream is clean for the next request.
    ///
    /// The server below delays each completion Ack by 50 ms so it is
    /// *still in flight* when the next identical request would be
    /// processed — exactly the live failure window (a loaded server
    /// leaves the Ack inbound for microseconds-to-milliseconds; the
    /// delay makes the window deterministic). Without the envelope,
    /// round N's wait reads round N-1's stale Ack first and resolves
    /// with an error; with it, the Ack is consumed inside round N-1's
    /// own wait before it resolves.
    #[tokio::test]
    async fn back_to_back_identical_requests_do_not_cross_match_acks() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        const ROUNDS: usize = 5;

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();

            // Handshake: answer the protocol request, then the client
            // flags (same shape as the replay test above).
            loop {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                match header.packet_id {
                    PacketId::RequestProtocolVersion => {
                        let mut w = ByteWriter::new();
                        w.write_u32(handshake::PROTOCOL_VERSION);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::RequestProtocolVersion,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                    }
                    PacketId::SetClientFlags => {
                        let mut w = ByteWriter::new();
                        w.write_u32(0);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::SetServerFlags,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                        break;
                    }
                    _ => {}
                }
            }

            // Serve exactly ROUNDS schema requests with the real
            // server's reply shape: data frame immediately, then the
            // completion Ack *50 ms later* (the regression window).
            // The initial sync's RequestControllerCount is answered
            // inline (it is not one of the rounds).
            let mut served = 0;
            while served < ROUNDS {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                if header.packet_id == PacketId::RequestControllerCount {
                    let payload = [0u8; 4]; // empty list
                    let h = Header::new(PacketId::RequestControllerCount, header.device_id, 4);
                    stream.write_all(&h.serialize()).await.unwrap();
                    stream.write_all(&payload).await.unwrap();
                    continue;
                }
                assert_eq!(
                    header.packet_id,
                    PacketId::GetSettingsSchema,
                    "round {served}: expected a schema request, got {:?}",
                    header.packet_id
                );

                // Data frame: null-terminated JSON (what
                // get_settings_schema parses).
                let reply = format!("{{\"round\":{served}}}").into_bytes();
                let h = Header::new(
                    PacketId::GetSettingsSchema,
                    header.device_id,
                    reply.len() as u32 + 1,
                );
                stream.write_all(&h.serialize()).await.unwrap();
                stream.write_all(&reply).await.unwrap();
                stream.write_all(&[0u8]).await.unwrap();

                // The Ack is still in flight when the client issues
                // the next identical request — the regression window.
                tokio::time::sleep(Duration::from_millis(50)).await;

                // Completion Ack: acked_pkt_id + status, 8 bytes —
                // exactly what the real server's SendAck writes.
                let mut w = ByteWriter::new();
                w.write_u32(PacketId::GetSettingsSchema.as_raw());
                w.write_u32(0); // status ok
                let ack = w.into_bytes();
                let h = Header::new(PacketId::Ack, header.device_id, ack.len() as u32);
                stream.write_all(&h.serialize()).await.unwrap();
                stream.write_all(&ack).await.unwrap();

                served += 1;
            }
        });

        let client = Client::connect_with(SessionConfig {
            addr: addr.into(),
            request_timeout: Duration::from_secs(2),
            ..Default::default()
        })
        .await
        .unwrap();

        // Back to back: round N's wait must survive round N-1's
        // still-in-flight Ack (5 rounds × 50 ms ≈ 250 ms total).
        for round in 0..ROUNDS {
            let schema = client
                .get_settings_schema(&format!("S{round}"))
                .await
                .unwrap_or_else(|e| {
                    panic!("round {round}: {e} — stray Ack cross-matched (regression)")
                });
            assert_eq!(schema, format!("{{\"round\":{round}}}"));
        }

        // The server task carries the round assertions; awaiting it
        // fails the test on a panic.
        server.await.unwrap();
    }

    /// Batch-path companion of the reply envelope: a *non-conforming*
    /// peer withholds the completion Acks past the envelope window —
    /// they only arrive once the next batch's requests are on the wire.
    /// The window expires, the batch resolves, and the late Acks then
    /// land during the next same-kind batch, where the header cannot
    /// tell them from that batch's own rejections. The trade is
    /// deliberate and partial-commit: the affected devices are reported
    /// in [`DeviceChanges::failed`](crate::DeviceChanges::failed)
    /// ("acknowledged with OK but sent no data"), they keep their
    /// previous (stale) descriptors, and the session stays healthy. A
    /// conforming server — OpenRGB sends `[data][Ack]` back-to-back
    /// from one thread — never hits this.
    #[tokio::test]
    async fn withheld_acks_past_envelope_window_report_device_failure() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();

            // Handshake (same shape as the replay test above).
            loop {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                match header.packet_id {
                    PacketId::RequestProtocolVersion => {
                        let mut w = ByteWriter::new();
                        w.write_u32(handshake::PROTOCOL_VERSION);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::RequestProtocolVersion,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                    }
                    PacketId::SetClientFlags => {
                        let mut w = ByteWriter::new();
                        w.write_u32(0);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::SetServerFlags,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                        break;
                    }
                    _ => {}
                }
            }

            async fn reply_descriptor(
                stream: &mut tokio::net::TcpStream,
                dev: DeviceId,
                name: &str,
            ) {
                let data = ControllerData::mock_simple(name, 0);
                let mut w = ByteWriter::new();
                data.serialize(&[], &mut w).unwrap();
                let payload = w.into_bytes();
                let h = Header::new(PacketId::RequestControllerData, dev, payload.len() as u32);
                stream.write_all(&h.serialize()).await.unwrap();
                stream.write_all(&payload).await.unwrap();
            }
            async fn send_ack(stream: &mut tokio::net::TcpStream, dev: DeviceId) {
                let mut w = ByteWriter::new();
                w.write_u32(PacketId::RequestControllerData.as_raw());
                w.write_u32(0); // status ok
                let ack = w.into_bytes();
                let h = Header::new(PacketId::Ack, dev, ack.len() as u32);
                stream.write_all(&h.serialize()).await.unwrap();
                stream.write_all(&ack).await.unwrap();
            }

            // ── Round 0: initial sync ─────────────────────────────
            let (header, _body) = crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                .await
                .unwrap();
            assert_eq!(header.packet_id, PacketId::RequestControllerCount);
            let list = ControllerList {
                device_ids: vec![DeviceId(1), DeviceId(2)],
            };
            let mut w = ByteWriter::new();
            list.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let h = Header::new(
                PacketId::RequestControllerCount,
                header.device_id,
                payload.len() as u32,
            );
            stream.write_all(&h.serialize()).await.unwrap();
            stream.write_all(&payload).await.unwrap();

            // The initial batch: both data replies go out, the
            // completion Acks are *held* — they must still be inbound
            // when the resync batch runs (the non-conforming part).
            let mut initial: Vec<DeviceId> = Vec::new();
            while initial.len() < 2 {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                assert_eq!(header.packet_id, PacketId::RequestControllerData);
                initial.push(header.device_id);
            }
            for dev in &initial {
                reply_descriptor(&mut stream, *dev, &format!("Dev{}", dev.raw())).await;
            }

            // ── Round 1: resync ───────────────────────────────────
            let (header, _body) = crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                .await
                .unwrap();
            assert_eq!(header.packet_id, PacketId::RequestControllerCount);
            let mut w = ByteWriter::new();
            list.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let h = Header::new(
                PacketId::RequestControllerCount,
                header.device_id,
                payload.len() as u32,
            );
            stream.write_all(&h.serialize()).await.unwrap();
            stream.write_all(&payload).await.unwrap();

            let mut resync: Vec<DeviceId> = Vec::new();
            while resync.len() < 2 {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                assert_eq!(header.packet_id, PacketId::RequestControllerData);
                resync.push(header.device_id);
            }
            // The held Acks land *now* — while the resync batch is
            // awaiting its (not yet sent) data replies. They arrive
            // after the initial sync's envelope window has expired,
            // so the resync batch reads them as its own rejections.
            for dev in &resync {
                send_ack(&mut stream, *dev).await;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            for dev in &resync {
                // A *different* name than round 0: if these replies
                // were (wrongly) cached, the cached fingerprints
                // would change and the resync diff would not report
                // the devices as unchanged.
                reply_descriptor(&mut stream, *dev, &format!("New{}", dev.raw())).await;
            }
        });

        let client = Client::connect_with(SessionConfig {
            addr: addr.into(),
            request_timeout: Duration::from_secs(2),
            ..Default::default()
        })
        .await
        .expect("initial sync must complete");

        let changes = client
            .resync()
            .await
            .expect("a non-conforming peer must not fail the whole resync");
        assert!(changes.added.is_empty(), "added: {:?}", changes.added);
        assert!(changes.removed.is_empty(), "removed: {:?}", changes.removed);
        assert!(
            changes.id_changed.is_empty(),
            "id_changed: {:?}",
            changes.id_changed
        );
        // Both devices keep their previous descriptors (the late "New"
        // replies are not cached), so the diff sees them as unchanged.
        assert_eq!(changes.unchanged.len(), 2);
        // …and the misattributed Acks surface as per-device failures.
        let mut failed_ids: Vec<DeviceId> = changes.failed.iter().map(|f| f.device).collect();
        failed_ids.sort();
        assert_eq!(failed_ids, vec![DeviceId(1), DeviceId(2)]);
        for f in &changes.failed {
            assert!(
                f.message.contains("no data"),
                "unexpected failure message: {}",
                f.message
            );
        }

        // The server task carries the round assertions; awaiting it
        // fails the test on a panic.
        server.await.unwrap();
    }

    /// Regression: descriptor fetches must be
    /// *pipelined* — every `RequestControllerData` of a batch has to
    /// arrive before the first reply goes out. This server withholds
    /// each batch's answers until it has seen all three requests; the
    /// old sequential code deadlocks against it (request 2 is only
    /// sent after reply 1), so a regression fails fast via the
    /// request timeout instead of passing.
    #[tokio::test]
    async fn resync_pipelines_descriptor_requests() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();

            // Handshake: answer the protocol request, then the client
            // flags (same shape as the replay test above).
            loop {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                match header.packet_id {
                    PacketId::RequestProtocolVersion => {
                        let mut w = ByteWriter::new();
                        w.write_u32(handshake::PROTOCOL_VERSION);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::RequestProtocolVersion,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                    }
                    PacketId::SetClientFlags => {
                        let mut w = ByteWriter::new();
                        w.write_u32(0);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::SetServerFlags,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                        break;
                    }
                    _ => {}
                }
            }

            // Two batches of three descriptor requests (initial sync
            // + resync), each answered only once *all three* have
            // arrived — pipelining made observable.
            let mut batch: Vec<DeviceId> = Vec::new();
            let mut rounds = 0;
            while rounds < 2 {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                match header.packet_id {
                    PacketId::RequestControllerCount => {
                        let list = ControllerList {
                            device_ids: vec![DeviceId(1), DeviceId(2), DeviceId(3)],
                        };
                        let mut w = ByteWriter::new();
                        list.serialize(&mut w).unwrap();
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::RequestControllerCount,
                            header.device_id,
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                    }
                    PacketId::RequestControllerData => {
                        batch.push(header.device_id);
                        if batch.len() < 3 {
                            continue;
                        }
                        // All three arrived before any answer — now
                        // reply to all of them (header-matched).
                        for dev in batch.drain(..) {
                            let data = ControllerData::mock_simple(&format!("Dev{}", dev.raw()), 0);
                            let mut w = ByteWriter::new();
                            data.serialize(&[], &mut w).unwrap();
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::RequestControllerData,
                                dev,
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                        }
                        rounds += 1;
                    }
                    other => panic!("unexpected packet {other:?}"),
                }
            }
        });

        let client = Client::connect_with(SessionConfig {
            addr: addr.into(),
            request_timeout: Duration::from_secs(2),
            ..Default::default()
        })
        .await
        .expect("initial sync must pipeline its descriptor batch");

        let changes = client
            .resync()
            .await
            .expect("resync must pipeline its descriptor batch");
        // Nothing changed between the two identical fetch rounds.
        assert!(changes.added.is_empty() && changes.removed.is_empty());
        assert_eq!(changes.unchanged.len(), 3);

        server.await.unwrap();
    }

    /// Batch semantics: a per-device problem (unparseable reply) does
    /// **not** fail the resync — it is reported in `changes.failed`,
    /// the healthy device gets its new descriptor, and the broken one
    /// keeps its previous entry (marked stale).
    #[tokio::test]
    async fn resync_batch_device_error_reports_without_rollback() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();

            // Handshake (same shape as above).
            loop {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                match header.packet_id {
                    PacketId::RequestProtocolVersion => {
                        let mut w = ByteWriter::new();
                        w.write_u32(handshake::PROTOCOL_VERSION);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::RequestProtocolVersion,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                    }
                    PacketId::SetClientFlags => {
                        let mut w = ByteWriter::new();
                        w.write_u32(0);
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::SetServerFlags,
                            DeviceId(0),
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                        break;
                    }
                    _ => {}
                }
            }

            // Round 0 (initial sync): both devices answer validly with
            // the names the test asserts after rollback. Round 1
            // (resync): device 1 valid, device 2 answers garbage.
            let mut round = 0;
            let mut batch: Vec<(DeviceId, Vec<u8>)> = Vec::new();
            while round < 2 {
                let (header, _body) =
                    crate::session::framing::read_frame(&mut stream, MAX_PACKET_SIZE)
                        .await
                        .unwrap();
                match header.packet_id {
                    PacketId::RequestControllerCount => {
                        let list = ControllerList {
                            device_ids: vec![DeviceId(1), DeviceId(2)],
                        };
                        let mut w = ByteWriter::new();
                        list.serialize(&mut w).unwrap();
                        let payload = w.into_bytes();
                        let h = Header::new(
                            PacketId::RequestControllerCount,
                            header.device_id,
                            payload.len() as u32,
                        );
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                    }
                    PacketId::RequestControllerData => {
                        batch.push((header.device_id, Vec::new()));
                        if batch.len() < 2 {
                            continue;
                        }
                        for (dev, _) in batch.drain(..) {
                            let garbage = round == 1 && dev == DeviceId(2);
                            let data = ControllerData::mock_simple(
                                &format!(
                                    "{}{}",
                                    if round == 0 { "Init" } else { "Res" },
                                    dev.raw()
                                ),
                                0,
                            );
                            let mut w = ByteWriter::new();
                            if garbage {
                                // Lies about its size: unparseable.
                                w.write_u32(0xFFFF_FFFF);
                            } else {
                                data.serialize(&[], &mut w).unwrap();
                            }
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::RequestControllerData,
                                dev,
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                        }
                        round += 1;
                    }
                    other => panic!("unexpected packet {other:?}"),
                }
            }
        });

        let client = Client::connect_with(SessionConfig {
            addr: addr.into(),
            request_timeout: Duration::from_secs(2),
            ..Default::default()
        })
        .await
        .unwrap();
        // Initial sync cached both descriptors ("Init1"/"Init2").
        assert_eq!(client.cached_controller(DeviceId(2)).unwrap().name, "Init2");

        // Per-device failure: the resync commits, the failure is
        // reported — it must not roll back or fail the whole resync.
        let changes = client
            .resync()
            .await
            .expect("a per-device failure must not fail the resync");
        assert_eq!(changes.failed.len(), 1, "one bad device: {changes:?}");
        assert_eq!(changes.failed[0].device, DeviceId(2));
        // The failure carries a human-readable cause (the error's
        // Display), not just a bare device id.
        assert!(
            !changes.failed[0].message.is_empty(),
            "failure has no message: {:?}",
            changes.failed[0]
        );

        // The healthy device took the new descriptor; the broken one
        // keeps its previous entry, marked stale so the next
        // layout-dependent op re-fetches it.
        assert_eq!(client.cached_controller(DeviceId(1)).unwrap().name, "Res1");
        let cached = client.cached_controller(DeviceId(2)).unwrap();
        assert_eq!(
            cached.name, "Init2",
            "the failed device keeps its old entry"
        );
        assert_eq!(client.freshness(DeviceId(2)), Some(Freshness::Stale));

        // The session stayed healthy (a per-device problem is not a
        // fault) — just prove the handle is still usable.
        let _ = client.snapshot();

        // The server task carries the round assertions; awaiting it
        // fails the test on a panic.
        server.await.unwrap();
    }

    /// Regression: the command channel is bounded — with capacity
    /// 1 one command fits and the second is rejected (backpressure
    /// instead of unbounded accumulation while the actor is busy).
    #[tokio::test]
    async fn command_channel_is_bounded() {
        let server = MockServer::start().await.unwrap();
        let cfg = SessionConfig {
            addr: server.addr().into(),
            command_capacity: 1,
            ..Default::default()
        };
        let (shared, cmd_tx, _first) = spawn(cfg);
        wait_generation(&shared, 1).await;

        // No await between the two sends: the actor cannot have
        // drained the channel, so the second send must hit the bound.
        let (tx, _rx) = oneshot::channel();
        assert!(cmd_tx.try_send(Command::Rescan { reply: tx }).is_ok());
        let (tx2, _rx2) = oneshot::channel();
        assert!(
            cmd_tx.try_send(Command::Rescan { reply: tx2 }).is_err(),
            "channel must be bounded at command_capacity"
        );

        server.shutdown().await;
    }
}

/// Timeout-budget regressions: a server that stays connected but
/// black-holes one descriptor request must be fenced off by the batch
/// deadlines instead of wedging the actor.
#[cfg(feature = "test-utils")]
mod budget {
    use super::*;
    use crate::protocol::ControllerData;
    use crate::session::Client;
    use crate::test_utils::MockServer;

    /// The stalled descriptor never answers, so only the *total* batch
    /// budget can end the resync — the idle deadline alone would let a
    /// server that keeps the connection "alive" stall the actor
    /// forever.
    #[tokio::test]
    async fn stalled_descriptor_hits_total_batch_budget() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;
        let cfg = SessionConfig {
            addr: server.addr().into(),
            // The idle deadline is huge: only the total budget can end
            // this resync while the connection stays up.
            request_timeout: Duration::from_secs(60),
            batch_timeout: Duration::from_secs(1),
            auto_reconnect: false,
            ..Default::default()
        };
        let client = Client::connect_with(cfg).await.unwrap();

        // Black-hole one device's descriptor: its request never gets
        // an answer, the others answer promptly.
        let ids = client.device_ids();
        server.state().stall_descriptor(ids[0]).await;

        let started = std::time::Instant::now();
        let result = client.resync().await;
        let elapsed = started.elapsed();
        match result {
            Err(Error::Session(SessionFault::RequestTimeout(d))) => {
                assert_eq!(d, Duration::from_secs(1));
            }
            other => panic!("expected the total batch budget to fault, got {other:?}"),
        }
        // The total budget (1s) ended it — not the idle one (60s).
        assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");
    }

    /// Mirror image: with the total budget out of the way, the *idle*
    /// deadline fences off the stalled request.
    #[tokio::test]
    async fn stalled_descriptor_hits_idle_deadline() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;
        let cfg = SessionConfig {
            addr: server.addr().into(),
            request_timeout: Duration::from_millis(300),
            batch_timeout: Duration::from_secs(60), // must not fire first
            auto_reconnect: false,
            ..Default::default()
        };
        let client = Client::connect_with(cfg).await.unwrap();
        let ids = client.device_ids();
        server.state().stall_descriptor(ids[0]).await;

        match client.resync().await {
            Err(Error::Session(SessionFault::RequestTimeout(d))) => {
                assert_eq!(d, Duration::from_millis(300));
            }
            other => panic!("expected the idle deadline to fault, got {other:?}"),
        }
    }
}
