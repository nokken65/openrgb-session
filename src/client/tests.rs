//! Unit tests for [`Client`](super::Client), driven by an
//! in-process mock TCP server.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::client::command::Command;
use crate::error::{Error, ProtocolError};
use crate::events::Event;
use crate::protocol::packets::{
    ColorMode, ControllerData, ControllerList, LedData, ModeData, ZoneData, ZoneType,
};
use crate::protocol::{ByteWriter, Color, DeviceId, Header, PacketId};

use super::Client;

/// Helper: mock server handshake (RequestProtocolVersion + SetClientName).
/// Returns the socket ready to handle subsequent packets.
async fn mock_handshake(sock: &mut tokio::net::TcpStream) {
    let mut buf = [0u8; 16];
    // RequestProtocolVersion
    sock.read_exact(&mut buf).await.unwrap();
    let h = Header::parse(&buf).unwrap();
    assert_eq!(h.packet_id, PacketId::RequestProtocolVersion);
    let mut vbuf = [0u8; 4];
    sock.read_exact(&mut vbuf).await.unwrap();
    let mut w = ByteWriter::new();
    w.write_u32(6);
    let payload = w.into_bytes();
    let resp = Header::new(PacketId::RequestProtocolVersion, DeviceId(0), 4);
    sock.write_all(&resp.serialize()).await.unwrap();
    sock.write_all(&payload).await.unwrap();

    // SetClientName
    sock.read_exact(&mut buf).await.unwrap();
    let h = Header::parse(&buf).unwrap();
    assert_eq!(h.packet_id, PacketId::SetClientName);
    let mut p = vec![0u8; h.packet_size as usize];
    sock.read_exact(&mut p).await.unwrap();

    // SetClientFlags (client → server)
    sock.read_exact(&mut buf).await.unwrap();
    let h = Header::parse(&buf).unwrap();
    assert_eq!(h.packet_id, PacketId::SetClientFlags);
    let mut fbuf = vec![0u8; h.packet_size as usize];
    sock.read_exact(&mut fbuf).await.unwrap();

    // Server responds with SetServerFlags (local client, no capability)
    let mut w = ByteWriter::new();
    w.write_u32(crate::consts::server_flag::LOCAL_CLIENT);
    let payload = w.into_bytes();
    let resp = Header::new(PacketId::SetServerFlags, DeviceId(0), payload.len() as u32);
    sock.write_all(&resp.serialize()).await.unwrap();
    sock.write_all(&payload).await.unwrap();
}

fn mock_controller(id: u32) -> ControllerData {
    ControllerData {
        device_type: 5,
        name: format!("Mock {id}"),
        vendor: "Test".into(),
        description: "".into(),
        version: "0".into(),
        serial: "".into(),
        location: "".into(),
        active_mode: 0,
        modes: vec![ModeData {
            name: "Static".into(),
            flags: 0,
            speed_min: 0,
            speed_max: 0,
            brightness_min: 0,
            brightness_max: 100,
            colors_min: 1,
            colors_max: 1,
            speed: 0,
            brightness: 100,
            direction: 0,
            color_mode: ColorMode::PerLed,
            colors: vec![],
        }],
        zones: vec![ZoneData {
            name: "Zone".into(),
            zone_type: ZoneType::Linear,
            leds_min: 1,
            leds_max: 3,
            leds_count: 3,
            matrix: None,
            segments: vec![],
            flags: 0,
            active_mode: -1,
            modes: vec![],
            display_name: "".into(),
        }],
        leds: vec![
            LedData { name: "L1".into() },
            LedData { name: "L2".into() },
            LedData { name: "L3".into() },
        ],
        colors: vec![],
        led_display_names: vec![],
        flags: 0,
        display_name: "".into(),
        configuration: "".into(),
    }
}

async fn mock_controller_count(sock: &mut tokio::net::TcpStream, ids: Vec<DeviceId>) {
    let mut buf = [0u8; 16];
    sock.read_exact(&mut buf).await.unwrap();
    let h = Header::parse(&buf).unwrap();
    assert_eq!(h.packet_id, PacketId::RequestControllerCount);
    assert_eq!(h.packet_size, 0);

    let mut w = ByteWriter::new();
    ControllerList { device_ids: ids }
        .serialize(&mut w)
        .unwrap();
    let payload = w.into_bytes();
    let resp = Header::new(
        PacketId::RequestControllerCount,
        DeviceId(0),
        payload.len() as u32,
    );
    sock.write_all(&resp.serialize()).await.unwrap();
    sock.write_all(&payload).await.unwrap();
}

#[tokio::test]
async fn connect_and_list_controllers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(1), DeviceId(2), DeviceId(42)]).await;
    });

    let client = Client::connect(addr).await.unwrap();
    assert_eq!(
        client.device_ids(),
        &[DeviceId(1), DeviceId(2), DeviceId(42)]
    );
    server.await.unwrap();
}

#[tokio::test]
async fn fingerprint_index_supports_lookup() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7), DeviceId(8)]).await;

        // Serve RequestControllerData for both IDs in any arrival order —
        // `sync_controllers` iterates in list order, but don't depend on it.
        for _ in 0..2 {
            let mut buf = [0u8; 16];
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            let id = h.device_id.0;
            // Skip the 4-byte protocol-version payload.
            let mut vbuf = [0u8; 4];
            sock.read_exact(&mut vbuf).await.unwrap();

            let data = mock_controller(id);
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let resp = Header::new(
                PacketId::RequestControllerData,
                h.device_id,
                payload.len() as u32,
            );
            sock.write_all(&resp.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();
        }
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.sync_controllers().await.unwrap();

    // mock_controller has no serial/location → fingerprint falls back to
    // the type-based form.
    let fp = "v1:type:Mock 7|Test|5";
    assert_eq!(client.find_by_fingerprint(fp), Some(DeviceId(7)));
    let fp8 = "v1:type:Mock 8|Test|5";
    assert_eq!(client.find_by_fingerprint(fp8), Some(DeviceId(8)));
    assert_eq!(client.find_by_fingerprint("v1:type:nope|Test|5"), None);

    server.await.unwrap();
}

