//! Test utilities: mock OpenRGB server for unit/integration tests.
//!
//! Gated behind the `test-utils` feature — not compiled in normal builds.
//!
//! # Usage
//!
//! ```ignore
//! use openrgb_session::{DeviceId, Client, ControllerData, SessionConfig};
//! use openrgb_session::test_utils::MockServer;
//!
//! let server = MockServer::start().await?;
//! server.state().add_device(DeviceId(1), ControllerData::mock_simple("Keyboard", 10)).await;
//!
//! let mut cfg = SessionConfig::default();
//! cfg.addr = server.addr().into();
//! let client = Client::connect_with(cfg).await?;
//! assert_eq!(client.device_ids().as_ref(), &[DeviceId(1)]);
//!
//! // Inject an event, verify client sees it:
//! server.emit_device_list_updated().await?;
//! let ev = client.event_stream().next().await?;
//!
//! server.shutdown().await;
//! ```

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::consts::server_flag;
use crate::events::signal_reason;
use crate::protocol::packets::{
    parse_null_terminated, serialize_profile_list, ControllerData, ControllerList,
};
use crate::protocol::{
    ByteWriter, Color, ColorMode, DeviceId, Header, LedData, ModeData, PacketId, ZoneData,
    ZoneType, HEADER_SIZE,
};

/// Running mock OpenRGB server for tests.
///
/// Listens on a random local port. Handles one connection at a time
/// (serial accept loop) — supports reconnect tests. State is exposed via
/// [`state()`](Self::state). Events are pushed via [`emit_event`](Self::emit_event).
///
/// # Limitations
///
/// - **Serial accept:** a second client connecting while the first is
///   still connected is not served until the first connection closes —
///   two live clients against one `MockServer` will hang. Start a
///   separate `MockServer` (it picks a random port) for concurrent
///   clients.
/// - **Unbounded received-packet log** — see
///   [`MockState::received`](MockState::received).
pub struct MockServer {
    addr: SocketAddr,
    state: Arc<MockState>,
    current_write: Arc<Mutex<Option<OwnedWriteHalf>>>,
    handle: JoinHandle<()>,
}

impl MockServer {
    /// Start a mock server on a random local port.
    pub async fn start() -> Result<Self, std::io::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let state = Arc::new(MockState::new());
        let current_write = Arc::new(Mutex::new(None));

        let state_clone = state.clone();
        let current_write_clone = current_write.clone();
        let handle = tokio::spawn(async move {
            server_loop(listener, state_clone, current_write_clone).await;
        });

        Ok(Self {
            addr,
            state,
            current_write,
            handle,
        })
    }

    /// The address clients should connect to.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Shared mutable state: devices, received packet log, flags.
    pub fn state(&self) -> &Arc<MockState> {
        &self.state
    }

    /// Push a raw packet to the currently active connection.
    ///
    /// Returns a `NotConnected` I/O error if no client is connected.
    pub async fn emit_event(
        &self,
        packet_id: PacketId,
        device_id: DeviceId,
        payload: &[u8],
    ) -> Result<(), std::io::Error> {
        let mut w = self.current_write.lock().await;
        let Some(w) = w.as_mut() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "no active connection",
            ));
        };
        let header = Header::new(packet_id, device_id, payload.len() as u32);
        w.write_all(&header.serialize()).await?;
        if !payload.is_empty() {
            w.write_all(payload).await?;
        }
        Ok(())
    }

    /// Emit `DeviceListUpdated` (no payload).
    pub async fn emit_device_list_updated(&self) -> Result<(), std::io::Error> {
        self.emit_event(PacketId::DeviceListUpdated, DeviceId(0), &[])
            .await
    }

    /// Emit `SetServerName` with a null-terminated name, like a real
    /// OpenRGB server does on connect.
    pub async fn emit_server_name(&self, name: &str) -> Result<(), std::io::Error> {
        let mut payload = Vec::with_capacity(name.len() + 1);
        payload.extend_from_slice(name.as_bytes());
        payload.push(0);
        self.emit_event(PacketId::SetServerName, DeviceId(0), &payload)
            .await
    }

    /// Emit `SignalUpdate` with `UPDATELEDS` reason and given colors.
    pub async fn emit_signal_update_colors(
        &self,
        device_id: DeviceId,
        colors: &[Color],
    ) -> Result<(), std::io::Error> {
        // Checked cast instead of silent truncation (published
        // downstream under the test-utils feature).
        let count = u16::try_from(colors.len()).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("too many colors: {e}"),
            )
        })?;
        let mut inner = ByteWriter::new();
        inner.write_u16(count);
        inner.write_colors(colors);
        let inner_bytes = inner.into_bytes();

        let size = u32::try_from(8 + inner_bytes.len()).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("packet too large: {e}"),
            )
        })?;
        let mut w = ByteWriter::new();
        w.write_u32(size);
        w.write_u32(signal_reason::UPDATELEDS);
        w.write_bytes(&inner_bytes);

        self.emit_event(PacketId::SignalUpdate, device_id, &w.into_bytes())
            .await
    }

    /// Emit `SignalUpdate` with an arbitrary reason and empty data.
    pub async fn emit_signal_update(
        &self,
        device_id: DeviceId,
        reason: u32,
    ) -> Result<(), std::io::Error> {
        let mut w = ByteWriter::new();
        w.write_u32(8);
        w.write_u32(reason);
        self.emit_event(PacketId::SignalUpdate, device_id, &w.into_bytes())
            .await
    }

    /// Emit `Ack` for a specific packet ID with status code.
    pub async fn emit_ack(
        &self,
        device_id: DeviceId,
        acked_packet_id: u32,
        status: u32,
    ) -> Result<(), std::io::Error> {
        let mut w = ByteWriter::new();
        w.write_u32(acked_packet_id);
        w.write_u32(status);
        self.emit_event(PacketId::Ack, device_id, &w.into_bytes())
            .await
    }

    /// Wait until a client is connected (up to `timeout`).
    pub async fn wait_for_connection(&self, timeout: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            if self.current_write.lock().await.is_some() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        false
    }

    /// Close the current connection; next client `connect()` will open a new one.
    pub async fn disconnect(&self) {
        *self.current_write.lock().await = None;
    }

    /// Stop the accept loop. Does not gracefully close the current connection.
    pub async fn shutdown(self) {
        self.handle.abort();
        let _ = self.handle.await;
    }
}

/// Mutable mock state shared between the server task and the test.
pub struct MockState {
    inner: Mutex<MockStateInner>,
}

struct MockStateInner {
    devices: Vec<(DeviceId, ControllerData)>,
    /// Devices whose descriptor fetches are rejected until released
    /// (see [`MockState::withhold_descriptor`]).
    withhold_descriptors: Vec<DeviceId>,
    /// Devices whose `RequestControllerData` gets *no answer at all*
    /// until released (see [`MockState::stall_descriptor`]).
    stalled_descriptors: Vec<DeviceId>,
    protocol_version: u32,
    server_flags: u32,
    /// Capability flags the last connecting client sent in
    /// `SetClientFlags` (lets tests assert what
    /// `SessionConfig::client_flags` put on the wire).
    client_flags: u32,
    received: Vec<(PacketId, DeviceId, usize)>,
    /// Profiles stored server-side: name → profile JSON (OpenRGB
    /// schema), in insertion order.
    profiles: Vec<(String, serde_json::Value)>,
    /// Name of the currently active profile (empty when none is
    /// loaded).
    active_profile: String,
    /// Settings tree: top-level section key → value.
    settings: serde_json::Map<String, serde_json::Value>,
}

impl MockState {
    fn new() -> Self {
        Self {
            inner: Mutex::new(MockStateInner {
                devices: Vec::new(),
                withhold_descriptors: Vec::new(),
                stalled_descriptors: Vec::new(),
                protocol_version: 6,
                server_flags: server_flag::SUPPORTS_RGBCONTROLLER
                    | server_flag::SUPPORTS_PROFILEMANAGER
                    | server_flag::SUPPORTS_LOGMANAGER
                    | server_flag::SUPPORTS_PLUGINMANAGER
                    | server_flag::SUPPORTS_SETTINGSMANAGER
                    | server_flag::SUPPORTS_DEVICE_INFO
                    | server_flag::LOCAL_CLIENT,
                client_flags: 0,
                received: Vec::new(),
                profiles: Vec::new(),
                active_profile: String::new(),
                settings: serde_json::Map::new(),
            }),
        }
    }

    /// Add a device to the mock server's list.
    pub async fn add_device(&self, id: DeviceId, data: ControllerData) {
        self.inner.lock().await.devices.push((id, data));
    }

    /// Replace the entire device list.
    pub async fn set_devices(&self, devices: Vec<(DeviceId, ControllerData)>) {
        self.inner.lock().await.devices = devices;
    }