#[tokio::test]
async fn get_data_and_set_leds() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        let mut buf = [0u8; 16];

        // RequestControllerData(7)
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        assert_eq!(h.device_id, DeviceId(7));
        assert_eq!(h.packet_size, 4);
        let mut vbuf = [0u8; 4];
        sock.read_exact(&mut vbuf).await.unwrap();

        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        let resp = Header::new(
            PacketId::RequestControllerData,
            DeviceId(7),
            payload.len() as u32,
        );
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();

        // SetCustomMode(7)
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::SetCustomMode);
        assert_eq!(h.device_id, DeviceId(7));

        // UpdateLeds(7): 18 bytes payload
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::UpdateLeds);
        assert_eq!(h.device_id, DeviceId(7));
        let mut payload = vec![0u8; h.packet_size as usize];
        sock.read_exact(&mut payload).await.unwrap();
        assert_eq!(payload.len(), 18);
    });

    let mut client = Client::connect(addr).await.unwrap();
    assert_eq!(client.device_ids(), &[DeviceId(7)]);
    let data = client.get_controller_data(DeviceId(7)).await.unwrap();
    assert_eq!(data.name, "Mock 7");
    assert_eq!(data.leds.len(), 3);
    client.set_custom_mode(DeviceId(7)).await.unwrap();
    client
        .set_leds(DeviceId(7), &[Color::new(255, 0, 0); 3])
        .await
        .unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn execute_sends_batch_in_one_write() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(1), DeviceId(2)]).await;

        // 2 devices × [SetCustomMode(16) + UpdateLeds(16+14=30)] = 92
        let mut expected = [0u8; 92];
        sock.read_exact(&mut expected).await.unwrap();

        let h = Header::parse(&expected[0..16]).unwrap();
        assert_eq!(h.packet_id, PacketId::SetCustomMode);
        assert_eq!(h.device_id, DeviceId(1));

        let h = Header::parse(&expected[16..32]).unwrap();
        assert_eq!(h.packet_id, PacketId::UpdateLeds);
        assert_eq!(h.device_id, DeviceId(1));
        assert_eq!(h.packet_size, 14);

        let h = Header::parse(&expected[46..62]).unwrap();
        assert_eq!(h.packet_id, PacketId::SetCustomMode);
        assert_eq!(h.device_id, DeviceId(2));

        let h = Header::parse(&expected[62..78]).unwrap();
        assert_eq!(h.packet_id, PacketId::UpdateLeds);
        assert_eq!(h.device_id, DeviceId(2));
        assert_eq!(h.packet_size, 14);
    });

    let mut client = Client::connect(addr).await.unwrap();
    let colors = [Color::new(255, 0, 0), Color::new(0, 255, 0)];
    client
        .execute(
            Command::new()
                .set_custom_mode(DeviceId(1))
                .set_leds(DeviceId(1), &colors)
                .set_custom_mode(DeviceId(2))
                .set_leds(DeviceId(2), &colors),
        )
        .await
        .unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn execute_ref_reuses_scratch_buffer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(1)]).await;

        // Two frames back to back: SetCustomMode(16) + UpdateLeds(16+10=26,
        // one color = 4 size + 2 count + 4 bytes) repeated twice — the
        // server reads 2 * 42 = 84 bytes.
        let mut expected = [0u8; 84];
        sock.read_exact(&mut expected).await.unwrap();
        for frame in expected.chunks(42) {
            let h = Header::parse(&frame[0..16]).unwrap();
            assert_eq!(h.packet_id, PacketId::SetCustomMode);
            let h = Header::parse(&frame[16..32]).unwrap();
            assert_eq!(h.packet_id, PacketId::UpdateLeds);
            assert_eq!(h.packet_size, 10);
        }
    });

    let mut client = Client::connect(addr).await.unwrap();
    let mut cmd = Command::new();
    let colors = [Color::new(255, 0, 0)];
    cmd.push_custom_mode(DeviceId(1));
    cmd.push_leds(DeviceId(1), &colors);

    // Same Command object sent twice via the &Command path.
    client.execute_ref(&cmd).await.unwrap();
    client.execute_ref(&cmd).await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn sync_controllers_caches_all() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(1), DeviceId(2)]).await;

        for id in [DeviceId(1), DeviceId(2)] {
            let mut buf = [0u8; 16];
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            assert_eq!(h.device_id, id);
            let mut vbuf = [0u8; 4];
            sock.read_exact(&mut vbuf).await.unwrap();

            let data = mock_controller(id.raw());
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let resp = Header::new(PacketId::RequestControllerData, id, payload.len() as u32);
            sock.write_all(&resp.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();
        }
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.sync_controllers().await.unwrap();

    let cached: Vec<DeviceId> = client.cached_all().map(|(id, _)| id).collect();
    assert_eq!(cached.len(), 2);
    assert!(client.cached(DeviceId(1)).is_some());
    assert!(client.cached(DeviceId(2)).is_some());

    server.await.unwrap();
}

#[tokio::test]
async fn set_hidden_sends_and_updates_cache() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // set_hidden auto-fetches on cache miss, like the other config
        // methods.
        let mut buf = [0u8; 16];
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut vbuf = [0u8; 4];
        sock.read_exact(&mut vbuf).await.unwrap();

        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        let resp = Header::new(
            PacketId::RequestControllerData,
            DeviceId(7),
            payload.len() as u32,
        );
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();

        // SetHidden
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::SetHidden);
        assert_eq!(h.device_id, DeviceId(7));
        assert_eq!(h.packet_size, 1);
        let mut payload = [0u8; 1];
        sock.read_exact(&mut payload).await.unwrap();
        assert_eq!(payload[0], 1);
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.set_hidden(DeviceId(7), true).await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn configure_device_requires_flag() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // configure_device auto-fetches on cache miss → RequestControllerData
        let mut buf = [0u8; 16];
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut vbuf = [0u8; 4];
        sock.read_exact(&mut vbuf).await.unwrap();

        // mock_controller(7) has flags = 0 → no MANUALLY_CONFIGURABLE_NAME
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        let resp = Header::new(
            PacketId::RequestControllerData,
            DeviceId(7),
            payload.len() as u32,
        );
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();
    });

    let mut client = Client::connect(addr).await.unwrap();
    let err = client
        .configure_device(DeviceId(7), 0, "New Name")
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        Error::Protocol(ProtocolError::FeatureNotSupported(_))
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn resize_zone_sends_packet() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // resize_zone auto-fetches on cache miss
        let mut buf = [0u8; 16];
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut vbuf = [0u8; 4];
        sock.read_exact(&mut vbuf).await.unwrap();

        let mut data = mock_controller(7);
        data.zones[0].flags = crate::consts::zone_flag::MANUALLY_CONFIGURABLE_SIZE;
        // Widen the resizable bounds so the client-side validation
        // accepts the resize to 47 LEDs.
        data.zones[0].leds_min = 1;
        data.zones[0].leds_max = 64;
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        let resp = Header::new(
            PacketId::RequestControllerData,
            DeviceId(7),
            payload.len() as u32,
        );
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();

        // ResizeZone
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::ResizeZone);
        assert_eq!(h.device_id, DeviceId(7));
        assert_eq!(h.packet_size, 8);
        let mut payload = [0u8; 8];
        sock.read_exact(&mut payload).await.unwrap();
        assert_eq!(i32::from_le_bytes(payload[0..4].try_into().unwrap()), 0);
        assert_eq!(i32::from_le_bytes(payload[4..8].try_into().unwrap()), 47);

        // After the resize the cached layout is stale, so the zone
        // descriptor in the cache is later reconciled by a fresh fetch.
        // Serve that refetch with the resized geometry.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut resized = mock_controller(7);
        resized.zones[0].flags = crate::consts::zone_flag::MANUALLY_CONFIGURABLE_SIZE;
        resized.zones[0].leds_count = 47;
        resized.leds = vec![LedData { name: "L".into() }; 47];
        let mut w = ByteWriter::new();
        resized.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.resize_zone(DeviceId(7), 0, 47).await.unwrap();
    assert_eq!(client.cached(DeviceId(7)).unwrap().zones[0].leds_count, 47);
    // The resize marked the cached layout stale...
    assert!(client.is_stale(DeviceId(7)));
    // ...and the next layout-dependent access re-fetches authoritative data.
    client
        .set_all_leds(DeviceId(7), Color::new(1, 2, 3))
        .await
        .unwrap();
    assert!(!client.is_stale(DeviceId(7)));
    server.await.unwrap();
}

/// A response whose packet ID matches but whose device ID does not must
/// never be returned as the payload for our request.
#[tokio::test]
async fn request_rejects_response_for_other_device() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        let mut buf = [0u8; 16];

        // RequestControllerData(7)
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        assert_eq!(h.device_id, DeviceId(7));
        let mut vbuf = [0u8; 4];
        sock.read_exact(&mut vbuf).await.unwrap();

        // Malicious/buggy server: responds with the right packet ID but
        // addressed to another device. The client must NOT accept it as
        // our data — it buffers the stray packet and keeps waiting, so
        // the test sends the real response afterwards.
        let stray = mock_controller(99);
        let mut w = ByteWriter::new();
        stray.serialize(&mut w).unwrap();
        let stray_payload = w.into_bytes();
        let resp = Header::new(
            PacketId::RequestControllerData,
            DeviceId(99),
            stray_payload.len() as u32,
        );
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&stray_payload).await.unwrap();

        // The correct response for device 7.
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        let resp = Header::new(
            PacketId::RequestControllerData,
            DeviceId(7),
            payload.len() as u32,
        );
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();
    });

    let mut client = Client::connect(addr).await.unwrap();
    // The wrong-device response is skipped (buffered as UnknownResponse),
    // not returned as our data.
    let data = client.get_controller_data(DeviceId(7)).await.unwrap();
    assert_eq!(data.name, mock_controller(7).name);
    // The stray packet surfaced as an opaque event instead of an error.
    let ev = client.next_event().await.unwrap();
    assert!(
        matches!(ev, Event::UnknownResponse { device_id, .. } if device_id == DeviceId(99)),
        "got {ev:?}"
    );
    let _ = server.await;
}

#[tokio::test]
async fn resize_zone_rejects_zone_without_flag() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // Fetch happens
        let mut buf = [0u8; 16];
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut vbuf = [0u8; 4];
        sock.read_exact(&mut vbuf).await.unwrap();

        // mock_controller has zone flags = 0 → no configurable size
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        let resp = Header::new(
            PacketId::RequestControllerData,
            DeviceId(7),
            payload.len() as u32,
        );
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();
        // No further packets — client should error before sending
    });

    let mut client = Client::connect(addr).await.unwrap();
    let err = client.resize_zone(DeviceId(7), 0, 47).await.unwrap_err();
    assert!(matches!(
        err,
        Error::Protocol(ProtocolError::FeatureNotSupported(_))
    ));
    server.await.unwrap();
}

/// A server that accepts a request but never replies must surface
/// `Error::Timeout` instead of hanging the caller.
#[tokio::test]
async fn request_times_out_when_server_silent() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // Accept the RequestControllerData but never answer it.
        let mut buf = [0u8; 16];
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut vbuf = [0u8; 4];
        sock.read_exact(&mut vbuf).await.unwrap();
        // Hold the socket open briefly so the client sees a live
        // connection, then drop — the test only cares about the timeout.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    // Shrink the per-packet deadline so the test doesn't wait 5s.
    client
        .conn
        .set_timeout(std::time::Duration::from_millis(200));

    let started = std::time::Instant::now();
    let err = client
        .request(PacketId::RequestControllerData, DeviceId(7), &[0, 0, 0, 0])
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Timeout(_)),
        "expected Error::Timeout, got {err:?}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    let _ = server.await;
}