    /// Remove a device by ID.
    pub async fn remove_device(&self, id: DeviceId) {
        self.inner.lock().await.devices.retain(|(i, _)| *i != id);
    }

    /// Reject `RequestControllerData` for `id` with an error Ack until
    /// [`release_descriptor`](Self::release_descriptor) is called. The
    /// device still shows up in the controller list — only its
    /// descriptor is unavailable. Simulates a device the client knows
    /// about but has no cached descriptor for (e.g. a fetch that failed
    /// during connect).
    pub async fn withhold_descriptor(&self, id: DeviceId) {
        self.inner.lock().await.withhold_descriptors.push(id);
    }

    /// Undo [`withhold_descriptor`](Self::withhold_descriptor).
    pub async fn release_descriptor(&self, id: DeviceId) {
        self.inner
            .lock()
            .await
            .withhold_descriptors
            .retain(|i| *i != id);
    }

    /// Make `RequestControllerData` for `id` fall into a black hole:
    /// the server stays silent instead of answering (neither data nor
    /// Ack). The device still shows up in the controller list.
    /// Simulates a hung plugin/driver — the client's only escape is a
    /// deadline. Undo with
    /// [`release_stalled_descriptor`](Self::release_stalled_descriptor).
    pub async fn stall_descriptor(&self, id: DeviceId) {
        self.inner.lock().await.stalled_descriptors.push(id);
    }

    /// Undo [`stall_descriptor`](Self::stall_descriptor).
    pub async fn release_stalled_descriptor(&self, id: DeviceId) {
        self.inner
            .lock()
            .await
            .stalled_descriptors
            .retain(|i| *i != id);
    }

    /// Number of devices currently registered.
    pub async fn device_count(&self) -> usize {
        self.inner.lock().await.devices.len()
    }

    /// Log of packets received from the client since last clear:
    /// (packet, device, payload length).
    ///
    /// The log is **unbounded** — every received packet is kept until
    /// [`clear_received`](Self::clear_received). Fine for tests that run
    /// a handful of commands; call `clear_received` periodically in long
    /// or high-throughput loops (e.g. a 60 FPS write benchmark) or the
    /// log — and the lock hold time when cloning it — will grow.
    pub async fn received(&self) -> Vec<(PacketId, DeviceId, usize)> {
        self.inner.lock().await.received.clone()
    }

    /// Clear the received packet log.
    pub async fn clear_received(&self) {
        self.inner.lock().await.received.clear();
    }

    /// Set the protocol version reported in `RequestProtocolVersion` response.
    pub async fn set_protocol_version(&self, version: u32) {
        self.inner.lock().await.protocol_version = version;
    }

    /// Set the flags reported in `SetServerFlags` response.
    pub async fn set_server_flags(&self, flags: u32) {
        self.inner.lock().await.server_flags = flags;
    }

    /// The capability flags the last connecting client sent in
    /// `SetClientFlags`. `0` until a client completes the
    /// handshake.
    pub async fn client_flags(&self) -> u32 {
        self.inner.lock().await.client_flags
    }

    /// Pre-seed a profile: name → profile JSON. The mock stores it
    /// verbatim and serves it back through the load/download handlers;
    /// seeding an existing name replaces its JSON.
    pub async fn add_profile(&self, name: &str, json: serde_json::Value) {
        let mut inner = self.inner.lock().await;
        insert_profile(&mut inner, name, json);
    }

    /// Seed top-level settings sections (merged into the settings
    /// tree) — for tests that pre-populate server state.
    pub async fn seed_settings(&self, json: serde_json::Value) {
        let mut inner = self.inner.lock().await;
        if let Some(obj) = json.as_object() {
            for (key, value) in obj {
                inner.settings.insert(key.clone(), value.clone());
            }
        }
    }

    /// Snapshot of the settings tree (top-level section key → value).
    pub async fn settings(&self) -> serde_json::Value {
        serde_json::Value::Object(self.inner.lock().await.settings.clone())
    }
}

async fn server_loop(
    listener: TcpListener,
    state: Arc<MockState>,
    current_write: Arc<Mutex<Option<OwnedWriteHalf>>>,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            break;
        };
        handle_connection(stream, state.clone(), current_write.clone()).await;
        *current_write.lock().await = None;
    }
}

async fn handle_connection(
    stream: TcpStream,
    state: Arc<MockState>,
    current_write: Arc<Mutex<Option<OwnedWriteHalf>>>,
) {
    let (mut read, write) = stream.into_split();
    *current_write.lock().await = Some(write);

    // A real OpenRGB server announces its name right after the
    // connection (SetServerName, NUL-terminated) — often *before* the
    // client finishes its handshake. Push it here so the mock exercises
    // the production path: the frame lands in the handshake's `skipped`
    // list and must come back through the handshake replay.
    let name = b"MockServer\0";
    let header = Header::new(PacketId::SetServerName, DeviceId(0), name.len() as u32);
    {
        let mut w = current_write.lock().await;
        if let Some(w) = w.as_mut() {
            let _ = w.write_all(&header.serialize()).await;
            let _ = w.write_all(name).await;
        }
    }

    loop {
        match read_packet(&mut read).await {
            Ok((header, payload)) => {
                state.inner.lock().await.received.push((
                    header.packet_id,
                    header.device_id,
                    payload.len(),
                ));

                let responses = handle_packet(&state, &header, &payload).await;
                if responses.is_empty() {
                    continue;
                }
                let mut w = current_write.lock().await;
                let Some(w) = w.as_mut() else { break };
                let mut closed = false;
                for (resp_id, resp_dev, resp_payload) in responses {
                    let h = Header::new(resp_id, resp_dev, resp_payload.len() as u32);
                    let mut err = w.write_all(&h.serialize()).await.is_err();
                    if !err && !resp_payload.is_empty() {
                        err = w.write_all(&resp_payload).await.is_err();
                    }
                    if !err
                        && matches!(
                            resp_id,
                            PacketId::RequestControllerCount | PacketId::RequestControllerData
                        )
                    {
                        // The real server answers every steady-state
                        // data reply with a completion Ack right behind
                        // it (`[data][Ack]`), and the client's reply
                        // wait reads it as part of the reply envelope.
                        // Mirror that here so the mock exercises the
                        // production path; admin packets carry their
                        // own Ack (see `handle_packet`), and the
                        // withhold-rejection path is itself an Ack —
                        // neither is double-acked.
                        let mut aw = ByteWriter::new();
                        aw.write_u32(header.packet_id.as_raw());
                        aw.write_u32(0); // status ok
                        let ack = aw.into_bytes();
                        let ah = Header::new(PacketId::Ack, header.device_id, ack.len() as u32);
                        err = w.write_all(&ah.serialize()).await.is_err()
                            || w.write_all(&ack).await.is_err();
                    }
                    if err {
                        log::debug!("MockServer: client write failed, closing connection");
                        closed = true;
                        break;
                    }
                }
                if closed {
                    break;
                }
            }
            Err(e) => {
                // EOF / connection reset is normal when a test ends; anything
                // else (bad magic, oversized packet) is worth surfacing.
                if !matches!(
                    e.kind(),
                    std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                ) {
                    log::warn!("MockServer: connection error: {e}");
                }
                break;
            }
        }
    }
}

async fn read_packet(read: &mut OwnedReadHalf) -> Result<(Header, Vec<u8>), std::io::Error> {
    let mut header_buf = [0u8; HEADER_SIZE];
    read.read_exact(&mut header_buf).await?;
    let header = Header::parse(&header_buf)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    let size = header.packet_size as usize;
    let mut payload = vec![0u8; size];
    if size > 0 {
        read.read_exact(&mut payload).await?;
    }
    Ok((header, payload))
}