/// When the same physical device (same fingerprint) is re-cached under a
/// *different* ID, the stale ID's mapping and cache entry must be evicted
/// once the old ID leaves the device list — the device list is what
/// distinguishes "displaced" from "collision".
#[tokio::test]
async fn cache_evicts_stale_entry_on_id_reassignment() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        // Both IDs start in the list; the test then drops ID 7 (displaced
        // handle) before re-caching the same device under 8.
        mock_controller_count(&mut sock, vec![DeviceId(7), DeviceId(8)]).await;

        // Fetch → the device (serial SAME) answered under ID 8.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        assert_eq!(h.device_id, DeviceId(8));
        let mut dev = mock_controller(8);
        dev.serial = "SAME".into();
        let mut w = ByteWriter::new();
        dev.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(8),
            &payload,
        )
        .await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    // Seed the cache with a stale entry under ID 7 carrying the same
    // fingerprint the server will report for ID 8.
    let mut stale = mock_controller(7);
    stale.serial = "SAME".into();
    let fp = stale.fingerprint();
    client.cache_controller_data(DeviceId(7), stale);
    assert_eq!(client.find_by_fingerprint(fp.as_str()), Some(DeviceId(7)));

    // The device re-appears under ID 8 (ID 7 has left the device list via
    // a refresh): the fingerprint must now resolve to 8, and the stale
    // ID-7 entry must be gone from both index and cache.
    client.device_ids = vec![DeviceId(8)];
    client.get_controller_data(DeviceId(8)).await.unwrap();
    assert_eq!(client.find_by_fingerprint(fp.as_str()), Some(DeviceId(8)));
    assert!(
        client.cached(DeviceId(7)).is_none(),
        "stale cache entry for displaced ID survived"
    );
    let _ = server.await;
}

/// Two *live* devices sharing a fingerprint (identical serials from bad
/// firmware) must not evict each other: both stay in the cache and the
/// fingerprint still resolves. Eviction would silently lose one device
/// and make `find_by_*` thrash.
#[tokio::test]
async fn fingerprint_collision_keeps_both_live_devices() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7), DeviceId(8)]).await;

        // Fetch #1 → device 7 with serial SAME.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut dev = mock_controller(7);
        dev.serial = "SAME".into();
        let mut w = ByteWriter::new();
        dev.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // Fetch #2 → a *different* device (name differs) that also claims
        // serial SAME — a fingerprint collision.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut dev = mock_controller(8);
        dev.serial = "SAME".into();
        let mut w = ByteWriter::new();
        dev.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(8),
            &payload,
        )
        .await;

        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.sync_controllers().await.unwrap();

    // Both live devices keep their cache entries.
    assert!(client.cached(DeviceId(7)).is_some());
    assert!(client.cached(DeviceId(8)).is_some());
    // The fingerprint still resolves to one of them.
    let fp = client.cached(DeviceId(7)).unwrap().fingerprint();
    assert_eq!(
        client.find_by_fingerprint(fp.as_str()),
        Some(DeviceId(7)),
        "collision must not break fingerprint lookup"
    );
    let _ = server.await;
}

// ── Connection-lifecycle regression tests ──────────────────────────────────

/// Read one packet (header + payload) from the socket.
async fn read_one_packet(sock: &mut tokio::net::TcpStream) -> (Header, Vec<u8>) {
    let mut buf = [0u8; 16];
    sock.read_exact(&mut buf).await.unwrap();
    let h = Header::parse(&buf).unwrap();
    let mut payload = vec![0u8; h.packet_size as usize];
    if !payload.is_empty() {
        sock.read_exact(&mut payload).await.unwrap();
    }
    (h, payload)
}

/// Send a response packet (header + payload) to the client.
async fn send_packet(
    sock: &mut tokio::net::TcpStream,
    packet_id: PacketId,
    device_id: DeviceId,
    payload: &[u8],
) {
    let h = Header::new(packet_id, device_id, payload.len() as u32);
    sock.write_all(&h.serialize()).await.unwrap();
    if !payload.is_empty() {
        sock.write_all(payload).await.unwrap();
    }
}

/// A *cancelled* request must leave its in-flight slot behind as a
/// *tombstone* (RAII guard), so the late reply is absorbed (dropped)
/// instead of being misrouted to a future request that reuses the same
/// (packet_id, device_id). A retry under a *different* key must still
/// proceed normally.
#[tokio::test]
async fn cancelled_request_tombstones_slot_and_absorbs_late_reply() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // The cancelled request uses a unique packet ID, so the server's
        // reads are deterministic regardless of scheduling.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestProfileList);
        // A retry after cancellation must NOT be rejected as a duplicate.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);

        // Reply to the *second* request so the client makes progress.
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // Now deliver the late reply to the cancelled request: it must be
        // absorbed by the tombstone (dropped), not surfaced.
        send_packet(
            &mut sock,
            PacketId::RequestProfileList,
            DeviceId(0),
            &[0xAA, 0xBB],
        )
        .await;

        // Keep the socket alive until the client's reader has processed
        // the late reply, then drop it so the queue closes.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client
        .conn
        .set_timeout(std::time::Duration::from_millis(200));

    // Cancel the first request: poll it briefly so the packet reaches the
    // wire, then drop the future (cancellation). The timeout ensures the
    // future is actually polled before we abandon it.
    let _ = tokio::time::timeout(
        std::time::Duration::from_millis(50),
        client
            .conn
            .request(PacketId::RequestProfileList, DeviceId(0), &[]),
    )
    .await;
    // The timeout elapsed (server didn't reply to RequestProfileList),
    // so the request future was dropped — its slot guard fired.

    // Retry: succeeds because the cancelled slot was freed by the guard.
    let data = client
        .conn
        .request(PacketId::RequestControllerData, DeviceId(7), &[0, 0, 0, 0])
        .await
        .unwrap();
    assert!(!data.is_empty());

    // The late reply to the cancelled request was absorbed by the
    // tombstone and dropped: nothing may surface as an event. Give the
    // reader a moment, then drain whatever the queue holds.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let events = client.conn.drain_events();
    assert!(
        events.is_empty(),
        "a late reply absorbed by a tombstone must not surface as an event, got {events:?}"
    );
    server.await.unwrap();
}

/// The automatic `ProfileAboutToLoad` ACK must echo the original packet's
/// device ID (not a hardcoded 0).
#[tokio::test]
async fn profile_about_to_load_ack_echoes_device_id() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;

        // The handshake ends with the client's initial RequestControllerCount;
        // reply with an empty list so connect() completes.
        mock_controller_count(&mut sock, vec![]).await;

        // The client sends a request; the server replies with a
        // ProfileAboutToLoad addressed to device 5, then waits for the ACK.
        let (h, payload) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestLoadProfile);
        assert!(!payload.is_empty());

        send_packet(&mut sock, PacketId::ProfileAboutToLoad, DeviceId(5), &[]).await;

        // The auto-ACK must come back, echoing device 5.
        let (ack, ack_payload) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            read_one_packet(&mut sock),
        )
        .await
        .expect("no ACK within 2s");
        assert_eq!(ack.packet_id, PacketId::Ack);
        assert_eq!(
            ack.device_id,
            DeviceId(5),
            "ACK must echo the original device ID"
        );
        assert_eq!(ack_payload.len(), 8);
        let acked = u32::from_le_bytes(ack_payload[0..4].try_into().unwrap());
        assert_eq!(acked, PacketId::ProfileAboutToLoad.as_raw());
        let status = u32::from_le_bytes(ack_payload[4..8].try_into().unwrap());
        assert_eq!(status, 0, "status must be NET_PACKET_STATUS_OK");
    });

    let mut client = Client::connect(addr).await.unwrap();
    // Shrink the per-request deadline so the test doesn't wait the default 5s.
    client
        .conn
        .set_timeout(std::time::Duration::from_millis(500));
    // Trigger the ProfileAboutToLoad path: send a RequestLoadProfile-shaped
    // packet and let the reader auto-ACK the server's ProfileAboutToLoad.
    let _ = client
        .conn
        .request(PacketId::RequestLoadProfile, DeviceId(5), b"dummy-profile")
        .await;
    // The request itself errors/times out — that's fine; we only care that
    // the reader auto-ACKed the ProfileAboutToLoad.
    server.await.unwrap();
}

// ── Cache-policy regression tests ──────────────────────────────────────────

/// A `SignalUpdate` carrying a full `ControllerData` (reason != UPDATELEDS)
/// must be applied to the cache automatically as events are consumed, and
/// signals for unknown devices must not create cache entries.
#[tokio::test]
async fn signal_update_applies_to_cache() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7), DeviceId(9)]).await;

        // Serve the client's RequestControllerData(7) so it populates the
        // cache before the pushes below arrive.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        assert_eq!(h.device_id, DeviceId(7));
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // The server pushes a full-descriptor SignalUpdate for device 7
        // (renamed) and one for an unknown device 99.
        let mut renamed = mock_controller(7);
        renamed.name = "Renamed 7".into();
        let mut w = ByteWriter::new();
        renamed.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        let mut su = Vec::with_capacity(4 + payload.len());
        su.extend_from_slice(&crate::events::signal_reason::CONFIGUREDEVICE.to_le_bytes());
        su.extend_from_slice(&payload);
        send_packet(&mut sock, PacketId::SignalUpdate, DeviceId(7), &su).await;

        let mut unknown = mock_controller(99);
        unknown.name = "Ghost".into();
        let mut w = ByteWriter::new();
        unknown.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        let mut su = Vec::with_capacity(4 + payload.len());
        su.extend_from_slice(&crate::events::signal_reason::CONFIGUREDEVICE.to_le_bytes());
        su.extend_from_slice(&payload);
        send_packet(&mut sock, PacketId::SignalUpdate, DeviceId(99), &su).await;

        // Keep the socket alive until the client observes both events.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client
        .conn
        .set_timeout(std::time::Duration::from_millis(500));
    // Fetch on the client side *after* the pushes are already queued —
    // the pushes were written before any request existed, so no ordering
    // dependency with the server's reads is needed.
    client.get_controller_data(DeviceId(7)).await.unwrap();
    assert_eq!(client.cached(DeviceId(7)).unwrap().name, "Mock 7");

    // Consume events; the cache update happens automatically.
    let ev = client.next_event().await.unwrap();
    assert!(matches!(
        ev,
        Event::SignalUpdate {
            device_id: DeviceId(7),
            ..
        }
    ));
    assert_eq!(
        client.cached(DeviceId(7)).unwrap().name,
        "Renamed 7",
        "SignalUpdate payload was not applied to the cache"
    );

    let ev = client.next_event().await.unwrap();
    assert!(matches!(
        ev,
        Event::SignalUpdate {
            device_id: DeviceId(99),
            ..
        }
    ));
    assert!(
        client.cached(DeviceId(99)).is_none(),
        "SignalUpdate for an unknown device must not create a cache entry"
    );
    let _ = server.await;
}

/// An error `Ack` after an optimistic config write must drop the
/// optimistically-updated cache entry instead of leaving unconfirmed
/// state behind; `next_event` applies it automatically.
#[tokio::test]
async fn error_ack_rolls_back_cache() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // Serve RequestControllerData(7).
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        assert_eq!(h.device_id, DeviceId(7));
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // Read the SetHidden(7, true) the client sends.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::SetHidden);
        assert_eq!(h.device_id, DeviceId(7));

        // Reject it: Ack with status 3 (ErrorNotAllowed).
        let mut ack_payload = [0u8; 8];
        ack_payload[0..4].copy_from_slice(&PacketId::SetHidden.as_raw().to_le_bytes());
        ack_payload[4..8].copy_from_slice(&3u32.to_le_bytes());
        send_packet(&mut sock, PacketId::Ack, DeviceId(7), &ack_payload).await;

        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client
        .conn
        .set_timeout(std::time::Duration::from_millis(500));

    // Optimistic write: cache gets the HIDDEN flag immediately.
    client.set_hidden(DeviceId(7), true).await.unwrap();
    assert_ne!(
        client.cached(DeviceId(7)).unwrap().flags & crate::consts::controller_flag::HIDDEN,
        0,
        "set_hidden must update the cache optimistically"
    );

    // The server rejects it; consuming the Ack event must drop the entry.
    let ev = client.next_event().await.unwrap();
    match ev {
        Event::Ack {
            status,
            acked_packet_id,
            ..
        } => {
            assert_eq!(status, crate::events::AckStatus::ErrorNotAllowed);
            assert_eq!(acked_packet_id, PacketId::SetHidden.as_raw());
        }
        other => panic!("expected Ack, got {other:?}"),
    }
    assert!(
        client.cached(DeviceId(7)).is_none(),
        "error Ack must drop the unconfirmed optimistic cache entry"
    );
    let _ = server.await;
}