/// Build the mock's response frames for an inbound packet.
///
/// Empty when the packet gets no answer (fire-and-forget writes,
/// black-holed descriptors). Admin packets answer like the real
/// server's admin queue: reply/push frames first in send order, then a
/// completion Ack for the request — so the client's reply wait consumes
/// the envelope instead of paying its deadline.
async fn handle_packet(
    state: &Arc<MockState>,
    header: &Header,
    payload: &[u8],
) -> Vec<(PacketId, DeviceId, Vec<u8>)> {
    let mut inner = state.inner.lock().await;
    match header.packet_id {
        PacketId::RequestProtocolVersion => {
            let mut w = ByteWriter::new();
            w.write_u32(inner.protocol_version);
            vec![(
                PacketId::RequestProtocolVersion,
                DeviceId(0),
                w.into_bytes(),
            )]
        }
        PacketId::SetClientFlags => {
            // Capture the client's capability flags so tests can
            // assert what `SessionConfig::client_flags` put on the wire.
            if payload.len() >= 4 {
                inner.client_flags =
                    u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
            }
            let mut w = ByteWriter::new();
            w.write_u32(inner.server_flags);
            vec![(PacketId::SetServerFlags, DeviceId(0), w.into_bytes())]
        }
        PacketId::RequestControllerCount => {
            let list = ControllerList {
                device_ids: inner.devices.iter().map(|(id, _)| *id).collect(),
            };
            let mut w = ByteWriter::new();
            if list.serialize(&mut w).is_err() {
                return Vec::new();
            }
            vec![(
                PacketId::RequestControllerCount,
                DeviceId(0),
                w.into_bytes(),
            )]
        }
        PacketId::RequestControllerData => {
            if inner.stalled_descriptors.contains(&header.device_id) {
                // Black hole: no answer at all — only a client-side
                // deadline can escape this.
                return Vec::new();
            }
            if inner.withhold_descriptors.contains(&header.device_id) {
                // Refuse the fetch with an error Ack, like a server that
                // cannot supply the descriptor (status 1 = generic error).
                return vec![admin_ack(header, 1)];
            }
            let Some(data) = inner
                .devices
                .iter()
                .find(|(id, _)| *id == header.device_id)
                .map(|(_, d)| d.clone())
            else {
                return Vec::new();
            };
            // Colors are live state, not part of the descriptor: the
            // mock reports all-black, the same colors `mock_simple`
            // used to embed. Tests that care push colors through
            // `emit_signal_update_colors` instead.
            let colors = vec![Color::new(0, 0, 0); data.leds.len()];
            let mut w = ByteWriter::new();
            if data.serialize(&colors, &mut w).is_err() {
                return Vec::new();
            }
            vec![(
                PacketId::RequestControllerData,
                header.device_id,
                w.into_bytes(),
            )]
        }

        // ── ProfileManager ──────────────────────────────────────────
        // The real server's admin queue answers every request with a
        // completion Ack; pushes go out before it, in send order.
        // `ProfileAboutToLoad` is deliberately not emitted: the client
        // would auto-ACK it, adding inbound traffic the mock has no use
        // for.
        PacketId::RequestProfileList => {
            let Some(list) = profile_list_payload(&inner) else {
                return Vec::new();
            };
            vec![
                (PacketId::RequestProfileList, DeviceId(0), list),
                admin_ack(header, 0),
            ]
        }
        PacketId::RequestSaveProfile => {
            // The mock has no live state to serialize into a profile;
            // store a placeholder object so the name lands in the list.
            let name = string_payload(payload);
            insert_profile(&mut inner, &name, serde_json::json!({}));
            vec![admin_ack(header, 0)]
        }
        PacketId::RequestLoadProfile => {
            let name = string_payload(payload);
            // Clone the found JSON up front so the borrow of `inner`
            // ends before the mutation below.
            let found = inner
                .profiles
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, json)| json.clone());
            match found {
                Some(json) => {
                    inner.active_profile = name.clone();
                    vec![
                        (
                            PacketId::ProfileLoaded,
                            DeviceId(0),
                            nul_terminated(&json.to_string()),
                        ),
                        (
                            PacketId::ActiveProfileChanged,
                            DeviceId(0),
                            nul_terminated(&name),
                        ),
                        admin_ack(header, 0),
                    ]
                }
                // Unknown profile: the real server answers with an
                // instant error Ack (status 5 = invalid data) and no
                // push frames.
                None => vec![admin_ack(header, 5)],
            }
        }
        PacketId::RequestDeleteProfile => {
            let name = string_payload(payload);
            inner.profiles.retain(|(n, _)| *n != name);
            let Some(list) = profile_list_payload(&inner) else {
                return Vec::new();
            };
            vec![
                (PacketId::ProfileListUpdated, DeviceId(0), list),
                admin_ack(header, 0),
            ]
        }
        PacketId::UploadProfile => {
            // Like the real server's SaveProfileFromJSON: the blob must
            // be a JSON object carrying `profile_name`, which becomes
            // the stored name; anything else is rejected.
            let text = string_payload(payload);
            let value = serde_json::from_str::<serde_json::Value>(&text).ok();
            let name = value
                .as_ref()
                .and_then(|v| v.get("profile_name"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            match (name, value) {
                (Some(name), Some(value)) => {
                    insert_profile(&mut inner, &name, value);
                    vec![admin_ack(header, 0)]
                }
                _ => vec![admin_ack(header, 5)],
            }
        }
        PacketId::DownloadProfile => {
            let name = string_payload(payload);
            match inner.profiles.iter().find(|(n, _)| *n == name) {
                Some((_, json)) => vec![
                    (
                        PacketId::DownloadProfile,
                        DeviceId(0),
                        nul_terminated(&json.to_string()),
                    ),
                    admin_ack(header, 0),
                ],
                None => vec![admin_ack(header, 5)],
            }
        }
        PacketId::GetActiveProfile => vec![
            (
                PacketId::GetActiveProfile,
                DeviceId(0),
                nul_terminated(&inner.active_profile),
            ),
            admin_ack(header, 0),
        ],
        PacketId::ClearActiveProfile => {
            inner.active_profile = String::new();
            vec![admin_ack(header, 0)]
        }

        // ── SettingsManager ─────────────────────────────────────────
        PacketId::GetSettings => {
            let key = string_payload(payload);
            // Missing keys read back as JSON `null`, like the real
            // server's GetSettings.
            let value = inner
                .settings
                .get(&key)
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            vec![
                (
                    PacketId::GetSettings,
                    DeviceId(0),
                    nul_terminated(&value.to_string()),
                ),
                admin_ack(header, 0),
            ]
        }
        PacketId::GetSettingsSchema => {
            // The mock has no schema to advertise; the empty root schema
            // keeps schema-driven tooling (e.g.
            // `network_writable_sections`) working with an empty result.
            vec![
                (
                    PacketId::GetSettingsSchema,
                    DeviceId(0),
                    nul_terminated("{}"),
                ),
                admin_ack(header, 0),
            ]
        }
        PacketId::SetSettings => {
            // Replace top-level sections wholesale, like the real
            // server's SetSettingsFromJsonString (per-key SetSettings).
            match settings_object(payload) {
                Some(obj) => {
                    for (key, value) in obj {
                        inner.settings.insert(key, value);
                    }
                    vec![admin_ack(header, 0)]
                }
                None => vec![admin_ack(header, 5)],
            }
        }
        PacketId::ModifySettings => {
            // Deep-merge top-level sections, like ModifySettings.
            match settings_object(payload) {
                Some(obj) => {
                    for (key, value) in obj {
                        let entry = inner.settings.entry(key).or_insert(serde_json::Value::Null);
                        deep_merge(entry, &value);
                    }
                    vec![admin_ack(header, 0)]
                }
                None => vec![admin_ack(header, 5)],
            }
        }
        PacketId::SaveSettings => {
            // Nothing to persist in the mock; the Ack is the whole job.
            vec![admin_ack(header, 0)]
        }

        // Fire-and-forget writes: just logged, no response.
        _ => Vec::new(),
    }
}

/// Completion Ack for an admin request — the real server's admin queue
/// sends one after every processed packet (status: 0 = OK,
/// 5 = invalid data).
fn admin_ack(header: &Header, status: u32) -> (PacketId, DeviceId, Vec<u8>) {
    let mut w = ByteWriter::new();
    w.write_u32(header.packet_id.as_raw());
    w.write_u32(status);
    (PacketId::Ack, header.device_id, w.into_bytes())
}

/// NUL-terminated string payload (profile/settings name or JSON blob),
/// decoded lossily like the client-side parser.
fn string_payload(payload: &[u8]) -> String {
    parse_null_terminated(payload).unwrap_or_default()
}

/// A string as the server sends it: UTF-8 bytes plus the NUL
/// terminator.
fn nul_terminated(s: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(s.as_bytes());
    v.push(0);
    v
}

/// Insert or replace a profile, keeping insertion order.
fn insert_profile(inner: &mut MockStateInner, name: &str, json: serde_json::Value) {
    match inner.profiles.iter_mut().find(|(n, _)| n == name) {
        Some(slot) => slot.1 = json,
        None => inner.profiles.push((name.to_string(), json)),
    }
}

/// Serialize the profile list (shared by the `RequestProfileList`
/// reply and the `ProfileListUpdated` push); `None` when the list
/// cannot be encoded — unreachable with mock-scale data.
fn profile_list_payload(inner: &MockStateInner) -> Option<Vec<u8>> {
    let names: Vec<String> = inner.profiles.iter().map(|(n, _)| n.clone()).collect();
    let mut w = ByteWriter::new();
    serialize_profile_list(&names, &mut w).ok()?;
    Some(w.into_bytes())
}