// ── Stale-layout regression tests ──────────────────────────────────────────

/// After `resize_zone` the cached LED layout is marked stale, and
/// `set_all_leds` must re-fetch authoritative geometry before serializing
/// instead of silently sending a packet sized against the stale layout.
#[tokio::test]
async fn set_all_leds_after_resize_refetches() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // Auto-fetch by resize_zone: serve the resizable controller.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut data = mock_controller(7);
        data.zones[0].flags = crate::consts::zone_flag::MANUALLY_CONFIGURABLE_SIZE;
        // Widen the resizable bounds so the client-side validation
        // accepts the resize to 5 LEDs.
        data.zones[0].leds_min = 1;
        data.zones[0].leds_max = 64;
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // ResizeZone(0, 5).
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::ResizeZone);

        // set_all_leds re-fetches because the layout is stale. Serve the
        // post-resize geometry (5 LEDs).
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut resized = mock_controller(7);
        resized.zones[0].flags = crate::consts::zone_flag::MANUALLY_CONFIGURABLE_SIZE;
        resized.zones[0].leds_count = 5;
        resized.leds = vec![LedData { name: "L".into() }; 5];
        let mut w = ByteWriter::new();
        resized.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // UpdateLeds must now carry exactly 5 colors (2 + 5*4 = 22 bytes),
        // not the stale 3-LED layout's 14.
        let (h, payload) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::UpdateLeds);
        assert_eq!(payload.len(), 22, "stale LED count was used");
        let count = u16::from_le_bytes(payload[0..2].try_into().unwrap());
        assert_eq!(count, 5);

        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.resize_zone(DeviceId(7), 0, 5).await.unwrap();
    assert!(client.is_stale(DeviceId(7)));
    client
        .set_all_leds(DeviceId(7), Color::new(9, 8, 7))
        .await
        .unwrap();
    assert!(!client.is_stale(DeviceId(7)));
    let _ = server.await;
}

/// A `SignalUpdate` carrying a fresh descriptor clears the stale mark
/// automatically — the server's confirmation repopulates the layout.
#[tokio::test]
async fn signal_update_clears_stale_mark() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // Serve the client's RequestControllerData(7) first (pushes sent
        // before any request existed would otherwise arrive with no reader
        // ordering guarantee against the handshake).
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // Push a fresh descriptor for device 7 with the post-resize geometry.
        let mut fresh = mock_controller(7);
        fresh.zones[0].leds_count = 5;
        fresh.leds = vec![LedData { name: "L".into() }; 5];
        let mut w = ByteWriter::new();
        fresh.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        let mut su = Vec::with_capacity(4 + payload.len());
        su.extend_from_slice(&crate::events::signal_reason::CONFIGUREZONE.to_le_bytes());
        su.extend_from_slice(&payload);
        send_packet(&mut sock, PacketId::SignalUpdate, DeviceId(7), &su).await;

        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.get_controller_data(DeviceId(7)).await.unwrap();
    client.mark_stale(DeviceId(7));
    assert!(client.is_stale(DeviceId(7)));

    let ev = client.next_event().await.unwrap();
    assert!(matches!(ev, Event::SignalUpdate { .. }));
    assert!(
        !client.is_stale(DeviceId(7)),
        "SignalUpdate with fresh data must clear the stale mark"
    );
    assert_eq!(client.cached(DeviceId(7)).unwrap().leds.len(), 5);
    let _ = server.await;
}

// ── Profile-load regression tests ──────────────────────────────────────────

/// `load_profile_and_refresh` must wait for the server's confirmation
/// event before re-syncing, and must not force controllers into custom
/// mode — the profile's own modes are preserved.
#[tokio::test]
async fn load_profile_and_refresh_waits_and_preserves_mode() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // RequestLoadProfile.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestLoadProfile);

        // The confirmation arrives *late* — only after a short delay, so a
        // client that syncs immediately would race it.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let mut w = ByteWriter::new();
        w.write_string_u32("test-profile").unwrap();
        let payload = w.into_bytes();
        send_packet(&mut sock, PacketId::ProfileLoaded, DeviceId(0), &payload).await;

        // Only *after* the confirmation may the client re-sync.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        assert_eq!(h.device_id, DeviceId(7));
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // No SetCustomMode may follow: the refresh must preserve the
        // profile's modes. Anything else on the wire fails the read timeout.
        let read = tokio::time::timeout(
            std::time::Duration::from_millis(800),
            read_one_packet(&mut sock),
        )
        .await;
        assert!(
            read.is_err(),
            "load_profile_and_refresh must not send SetCustomMode"
        );
    });

    let mut client = Client::connect(addr).await.unwrap();
    client
        .load_profile_and_refresh("test-profile")
        .await
        .unwrap();
    assert_eq!(client.cached(DeviceId(7)).unwrap().name, "Mock 7");
    let _ = server.await;
}

// ── Reconnect / close regression tests ─────────────────────────────────────

/// A *failed* reconnect must invalidate all server-derived state up front:
/// after the error, `cached*` return `None` and the device list is empty —
/// the client must never look "connected" with stale data.
#[tokio::test]
async fn failed_reconnect_clears_state() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;
        // Serve the cache fill so the client has data to lose.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // The client reconnects to the same listener; accept that
        // connection and close it immediately → EOF during negotiation.
        if let Ok((_sock2, _)) = listener.accept().await {
            // Dropping the accepted socket right away sends FIN/RST.
        }
        // Keep the first socket alive briefly so the client's connect()
        // itself succeeds and the failure happens in negotiation.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.get_controller_data(DeviceId(7)).await.unwrap();
    assert!(client.cached(DeviceId(7)).is_some());
    assert!(!client.device_ids().is_empty());

    // Reconnect against a server that kills the connection mid-negotiation.
    let err = client.reconnect().await.unwrap_err();
    assert!(
        matches!(err, Error::Io(_) | Error::Timeout(_)),
        "got {err:?}"
    );

    // All server-derived state must be invalidated, not just the conn.
    assert!(
        client.cached(DeviceId(7)).is_none(),
        "cache survived a failed reconnect"
    );
    assert!(client.cached_all().next().is_none());
    assert!(client.device_ids().is_empty());
    assert_eq!(client.server_flags(), 0);
    let _ = server.await;
}