/// Parse a settings-write payload: a NUL-terminated JSON object.
fn settings_object(payload: &[u8]) -> Option<serde_json::Map<String, serde_json::Value>> {
    let text = string_payload(payload);
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()?
        .as_object()
        .cloned()
}

/// Recursive object merge (ModifySettings semantics): objects merge
/// key-by-key, anything else replaces.
fn deep_merge(dst: &mut serde_json::Value, src: &serde_json::Value) {
    if dst.is_object() && src.is_object() {
        if let (Some(d), Some(s)) = (dst.as_object_mut(), src.as_object()) {
            for (k, v) in s {
                deep_merge(d.entry(k.clone()).or_insert(serde_json::Value::Null), v);
            }
        }
    } else {
        *dst = src.clone();
    }
}

// ── Builders for test data ─────────────────────────────────────────────

impl ControllerData {
    /// Build a minimal test `ControllerData`.
    ///
    /// - `device_type = 5` (Keyboard)
    /// - `vendor = "Mock"`, `description = "Mock Controller"`, `version = "1.0"`
    /// - `serial` and `location` empty → fingerprint falls back to
    ///   `v1:type:<name>|Mock|5`
    /// - one `Static` mode (per-LED, brightness 100/0..100)
    /// - one linear zone (if `led_count > 0`) with `led_count` LEDs
    ///
    /// LED colors are not part of the descriptor — the mock server
    /// reports all-black colors for it (see the note in the request
    /// handler).
    ///
    /// # Panics
    ///
    /// Panics if `led_count` exceeds `u32::MAX` (the wire format cannot
    /// represent more LEDs than that).
    pub fn mock_simple(name: &str, led_count: usize) -> Self {
        let led_count_u32 =
            u32::try_from(led_count).expect("mock LED count must fit in u32 (wire limit)");
        Self {
            device_type: 5,
            name: name.to_string(),
            vendor: "Mock".to_string(),
            description: "Mock Controller".to_string(),
            version: "1.0".to_string(),
            serial: String::new(),
            location: String::new(),
            active_mode: 0,
            modes: vec![ModeData {
                name: "Static".to_string(),
                flags: 0,
                speed_min: 0,
                speed_max: 0,
                brightness_min: 0,
                brightness_max: 100,
                colors_min: 0,
                colors_max: 0,
                speed: 0,
                brightness: 100,
                direction: 0,
                color_mode: ColorMode::PerLed,
                colors: vec![],
            }],
            zones: if led_count > 0 {
                vec![ZoneData {
                    name: "Zone".to_string(),
                    zone_type: ZoneType::Linear,
                    leds_min: led_count_u32,
                    leds_max: led_count_u32,
                    leds_count: led_count_u32,
                    matrix: None,
                    segments: vec![],
                    flags: 0,
                    active_mode: -1,
                    modes: vec![],
                    display_name: String::new(),
                }]
            } else {
                vec![]
            },
            leds: (0..led_count)
                .map(|i| LedData {
                    name: format!("LED {i}"),
                })
                .collect(),
            led_display_names: vec![],
            flags: 0,
            display_name: String::new(),
            configuration: String::new(),
        }
    }