/// `close()` must shut the connection down deterministically: the peer
/// sees EOF (FIN) rather than an eventual drop-timeout close.
#[tokio::test]
async fn close_shuts_down_deterministically() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![]).await;
        // The client closes; the server must observe EOF.
        let mut buf = [0u8; 1];
        let read = tokio::time::timeout(std::time::Duration::from_secs(2), sock.read(&mut buf))
            .await
            .expect("close() must send FIN within 2s")
            .unwrap();
        assert_eq!(read, 0, "close() must send FIN");
    });

    let client = Client::connect(addr).await.unwrap();
    client.close().await.unwrap();
    server.await.unwrap();
}

/// Dropping a `Client` without `close()` must still stop the reader task
/// and close the socket — no task or fd may outlive the owner. The
/// `Connection::drop` aborts the reader and drops the write half; the
/// server observes EOF.
#[tokio::test]
async fn drop_client_stops_reader_task() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![]).await;
        // The client is dropped; the server must observe EOF.
        let mut buf = [0u8; 1];
        let read = tokio::time::timeout(std::time::Duration::from_secs(2), sock.read(&mut buf))
            .await
            .expect("drop(Client) must close the connection within 2s")
            .unwrap();
        assert_eq!(read, 0, "drop(Client) must close the socket");
    });

    let client = Client::connect(addr).await.unwrap();
    drop(client);
    server.await.unwrap();
}

// Protocol-hardening regression tests.

/// A data request answered with a bare OK Ack (no payload) must fail with
/// `EmptyAckForDataRequest` instead of resolving with an empty payload the
/// caller would misparse.
#[tokio::test]
async fn empty_ok_ack_for_data_request_fails() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // Read RequestControllerData(7) and answer with a bare OK Ack.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut ack_payload = [0u8; 8];
        ack_payload[0..4].copy_from_slice(&PacketId::RequestControllerData.as_raw().to_le_bytes());
        ack_payload[4..8].copy_from_slice(&0u32.to_le_bytes()); // status OK
        send_packet(&mut sock, PacketId::Ack, DeviceId(7), &ack_payload).await;

        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client
        .conn
        .set_timeout(std::time::Duration::from_millis(500));
    let err = client.get_controller_data(DeviceId(7)).await.unwrap_err();
    assert!(
        matches!(err, Error::Protocol(ProtocolError::EmptyAckForDataRequest)),
        "got {err:?}"
    );
    let _ = server.await;
}

/// Empty search needles must return `None` instead of matching everything.
#[tokio::test]
async fn empty_search_needles_match_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;
        // Serve the cache fill.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.get_controller_data(DeviceId(7)).await.unwrap();
    assert_eq!(client.find_by_name_contains("").await.unwrap(), None);
    assert_eq!(client.find_by_serial("").await.unwrap(), None);
    let _ = server.await;
}

/// A server list that only *reorders* the same device IDs must not clear
/// the cache (set comparison, not vector comparison).
#[tokio::test]
async fn reordered_device_list_keeps_cache() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(1), DeviceId(2)]).await;

        // Fill the cache.
        for id in [1u32, 2] {
            let (h, _) = read_one_packet(&mut sock).await;
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            let data = mock_controller(id);
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            send_packet(
                &mut sock,
                PacketId::RequestControllerData,
                DeviceId(id),
                &payload,
            )
            .await;
        }

        // Same devices, reordered.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerCount);
        let mut w = ByteWriter::new();
        ControllerList {
            device_ids: vec![DeviceId(2), DeviceId(1)],
        }
        .serialize(&mut w)
        .unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerCount,
            DeviceId(0),
            &payload,
        )
        .await;

        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.sync_controllers().await.unwrap();
    client.refresh_device_ids().await.unwrap();
    assert_eq!(client.device_ids(), &[DeviceId(2), DeviceId(1)]);
    assert!(
        client.cached(DeviceId(1)).is_some() && client.cached(DeviceId(2)).is_some(),
        "reordered list must not clear the cache"
    );
    let _ = server.await;
}

/// resize_zone must reject a new_size outside the
/// zone's leds_min..=leds_max bounds client-side, before anything hits the
/// wire. Fails without client-side validation (packet would be sent).
#[tokio::test]
async fn resize_zone_rejects_out_of_range_size() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // Auto-fetch by resize_zone: zone with leds_min=1, leds_max=3.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut data = mock_controller(7);
        data.zones[0].flags = crate::consts::zone_flag::MANUALLY_CONFIGURABLE_SIZE;
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // No ResizeZone packet may follow — the client must reject locally.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    let err = client.resize_zone(DeviceId(7), 0, 99).await.unwrap_err();
    assert!(
        matches!(err, Error::Protocol(ProtocolError::OutOfRange { .. })),
        "expected OutOfRange, got {err:?}"
    );
    let _ = server.await;
}

/// A *negative* new_size must be rejected with
/// OutOfRange whose diagnostics do not lie — `value` must not be the
/// unsigned_abs() of the negative input (the old code reported 1 for
/// -1, indistinguishable from a legitimate resize to 1 LED). The
/// rejection happens before any wire traffic.
#[tokio::test]
async fn resize_zone_rejects_negative_size_with_honest_diagnostics() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // Auto-fetch by resize_zone: zone with leds_min=1, leds_max=3.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut data = mock_controller(7);
        data.zones[0].flags = crate::consts::zone_flag::MANUALLY_CONFIGURABLE_SIZE;
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // No ResizeZone packet may follow — the client must reject locally.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    let err = client.resize_zone(DeviceId(7), 0, -1).await.unwrap_err();
    match err {
        Error::Protocol(ProtocolError::NegativeValue { field, value }) => {
            assert_eq!(field, "new_size");
            // The diagnostic must carry the actual signed input, not a
            // sanitized stand-in (the old code reported either the
            // absolute value or a self-contradictory OutOfRange { 0 }).
            assert_eq!(value, -1, "the negative value must be reported verbatim");
        }
        other => panic!("expected NegativeValue, got {other:?}"),
    }
    let _ = server.await;
}

/// `set_request_timeout` must survive a
/// `reconnect`. Before the fix, reconnect spawned a fresh Connection
/// that snapshotted the stream's default 5s deadline, silently
/// discarding the user's setting.
#[tokio::test]
async fn reconnect_preserves_request_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Minimal server: answer the handshake, then drop the connection so
    // reconnect has to establish a new one.
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![]).await;
            // Read until EOF, then hang up.
            let mut buf = [0u8; 64];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(200), sock.read(&mut buf))
                    .await;
            drop(sock);
        }
    });

    let mut client = Client::connect(addr).await.unwrap();
    let custom = std::time::Duration::from_millis(1234);
    client.set_request_timeout(custom);

    client.reconnect().await.unwrap();
    assert_eq!(
        client.conn.timeout, custom,
        "reconnect must restore the user-configured request timeout"
    );

    server.abort();
}

/// set_led must reject an out-of-range LED index
/// client-side. The mock controller has 3 LEDs; index 42 must fail with
/// OutOfRange without touching the wire.
#[tokio::test]
async fn set_led_rejects_out_of_range_index() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;

        // No UpdateSingleLed packet may follow.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    let err = client
        .set_led(DeviceId(7), 42, Color::new(1, 2, 3))
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Protocol(ProtocolError::OutOfRange { .. })),
        "expected OutOfRange, got {err:?}"
    );
    let _ = server.await;
}

/// An `Event::Lagged` marker must mark every cached device stale
/// (audit 1.2): the bounded event queue is drop-oldest, so a dropped
/// `SignalUpdate`/error-`Ack` can leave an optimistic cache update
/// unconfirmed; the marker forces layout-dependent methods to re-fetch
/// instead of trusting a possibly-wrong cache. Regression guard: without
/// the `Event::Lagged` arm in `apply_server_state`, the stale set stays
/// empty and this test fails.
#[tokio::test]
async fn lagged_event_marks_cached_devices_stale() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // Serve the controller-data fetch so the cache is populated, then
        // wait until the client has consumed the reply (the next packet on
        // the wire is its next request) before flooding — otherwise the
        // flood races the cache population.
        let (h, _) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let data = mock_controller(7);
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        send_packet(
            &mut sock,
            PacketId::RequestControllerData,
            DeviceId(7),
            &payload,
        )
        .await;
        // Give the client a moment to consume the reply and warm its
        // cache before the flood starts (the flood must not race the
        // controller-data delivery).
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        // Flood the queue past its capacity with valid DetectionProgress
        // events (each is a real event that counts toward the queue); the
        // overflow materializes an Event::Lagged marker. Unknown packet
        // IDs are dropped as opaque strays and would not overflow at all.
        // NOTE: DetectionProgress expects `data_size, percent, len, msg`;
        // send a well-formed minimal event per iteration.
        for i in 0..1100u32 {
            let mut w = ByteWriter::new();
            w.write_u32(0); // data_size (mismatch tolerated + logged)
            w.write_u32(i); // percent
            w.write_u16(1); // message length (1 = just the NUL)
            w.write_u8(b'\0');
            let payload = w.into_bytes();
            let hdr = Header::new(
                PacketId::DetectionProgressChanged,
                DeviceId(0),
                payload.len() as u32,
            );
            sock.write_all(&hdr.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client.get_controller_data(DeviceId(7)).await.unwrap();
    assert!(!client.is_stale(DeviceId(7)));

    // Drain events (poll_events applies server state) until the Lagged
    // marker has been seen. The flood is sent immediately after the
    // controller-data reply, so it may already be queued (or partly
    // consumed) by the time polling starts — drain everything the queue
    // holds first, then wait for the trailing marker with a deadline.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let events = client.poll_events();
        if events.iter().any(|e| matches!(e, Event::Lagged { .. })) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Lagged marker never arrived (last poll drained {} events)",
            events.len()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        client.is_stale(DeviceId(7)),
        "a Lagged marker must mark cached devices stale"
    );
    let _ = server.await;
}

/// `set_device_specific_zone_configuration` must leave the cache with a
/// per-zone "manually configured" marker and a stale layout mark
/// (audit 3.4): the comment promised the marker, the code did not set
/// it, and a layout-dependent consumer could otherwise trust a cache
/// that never saw the server's confirmation. Regression guard: without
/// the flag/stale update in config.rs, both assertions fail.
#[tokio::test]
async fn zone_device_specific_config_marks_zone_and_stale() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        mock_handshake(&mut sock).await;
        mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

        // Auto-fetch on cache miss.
        let mut buf = [0u8; 16];
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestControllerData);
        let mut data = mock_controller(7);
        data.flags = crate::consts::controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC;
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let payload = w.into_bytes();
        let resp = Header::new(
            PacketId::RequestControllerData,
            DeviceId(7),
            payload.len() as u32,
        );
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();

        // SetDeviceSpecificZoneConfiguration.
        let (h, payload) = read_one_packet(&mut sock).await;
        assert_eq!(h.packet_id, PacketId::SetDeviceSpecificZoneConfiguration);
        assert_eq!(h.device_id, DeviceId(7));
        assert!(!payload.is_empty());
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    });

    let mut client = Client::connect(addr).await.unwrap();
    client
        .set_device_specific_zone_configuration(DeviceId(7), 0, r#"{"key":1}"#)
        .await
        .unwrap();
    let cached = client.cached(DeviceId(7)).unwrap();
    assert!(
        cached.zones[0].flags & crate::consts::zone_flag::MANUALLY_CONFIGURED_DEVICE_SPECIFIC != 0,
        "zone must carry the manually-configured marker after a successful write"
    );
    assert!(
        client.is_stale(DeviceId(7)),
        "the descriptor must be marked stale so a fresh fetch reconciles it"
    );
    let _ = server.await;
}