    /// Like [`mock_simple`](Self::mock_simple) but with a serial set
    /// (fingerprint becomes `v1:serial:<serial>`).
    pub fn mock_with_serial(name: &str, led_count: usize, serial: &str) -> Self {
        let mut data = Self::mock_simple(name, led_count);
        data.serial = serial.to_string();
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ProtocolError;
    use crate::events::AckStatus;
    use crate::session::{Client, Error, Op, ProfileLoadStatus, SessionConfig, SessionFault};
    use crate::Event;
    use std::time::Duration;

    /// Build a [`SessionConfig`] pointed at the mock server's address.
    fn cfg(server: &MockServer) -> SessionConfig {
        SessionConfig {
            addr: server.addr().into(),
            ..Default::default()
        }
    }

    /// Build a [`SessionConfig`] with a short connect timeout (for tests
    /// where we expect the connection to fail rather than hang).
    fn cfg_no_reconnect(server: &MockServer) -> SessionConfig {
        SessionConfig {
            addr: server.addr().into(),
            request_timeout: Duration::from_millis(50),
            auto_reconnect: false,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn mock_server_basic_flow() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("Keyboard", 5))
            .await;
        server
            .state()
            .add_device(DeviceId(2), ControllerData::mock_simple("Mouse", 2))
            .await;

        let client = Client::connect_with(cfg(&server)).await.unwrap();
        assert_eq!(client.device_ids().as_ref(), &[DeviceId(1), DeviceId(2)]);

        let kb = client.controller_data(DeviceId(1)).await.unwrap();
        assert_eq!(kb.name, "Keyboard");
        assert_eq!(kb.leds.len(), 5);

        // fire-and-forget write shows up in received log
        client
            .set_leds(DeviceId(1), &[Color::RED; 5])
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let received = server.state().received().await;
        assert!(received
            .iter()
            .any(|(id, dev, _)| *id == PacketId::UpdateLeds && *dev == DeviceId(1)));

        server.shutdown().await;
    }

    #[tokio::test]
    async fn emit_device_list_updated_event() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 1))
            .await;

        let client = Client::connect_with(cfg(&server)).await.unwrap();
        // Subscribe BEFORE emitting so the event is captured (broadcast has no replay).
        let mut stream = client.event_stream();

        server.emit_device_list_updated().await.unwrap();

        let ev = stream.next().await.unwrap();
        assert!(matches!(ev, Event::DeviceListUpdated));

        server.shutdown().await;
    }

    #[tokio::test]
    async fn emit_signal_update_colors_event() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;

        let client = Client::connect_with(cfg(&server)).await.unwrap();
        let mut stream = client.event_stream();

        let colors = [Color::new(255, 0, 0), Color::new(0, 255, 0)];
        server
            .emit_signal_update_colors(DeviceId(1), &colors)
            .await
            .unwrap();

        let ev = stream.next().await.unwrap();
        let parsed = ev.signal_update_colors().unwrap();
        assert_eq!(parsed, colors);

        server.shutdown().await;
    }

    #[tokio::test]
    async fn reconnect_accepts_new_connection() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 3))
            .await;

        let client = Client::connect_with(cfg(&server)).await.unwrap();
        assert_eq!(client.device_ids().as_ref(), &[DeviceId(1)]);

        server.disconnect().await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        client.reconnect().await.unwrap();
        assert_eq!(client.device_ids().as_ref(), &[DeviceId(1)]);

        server.shutdown().await;
    }

    #[tokio::test]
    async fn resync_detects_id_change() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(
                DeviceId(1),
                ControllerData::mock_with_serial("KB", 3, "SN-1"),
            )
            .await;

        let client = Client::connect_with(cfg(&server)).await.unwrap();
        // Fetch the descriptor so the snapshot has the fingerprint cached.
        client.resync().await.unwrap();

        // Server reassigns the device ID (like after a rescan).
        server
            .state()
            .set_devices(vec![(
                DeviceId(42),
                ControllerData::mock_with_serial("KB", 3, "SN-1"),
            )])
            .await;

        let changes = client.resync().await.unwrap();
        assert_eq!(changes.added.len(), 0);
        assert_eq!(changes.removed.len(), 0);
        assert_eq!(changes.id_changed.len(), 1);
        let (fp, old_id, new_id) = &changes.id_changed[0];
        assert_eq!(fp.as_str(), "v1:serial:SN-1");
        assert_eq!(*old_id, DeviceId(1));
        assert_eq!(*new_id, DeviceId(42));

        server.shutdown().await;
    }

    /// Regression: a physically alive device whose descriptor fetch
    /// fails right after the server reassigned its ID must not land in
    /// `removed` — the fingerprint is remembered across the ID change
    /// and the device reappears in the next resync as the `id_changed`
    /// entry it is.
    #[tokio::test]
    async fn resync_failed_device_out_of_removed() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(
                DeviceId(1),
                ControllerData::mock_with_serial("KB", 3, "SN-1"),
            )
            .await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        // Server reassigns the ID (like after a rescan) and refuses the
        // descriptor fetch under the new ID.
        server
            .state()
            .set_devices(vec![(
                DeviceId(42),
                ControllerData::mock_with_serial("KB", 3, "SN-1"),
            )])
            .await;
        server.state().withhold_descriptor(DeviceId(42)).await;

        let changes = client.resync().await.unwrap();
        assert!(
            changes.removed.is_empty(),
            "a failed device must not land in removed, got {:?}",
            changes.removed
        );
        assert!(changes.added.is_empty());
        assert!(changes.id_changed.is_empty());
        assert!(changes.unchanged.is_empty());
        assert_eq!(changes.failed.len(), 1);
        assert_eq!(changes.failed[0].device, DeviceId(42));

        // The fetch succeeds next time: the device reappears under its
        // old fingerprint, reported as the ID change it is.
        server.state().release_descriptor(DeviceId(42)).await;
        let changes = client.resync().await.unwrap();
        assert_eq!(changes.id_changed.len(), 1);
        let (fp, old_id, new_id) = &changes.id_changed[0];
        assert_eq!(fp.as_str(), "v1:serial:SN-1");
        assert_eq!(*old_id, DeviceId(1));
        assert_eq!(*new_id, DeviceId(42));
        assert!(changes.removed.is_empty());

        server.shutdown().await;
    }

    /// A genuinely gone device is reported one resync late when an
    /// unrelated fetch failed in the same round: the failure makes its
    /// absence unconfirmable, and a later clean pass confirms it.
    #[tokio::test]
    async fn resync_gone_device_waits_for_clean_pass() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .set_devices(vec![
                (
                    DeviceId(1),
                    ControllerData::mock_with_serial("KB", 3, "SN-1"),
                ),
                (
                    DeviceId(2),
                    ControllerData::mock_with_serial("MS", 2, "SN-2"),
                ),
            ])
            .await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        // KB (id 1) is unplugged; a new device (id 3) shows up but its
        // descriptor fetch fails.
        server
            .state()
            .set_devices(vec![
                (
                    DeviceId(2),
                    ControllerData::mock_with_serial("MS", 2, "SN-2"),
                ),
                (
                    DeviceId(3),
                    ControllerData::mock_with_serial("NEW", 1, "SN-3"),
                ),
            ])
            .await;
        server.state().withhold_descriptor(DeviceId(3)).await;

        let changes = client.resync().await.unwrap();
        // The gone KB fingerprint cannot be confirmed while device 3
        // is failing — it is not reported as removed yet.
        assert!(changes.removed.is_empty(), "got {:?}", changes.removed);
        assert_eq!(changes.failed.len(), 1);
        assert_eq!(changes.failed[0].device, DeviceId(3));

        // Device 3 goes away too; the next (clean) resync confirms it
        // and reports KB.
        server.state().release_descriptor(DeviceId(3)).await;
        server
            .state()
            .set_devices(vec![(
                DeviceId(2),
                ControllerData::mock_with_serial("MS", 2, "SN-2"),
            )])
            .await;
        let changes = client.resync().await.unwrap();
        assert_eq!(changes.removed.len(), 1);
        assert_eq!(changes.removed[0].as_str(), "v1:serial:SN-1");
        assert!(changes.failed.is_empty());
        assert!(changes.added.is_empty());
        assert!(changes.id_changed.is_empty());
        assert_eq!(changes.unchanged.len(), 1);

        server.shutdown().await;
    }

    #[tokio::test]
    async fn protocol_version_rejection() {
        let server = MockServer::start().await.unwrap();
        server.state().set_protocol_version(5).await;

        // The *real* handshake failure surfaces — version 5 < 6 is a
        // Protocol error, not a swallowed Session(Shutdown).
        let err = Client::connect_with(cfg_no_reconnect(&server))
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::Protocol(ProtocolError::UnsupportedProtocolVersion(5))
            ),
            "expected the real UnsupportedProtocolVersion(5), got {err:?}"
        );

        server.shutdown().await;
    }

    /// Regression: `RequestControllerCount` goes out with an *empty*
    /// payload — exactly like OpenRGB's own client (the protocol version
    /// was negotiated in the handshake; the server ignores anything
    /// after the header).
    #[tokio::test]
    async fn controller_count_request_is_empty() {
        let server = MockServer::start().await.unwrap();
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        let received = server.state().received().await;
        let (id, dev, len) = received
            .iter()
            .find(|(id, _, _)| *id == PacketId::RequestControllerCount)
            .copied()
            .expect("connect must request the controller list");
        assert_eq!(len, 0, "RequestControllerCount must carry no payload");
        assert_eq!(dev, DeviceId(0));
        assert_eq!(id, PacketId::RequestControllerCount);

        // The session is usable afterwards.
        assert!(client.refresh_device_ids().await.is_ok());

        server.shutdown().await;
    }

    /// Regression (E2E): `set_mode` with the legacy `-1` "custom
    /// sentinel" is rejected *before* the wire — the server casts the
    /// index to `size_t` and would answer `ERROR_INVALID_DATA`. Custom
    /// mode is the separate `set_custom_mode` packet.
    #[tokio::test]
    async fn set_mode_negative_index_rejected() {
        use crate::session::errors::ValidationError;

        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        let data = client.controller_data(DeviceId(1)).await.unwrap();
        let err = client
            .set_mode(DeviceId(1), -1, &data.modes[0])
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::Validation(ValidationError::ModeIndex { idx: -1, .. })
            ),
            "expected a ModeIndex rejection, got {err:?}"
        );

        server.shutdown().await;
    }

    /// Regression: a mode op on a known-but-uncached device fetches the
    /// descriptor lazily instead of failing with `NoSuchDevice`. The
    /// mode methods used to validate against the cache without fetching
    /// first, so a device present in the list but missing from the
    /// cache (a tolerated fetch failure during connect) was reported
    /// as nonexistent.
    /// A confirmed `UpdateMode` patches the cached `active_mode` even
    /// when the server never pushes a descriptor update of its own:
    /// the Ok-Ack is a local echo of a mode switch we requested.
    #[tokio::test]
    async fn update_mode_ack_patches_active_mode() {
        let server = MockServer::start().await.unwrap();
        let mut data = ControllerData::mock_simple("KB", 2);
        // Start on a different mode so the patch is observable.
        data.active_mode = 7;
        server.state().add_device(DeviceId(1), data).await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();
        assert_eq!(
            client.cached_controller(DeviceId(1)).unwrap().active_mode,
            7
        );

        let local = ControllerData::mock_simple("KB", 2);
        client
            .set_mode(DeviceId(1), 0, &local.modes[0])
            .await
            .unwrap();
        // MockServer answers fire-and-forget writes with silence; the
        // real server confirms with an OK Ack — inject it.
        server
            .emit_ack(DeviceId(1), PacketId::UpdateMode.as_raw(), 0)
            .await
            .unwrap();

        let mut patched = false;
        for _ in 0..400 {
            if client.cached_controller(DeviceId(1)).unwrap().active_mode == 0 {
                patched = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            patched,
            "UpdateMode Ok-Ack did not patch the cached active_mode"
        );

        server.shutdown().await;
    }

    /// Regression: the pending mode marks are a per-device FIFO,
    /// consumed by *any* Ack outcome. A single slot per device let the
    /// second of two back-to-back `set_mode` calls overwrite the
    /// first's index — the first Ack then patched the cache with the
    /// wrong (second) mode. And a rejection used to leave its mark
    /// behind (UpdateMode is not cache-mutating, so the non-OK branch
    /// never saw it), for the next request's Ack to consume.
    ///
    /// Scenario: `set_mode(0)` and `set_mode(1)` go back to back; the
    /// server confirms the first (OK Ack) and rejects the second
    /// (error Ack). The cached `active_mode` must end up 0 — the mode
    /// the server actually accepted.
    #[tokio::test]
    async fn mode_switch_ack_fifo_not_overwritten_by_rejection() {
        let server = MockServer::start().await.unwrap();
        let mut data = ControllerData::mock_simple("KB", 2);
        // Start on a different mode so the patch is observable, and
        // give the device a second mode so both switches validate.
        data.active_mode = 7;
        let mut second = data.modes[0].clone();
        second.name = "Rainbow".to_string();
        data.modes.push(second);
        server.state().add_device(DeviceId(1), data).await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        let local = ControllerData::mock_simple("KB", 2);
        let mut local_modes = local.modes.clone();
        let mut second = local_modes[0].clone();
        second.name = "Rainbow".to_string();
        local_modes.push(second);
        client
            .set_mode(DeviceId(1), 0, &local_modes[0])
            .await
            .unwrap();
        client
            .set_mode(DeviceId(1), 1, &local_modes[1])
            .await
            .unwrap();

        // The first switch is confirmed, the second is rejected.
        server
            .emit_ack(DeviceId(1), PacketId::UpdateMode.as_raw(), 0)
            .await
            .unwrap();
        server
            .emit_ack(DeviceId(1), PacketId::UpdateMode.as_raw(), 1)
            .await
            .unwrap();

        let mut patched = false;
        for _ in 0..400 {
            if client.cached_controller(DeviceId(1)).unwrap().active_mode != 7 {
                patched = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            patched,
            "UpdateMode Ack did not patch the cached active_mode"
        );
        // Let the rejection's Ack be processed, then check it did not
        // clobber the patch with the rejected index.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            client.cached_controller(DeviceId(1)).unwrap().active_mode,
            0,
            "the rejected switch clobbered the cached active_mode"
        );

        server.shutdown().await;
    }

    #[tokio::test]
    async fn mode_op_fetches_missing_descriptor() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;
        // Withhold the descriptor during connect: the device stays in
        // the list, its initial fetch fails (tolerated per-device), so
        // the cache ends up without it.
        server.state().withhold_descriptor(DeviceId(1)).await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();
        assert!(client.device_ids().contains(&DeviceId(1)));

        // The fetch works now; set_mode must re-fetch on its own
        // (no prior controller_data() call — the cache is still empty).
        server.state().release_descriptor(DeviceId(1)).await;
        let local = ControllerData::mock_simple("KB", 2);
        client
            .set_mode(DeviceId(1), 0, &local.modes[0])
            .await
            .unwrap();
        // The write resolves once the bytes are in the kernel; the mock
        // reads them asynchronously, so poll briefly for the log entry.
        let mut saw_update_mode = false;
        for _ in 0..400 {
            saw_update_mode = server
                .state()
                .received()
                .await
                .iter()
                .any(|(p, d, _)| *p == PacketId::UpdateMode && *d == DeviceId(1));
            if saw_update_mode {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(saw_update_mode, "UpdateMode never reached the wire");

        server.shutdown().await;
    }

    /// A descriptor the server refuses must show up in the refresh
    /// report as a per-device failure — not vanish silently, and not
    /// fail the whole refresh (a healthy device must still land in the
    /// cache).
    #[tokio::test]
    async fn refresh_reports_per_device_descriptor_failures() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("OK", 2))
            .await;
        server
            .state()
            .add_device(DeviceId(2), ControllerData::mock_simple("BAD", 2))
            .await;
        server.state().withhold_descriptor(DeviceId(2)).await;
        // Connect tolerates the refused descriptor (lazy fetching
        // covers it), so the session comes up.
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        let report = client.refresh_device_ids().await.unwrap();
        assert_eq!(
            report.failed.len(),
            1,
            "exactly one failure: {:?}",
            report.failed
        );
        assert_eq!(report.failed[0].0, DeviceId(2));
        // The healthy device is cached despite its neighbour failing.
        let snap = client.snapshot();
        assert!(snap.controllers.contains_key(&DeviceId(1)));
        assert!(!snap.controllers.contains_key(&DeviceId(2)));

        // Released: the next refresh comes back clean.
        server.state().release_descriptor(DeviceId(2)).await;
        let report = client.refresh_device_ids().await.unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);

        server.shutdown().await;
    }

    /// The load+refresh helper must recognise the confirmation the
    /// server sends right after the request (the subscription is created
    /// before the send — the broadcast has no replay) and re-fetch every
    /// descriptor in one pipelined batch instead of N sequential
    /// round-trips.
    #[tokio::test]
    async fn load_profile_and_refresh_batches_refetch() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;
        server
            .state()
            .add_device(DeviceId(2), ControllerData::mock_simple("MS", 3))
            .await;
        server
            .state()
            .add_profile("p", serde_json::json!({"profile_name": "p"}))
            .await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();
        // Drop the connect-time descriptor fetches from the log so the
        // assertions below only see the refresh's own traffic.
        server.state().clear_received().await;

        // The mock confirms the load as soon as the request lands —
        // well inside the 5s default timeout, so the 2s guard proves
        // the confirmation was recognised, not waited out.
        let status =
            tokio::time::timeout(Duration::from_secs(2), client.load_profile_and_refresh("p"))
                .await
                .expect("confirmation must end the wait well before the timeout")
                .unwrap();
        assert_eq!(status, ProfileLoadStatus::Confirmed);

        // Exactly one descriptor fetch per device, from the single batch.
        let fetches = server
            .state()
            .received()
            .await
            .iter()
            .filter(|(p, _, _)| *p == PacketId::RequestControllerData)
            .count();
        assert_eq!(fetches, 2, "expected one fetch per device, got {fetches}");

        server.shutdown().await;
    }

    /// End-to-end: load + refresh against a mock that answers the
    /// admin queue like the real server (confirmation pushes, then the
    /// completion Ack) — the active profile lands server-side and the
    /// status reports `Confirmed`.
    #[tokio::test]
    async fn load_profile_end_to_end_confirms() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;
        server
            .state()
            .add_profile("gaming", serde_json::json!({"profile_name": "gaming"}))
            .await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        let status = client.load_profile_and_refresh("gaming").await.unwrap();
        assert_eq!(status, ProfileLoadStatus::Confirmed);
        assert_eq!(client.get_active_profile().await.unwrap(), "gaming");

        server.shutdown().await;
    }

    /// An unknown profile gets an instant error Ack and no push frames,
    /// so the confirmation wait runs out and reports `TimedOut` — while
    /// the re-sync still runs best-effort and the active profile stays
    /// untouched.
    #[tokio::test]
    async fn load_unknown_profile_times_out() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;
        let cfg = SessionConfig {
            profile_load_timeout: Duration::from_millis(200),
            ..cfg(&server)
        };
        let client = Client::connect_with(cfg).await.unwrap();

        let status = client.load_profile_and_refresh("ghost").await.unwrap();
        assert_eq!(status, ProfileLoadStatus::TimedOut);
        assert_eq!(client.get_active_profile().await.unwrap(), "");

        server.shutdown().await;
    }

    /// Upload stores the JSON under its `profile_name` (like the real
    /// server's SaveProfileFromJSON) and download serves it back
    /// verbatim; a blob without the name is rejected, so the profile
    /// never lands and downloading anything stays an error.
    #[tokio::test]
    async fn profile_upload_download_roundtrip() {
        let server = MockServer::start().await.unwrap();
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        client
            .upload_profile(r#"{"profile_name": "uploaded", "speed": 50}"#)
            .await
            .unwrap();
        let got = client.download_profile("uploaded").await.unwrap();
        let got: serde_json::Value = serde_json::from_str(&got).unwrap();
        assert_eq!(
            got,
            serde_json::json!({"profile_name": "uploaded", "speed": 50})
        );

        // Rejected upload: not JSON with a name → nothing stored.
        client.upload_profile("not json").await.unwrap();
        let err = client.download_profile("missing").await.unwrap_err();
        assert!(
            matches!(
                err,
                Error::ServerRejected {
                    status: AckStatus::ErrorInvalidData,
                    ..
                }
            ),
            "expected ErrorInvalidData rejection, got {err:?}"
        );

        server.shutdown().await;
    }

    /// The profile list round-trips through the `RequestProfileList`
    /// reply: saved profiles show up, deleted ones disappear (the
    /// delete's `ProfileListUpdated` push keeps the server-side state
    /// consistent with the reply).
    #[tokio::test]
    async fn profile_save_list_delete_roundtrip() {
        let server = MockServer::start().await.unwrap();
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        assert!(client.profile_list().await.unwrap().is_empty());
        client.save_profile("temp").await.unwrap();
        assert_eq!(
            client.profile_list().await.unwrap(),
            vec!["temp".to_string()]
        );
        client.delete_profile("temp").await.unwrap();
        assert!(client.profile_list().await.unwrap().is_empty());

        server.shutdown().await;
    }

    /// Settings round-trip: GetSettings serves the seeded value (and
    /// `null` for an unknown key, like the real server), SetSettings
    /// replaces top-level sections, ModifySettings deep-merges them.
    #[tokio::test]
    async fn settings_get_set_modify_roundtrip() {
        let server = MockServer::start().await.unwrap();
        let client = Client::connect_with(cfg(&server)).await.unwrap();
        server
            .state()
            .seed_settings(serde_json::json!({"Section": {"keep": 1, "drop": 2}}))
            .await;

        // Unknown key reads back as JSON null (the server's GetSettings
        // answers missing keys with null).
        assert_eq!(client.get_settings("Unknown").await.unwrap(), "null");
        assert_eq!(
            client.get_settings("Section").await.unwrap(),
            r#"{"drop":2,"keep":1}"#
        );

        // SetSettings replaces the whole section.
        client
            .set_settings(r#"{"Section": {"replaced": true}}"#)
            .await
            .unwrap();
        assert_eq!(
            client.get_settings("Section").await.unwrap(),
            r#"{"replaced":true}"#
        );

        // ModifySettings deep-merges instead.
        client
            .modify_settings(r#"{"Section": {"added": 3}}"#)
            .await
            .unwrap();
        assert_eq!(
            client.get_settings("Section").await.unwrap(),
            r#"{"added":3,"replaced":true}"#
        );

        // The server-side snapshot agrees.
        assert_eq!(
            server.state().settings().await,
            serde_json::json!({"Section": {"added": 3, "replaced": true}})
        );

        server.shutdown().await;
    }

    /// Regression: a control payload beyond the wire frame limit is
    /// rejected before the socket — and the session stays healthy (a
    /// local size error, not a fault).
    #[tokio::test]
    async fn oversized_control_payload_rejected_before_wire() {
        let server = MockServer::start().await.unwrap();
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        let huge = vec![0u8; crate::protocol::MAX_PACKET_SIZE as usize + 1];
        let err = client
            .send_control(PacketId::SetCustomMode, DeviceId(0), huge, None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Protocol(ProtocolError::PacketTooLarge { .. })),
            "expected PacketTooLarge, got {err:?}"
        );

        // The session survived: a small request still round-trips.
        assert!(client.refresh_device_ids().await.is_ok());

        server.shutdown().await;
    }

    /// Regression: a server that accepts TCP and then stays silent must
    /// time out the handshake — the old code hung forever there.
    #[tokio::test]
    async fn silent_server_times_out_handshake() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Accept one connection and hold it open, saying nothing.
        let holder = tokio::spawn(async move {
            if let Ok((_stream, _)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });

        let cfg = SessionConfig {
            addr: addr.into(),
            handshake_timeout: Duration::from_millis(100),
            ..Default::default()
        };
        let err = Client::connect_with(cfg).await.unwrap_err();
        assert!(
            matches!(
                err,
                Error::Timeout {
                    op: Op::Handshake,
                    ..
                }
            ),
            "expected a handshake timeout, got {err:?}"
        );

        holder.abort();
    }

    /// Regression: connection refused surfaces as the real I/O error.
    #[tokio::test]
    async fn connect_refused_surfaces_real_error() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener); // port closed: connect is refused

        let cfg = SessionConfig {
            addr: addr.into(),
            ..Default::default()
        };
        let err = Client::connect_with(cfg).await.unwrap_err();
        assert!(
            matches!(err, Error::Io(_)),
            "expected the real I/O error, got {err:?}"
        );
    }

    /// Regression: a rejecting Ack for an in-flight request resolves it
    /// immediately with `ServerRejected` — no 5s stall, no RequestTimeout,
    /// no needless session teardown.
    #[tokio::test]
    async fn error_ack_resolves_inflight_request() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        // GetPluginList gets no data reply from the mock — only the
        // Ack we inject resolves the request.
        let h = tokio::spawn({
            let client = client.clone();
            async move {
                client
                    .request(PacketId::GetPluginList, DeviceId(1), &[])
                    .await
            }
        });
        // Let the request reach the wire first.
        tokio::time::sleep(Duration::from_millis(50)).await;
        server
            .emit_ack(DeviceId(1), PacketId::GetPluginList.as_raw(), 1)
            .await
            .unwrap();

        // Well under the 5s request_timeout: if the Ack were ignored the
        // guard would fire instead of a real resolution.
        let r = tokio::time::timeout(Duration::from_secs(2), h)
            .await
            .expect("request must resolve on the error Ack")
            .unwrap();
        assert!(
            matches!(
                r,
                Err(Error::ServerRejected {
                    status: AckStatus::ErrorGeneric,
                    ..
                })
            ),
            "expected ServerRejected, got {r:?}"
        );

        // The session stays healthy: a real round trip still works.
        let data = client
            .controller_data(DeviceId(1))
            .await
            .expect("session must stay healthy after a rejection");
        assert_eq!(data.leds.len(), 2);

        server.shutdown().await;
    }

    /// Regression: an OK Ack for a data request (no payload ever comes)
    /// resolves with `EmptyAckForDataRequest` instead of hanging.
    #[tokio::test]
    async fn ok_ack_for_data_request_resolves() {
        let server = MockServer::start().await.unwrap();
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        let h = tokio::spawn({
            let client = client.clone();
            async move {
                client
                    .request(PacketId::GetPluginList, DeviceId(1), &[])
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        server
            .emit_ack(DeviceId(1), PacketId::GetPluginList.as_raw(), 0)
            .await
            .unwrap();

        let r = tokio::time::timeout(Duration::from_secs(2), h)
            .await
            .expect("request must resolve on the OK Ack")
            .unwrap();
        assert!(
            matches!(
                r,
                Err(Error::Protocol(ProtocolError::EmptyAckForDataRequest))
            ),
            "expected EmptyAckForDataRequest, got {r:?}"
        );

        server.shutdown().await;
    }

    /// Regression: a subscription that fell behind the broadcast buffer
    /// resolves with the documented `Event::Lagged` marker — not an I/O
    /// error (the old code mapped `RecvError::Lagged` to `Error::Io`).
    #[tokio::test]
    async fn lagged_subscription_gets_marker() {
        let server = MockServer::start().await.unwrap();
        let cfg = SessionConfig {
            addr: server.addr().into(),
            // One slot ⇒ any burst overflows immediately.
            event_capacity: 1,
            ..Default::default()
        };
        let client = Client::connect_with(cfg).await.unwrap();

        // Subscribe *before* the burst: with one slot the stream is
        // guaranteed to lag behind.
        let mut stream = client.event_stream();
        for _ in 0..3 {
            server.emit_device_list_updated().await.unwrap();
        }

        // The first recv on a lagged receiver surfaces the marker;
        // drain until it shows up (bounded).
        let ev = loop {
            let ev = tokio::time::timeout(Duration::from_secs(2), stream.next())
                .await
                .expect("event stream must not hang on a lagged subscription")
                .expect("lag must surface as Ok(Event::Lagged), not an error");
            if matches!(ev, Event::Lagged { .. }) {
                break ev;
            }
        };
        assert!(
            matches!(ev, Event::Lagged { count } if count >= 1),
            "expected a Lagged marker, got {ev:?}"
        );

        server.shutdown().await;
    }

    /// Regression: event streams fan out — every stream owns its own
    /// subscription and receives *all* events; a stream nobody polls
    /// must not block another one.
    #[tokio::test]
    async fn event_streams_fan_out() {
        let server = MockServer::start().await.unwrap();
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        let mut fast = client.event_stream();
        let mut idle = client.event_stream();

        server.emit_device_list_updated().await.unwrap();

        // Poll the fast stream first; the idle one has never been polled
        // but its subscription exists, so the event is buffered for it.
        let ev_fast = tokio::time::timeout(Duration::from_secs(2), fast.next())
            .await
            .expect("active stream must not hang")
            .expect("event stream must not error");
        let ev_idle = tokio::time::timeout(Duration::from_secs(2), idle.next())
            .await
            .expect("idle stream must still receive the event")
            .expect("event stream must not error");

        assert!(
            matches!(ev_fast, Event::DeviceListUpdated),
            "expected DeviceListUpdated on the active stream, got {ev_fast:?}"
        );
        assert!(
            matches!(ev_idle, Event::DeviceListUpdated),
            "expected DeviceListUpdated on the idle stream, got {ev_idle:?}"
        );

        server.shutdown().await;
    }

    /// Regression: `close()` is bounded by `close_timeout` even when
    /// the actor is stuck in a long inline request — the Close command
    /// waits behind it in the queue, and cleanup must not hang forever.
    #[tokio::test]
    async fn close_is_bounded_when_actor_is_stuck() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;
        let cfg = SessionConfig {
            addr: server.addr().into(),
            close_timeout: Duration::from_millis(200),
            // The actor's escape deadline must be *longer* than the close
            // budget, so the actor is still stuck when close expires —
            // and short enough that the test doesn't wait for it.
            request_timeout: Duration::from_secs(1),
            batch_timeout: Duration::from_secs(60),
            auto_reconnect: false,
            ..Default::default()
        };
        let client = Client::connect_with(cfg).await.unwrap();
        let id = DeviceId(1);
        server.state().stall_descriptor(id).await;

        // Kick off a resync that stalls on the black-holed descriptor;
        // the actor will sit inside it, so the queued Close waits.
        let stuck = {
            let c = client.clone();
            tokio::spawn(async move { c.resync().await })
        };
        // Give the actor time to pick the resync up and get stuck.
        tokio::time::sleep(Duration::from_millis(100)).await;

        let closed = tokio::time::timeout(Duration::from_secs(2), client.close()).await;
        match closed {
            Err(_) => panic!("close() must be bounded by close_timeout"),
            Ok(Err(Error::Session(SessionFault::Shutdown))) => {}
            Ok(other) => panic!("expected SessionFault::Shutdown, got {other:?}"),
        }

        // The black-holed request is only escapable via the actor's own
        // deadline; once it fires the session faults and the resync
        // resolves. (Releasing the stall now would not help: the mock
        // server decides per request, and this one was already swallowed.)
        let _ = stuck.await;
        server.shutdown().await;
    }

    /// Regression: the resync diff is collision-safe — two devices
    /// sharing a fingerprint (identical serials from bad firmware) must
    /// not produce phantom `id_changed` entries (the old fp→id collapse
    /// reported the same fingerprint twice) and `unchanged` must not
    /// duplicate rows.
    #[tokio::test]
    async fn resync_diff_is_collision_safe() {
        let server = MockServer::start().await.unwrap();
        // Same name/type, empty serials → one shared fingerprint.
        server
            .state()
            .set_devices(vec![
                (DeviceId(1), ControllerData::mock_simple("KB", 2)),
                (DeviceId(2), ControllerData::mock_simple("KB", 2)),
            ])
            .await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        // Server-side id change for both devices.
        server
            .state()
            .set_devices(vec![
                (DeviceId(5), ControllerData::mock_simple("KB", 2)),
                (DeviceId(6), ControllerData::mock_simple("KB", 2)),
            ])
            .await;
        let changes = client.resync().await.unwrap();

        assert!(changes.added.is_empty(), "got {:?}", changes.added);
        assert!(changes.removed.is_empty(), "got {:?}", changes.removed);
        assert!(
            changes.id_changed.is_empty(),
            "colliding fingerprints must not produce id_changed entries, got {:?}",
            changes.id_changed
        );
        assert_eq!(
            changes.unchanged.len(),
            1,
            "one fingerprint, two devices: {:?}",
            changes.unchanged
        );
        assert_eq!(
            changes.unchanged[0],
            ControllerData::mock_simple("KB", 2).fingerprint()
        );

        server.shutdown().await;
    }

    /// The fingerprint lookup runs against the actor's fingerprint
    /// mirror (computed once per descriptor fetch): colliding devices
    /// all come back, in `DeviceId` order, and an unknown fingerprint
    /// comes back empty.
    #[tokio::test]
    async fn find_all_by_fingerprint_returns_collisions_in_id_order() {
        let server = MockServer::start().await.unwrap();
        // Same name/type, empty serials → one shared fingerprint.
        server
            .state()
            .set_devices(vec![
                (DeviceId(9), ControllerData::mock_simple("KB", 2)),
                (DeviceId(2), ControllerData::mock_simple("KB", 2)),
            ])
            .await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        let fp = ControllerData::mock_simple("KB", 2).fingerprint();
        assert_eq!(
            client.find_all_by_fingerprint(&fp).await,
            vec![DeviceId(2), DeviceId(9)],
            "both colliding devices, lowest ID first"
        );

        let unknown = ControllerData::mock_simple("Nothing", 1).fingerprint();
        assert!(client.find_all_by_fingerprint(&unknown).await.is_empty());

        server.shutdown().await;
    }

    /// An empty name matches nothing — even when a device actually has
    /// an empty name: "match everything" would make the result arbitrary
    /// and hide caller bugs (same policy as `find_by_name_contains` and
    /// `find_by_serial`).
    #[tokio::test]
    async fn find_by_name_empty_matches_nothing() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .set_devices(vec![
                (DeviceId(1), ControllerData::mock_simple("KB", 1)),
                (DeviceId(2), ControllerData::mock_simple("", 1)),
            ])
            .await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        assert_eq!(client.find_by_name("").await.unwrap(), None);

        server.shutdown().await;
    }

    /// Regression: connect downloads every descriptor, so the snapshot
    /// is immediately usable — `set_leds` (count from the post-ensure
    /// snapshot) and `set_custom_mode` (no geometry needed) work right
    /// after connect, without a lazy-fetch round trip.
    #[tokio::test]
    async fn connect_fetches_descriptors_and_writes_work() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 3))
            .await;

        let client = Client::connect_with(cfg(&server)).await.unwrap();

        let snap = client.snapshot();
        let c = snap
            .controller(DeviceId(1))
            .expect("descriptor must be fetched during connect");
        assert_eq!(c.leds.len(), 3);
        drop(snap);

        // The old bug: count came from a pre-ensure snapshot → NoLeds.
        client
            .set_leds(DeviceId(1), &[Color::new(1, 2, 3); 3])
            .await
            .expect("set_leds right after connect");
        // CustomMode: device existence is enough, no cache required.
        client
            .set_custom_mode(DeviceId(1))
            .await
            .expect("set_custom_mode right after connect");

        server.shutdown().await;
    }

    /// Regression: `refresh_device_ids` guarantees descriptors too —
    /// a device that appears after a server-side rescan is fully usable
    /// once the refresh returns (live `synced_devices` relies on this).
    #[tokio::test]
    async fn refresh_device_ids_fetches_descriptors() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;

        let client = Client::connect_with(cfg(&server)).await.unwrap();

        // Server-side "rescan": the old device is gone, a new one appeared.
        server
            .state()
            .set_devices(vec![(DeviceId(7), ControllerData::mock_simple("New", 4))])
            .await;
        client.refresh_device_ids().await.unwrap();

        let snap = client.snapshot();
        let c = snap
            .controller(DeviceId(7))
            .expect("refresh must fetch the new descriptor");
        assert_eq!(c.leds.len(), 4);

        server.shutdown().await;
    }

    /// The descriptor fetches publish at the reply boundary: once
    /// `controller_data` (single) or the batch behind a search return,
    /// the snapshot already reflects what got cached. The fetch helpers
    /// only mutate state — a batch of N descriptors must not swap the
    /// snapshot N times — so the publish lives in the command handlers.
    #[tokio::test]
    async fn descriptor_fetches_publish_at_reply_boundary() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;
        server
            .state()
            .add_device(DeviceId(2), ControllerData::mock_simple("MS", 2))
            .await;
        // Both fetches are refused during connect: the session comes up
        // with an empty cache, so the commands below have work to do.
        server.state().withhold_descriptor(DeviceId(1)).await;
        server.state().withhold_descriptor(DeviceId(2)).await;
        let client = Client::connect_with(cfg(&server)).await.unwrap();
        let snap = client.snapshot();
        assert!(snap.controllers.is_empty());
        drop(snap);

        server.state().release_descriptor(DeviceId(1)).await;
        let data = client.controller_data(DeviceId(1)).await.unwrap();
        assert_eq!(data.leds.len(), 2);
        let snap = client.snapshot();
        assert!(
            snap.controllers.contains_key(&DeviceId(1)),
            "the single-fetch reply must see the cached descriptor"
        );
        drop(snap);

        // The search syncs the cache first (a batch under the hood):
        // device 2 is the only one missing, and the search result may
        // trust the snapshot right after.
        server.state().release_descriptor(DeviceId(2)).await;
        let found = client.find_by_name("MS").await.unwrap();
        assert_eq!(found, Some(DeviceId(2)));
        let snap = client.snapshot();
        assert!(
            snap.controllers.contains_key(&DeviceId(2)),
            "the batch reply must see the cached descriptors"
        );

        server.shutdown().await;
    }

    /// Regression: the handshake sends exactly the configured client
    /// flags — MockServer captures them from `SetClientFlags`. The
    /// default config carries [`client_flag::DEFAULT`](crate::consts::client_flag::DEFAULT).
    #[tokio::test]
    async fn client_flags_from_config_reach_server() {
        let server = MockServer::start().await.unwrap();

        // Default config: the documented default flag set.
        let client = Client::connect_with(cfg(&server)).await.unwrap();
        assert_eq!(
            server.state().client_flags().await,
            crate::consts::client_flag::DEFAULT
        );
        client.close().await.unwrap();

        // Custom config: exactly what was configured — narrowing the
        // set must reach the wire unchanged.
        let cfg = SessionConfig {
            client_flags: crate::consts::client_flag::SUPPORTS_RGBCONTROLLER,
            ..cfg(&server)
        };
        let client = Client::connect_with(cfg).await.unwrap();
        assert_eq!(
            server.state().client_flags().await,
            crate::consts::client_flag::SUPPORTS_RGBCONTROLLER
        );
        client.close().await.unwrap();

        server.shutdown().await;
    }

    /// `close` takes `&self` and is idempotent: the session teardown
    /// must be callable again after the actor is gone (or while it is
    /// winding down) without panicking or hanging — the second call
    /// finds the command channel closed and resolves on the `dead`
    /// flag, exactly like the first.
    #[tokio::test]
    async fn close_is_idempotent() {
        let server = MockServer::start().await.unwrap();
        let client = Client::connect_with(cfg(&server)).await.unwrap();

        client.close().await.unwrap();
        // The handle is still alive (`&self` close) — closing again
        // resolves through the same dead-flag path, not a RecvError.
        client.close().await.unwrap();

        server.shutdown().await;
    }
}
