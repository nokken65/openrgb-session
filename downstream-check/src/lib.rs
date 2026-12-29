//! API contract check from an external crate's perspective.
//!
//! Everything here must keep compiling: it pins the shapes downstream
//! code relies on (config construction, handle types, error trait
//! impls). A break here is a breaking change for users, even when the
//! in-crate test suite stays green. `#[non_exhaustive]` rules only
//! apply across crate boundaries, so in-crate tests of the library
//! cannot catch this class of breakage.

#[cfg(test)]
mod api_contract {
    use openrgb_rs_helper::{Addr, Client, Error, SessionConfig};
    use std::time::Duration;

    fn assert_send_sync<T: Send + Sync>() {}

    /// The config must be constructible without a struct literal:
    /// `#[non_exhaustive]` forbids literals outside the defining crate,
    /// so `new` + `with_*` (or field assignment) are the only public ways.
    #[test]
    fn config_is_constructible_externally() {
        let cfg = SessionConfig::new("127.0.0.1:6742")
            .with_client_name("downstream-check")
            .with_client_flags(0)
            .with_connect_timeout(Duration::from_secs(1))
            .with_handshake_timeout(Duration::from_secs(2))
            .with_request_timeout(Duration::from_secs(7))
            .with_batch_timeout(Duration::from_secs(8))
            .with_write_timeout(Duration::from_secs(3))
            .with_drain_timeout(Duration::from_secs(9))
            .with_event_capacity(16)
            .with_command_capacity(4)
            .with_auto_reconnect(false);
        assert_eq!(cfg.addr.as_str(), "127.0.0.1:6742");
        assert_eq!(cfg.request_timeout, Duration::from_secs(7));
        assert!(!cfg.auto_reconnect);

        // A `SocketAddr` works as well as a string.
        let socket: std::net::SocketAddr = "127.0.0.1:6742".parse().unwrap();
        let cfg = SessionConfig::new(socket);
        assert_eq!(cfg.addr.as_str(), "127.0.0.1:6742");
        let cfg = SessionConfig::new(Addr::new("host.example:6742"));
        assert_eq!(cfg.addr.as_str(), "host.example:6742");

        // Direct field mutation stays public API too.
        let mut cfg = SessionConfig::default();
        cfg.addr = "192.168.0.5:6742".into();
        cfg.request_timeout = Duration::from_secs(11);
        assert_eq!(cfg.addr.as_str(), "192.168.0.5:6742");
        assert_eq!(cfg.request_timeout, Duration::from_secs(11));
    }

    /// Handles are shareable across tasks, and the error type is a real
    /// `std::error::Error` (boxed interop, `anyhow`, ...).
    #[test]
    fn public_types_are_send_sync_and_error() {
        assert_send_sync::<Client>();
        assert_send_sync::<SessionConfig>();
        fn _assert_error_impl<E: std::error::Error>() {}
        _assert_error_impl::<Error>();
    }

    /// The wire round-trip through the *public* surface: build a
    /// descriptor, serialize it with colors as a separate argument,
    /// parse it back, compare. When live LED colors were split out of
    /// the descriptor, `serialize` and `parse` both changed shape at
    /// once — exactly the class of change that compiles green in-crate
    /// yet breaks downstream callers. This pins both halves from
    /// outside, including the `(descriptor, colors)` pair `parse`
    /// returns.
    #[test]
    fn controller_data_roundtrip_via_public_api() {
        use openrgb_rs_helper::protocol::{ByteReader, ByteWriter};
        use openrgb_rs_helper::{
            Color, ColorMode, ControllerData, LedData, ModeData, ZoneData, ZoneSegment, ZoneType,
        };

        let original = ControllerData {
            device_type: 5,
            name: "Roundtrip Keyboard".to_string(),
            vendor: "Mock".to_string(),
            description: "Descriptor for the round-trip check".to_string(),
            version: "1.0".to_string(),
            serial: "SN-0001".to_string(),
            location: "usb:001".to_string(),
            active_mode: 0,
            modes: vec![ModeData {
                name: "Static".to_string(),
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
                colors: vec![Color::new(255, 0, 0)],
            }],
            zones: vec![ZoneData {
                name: "Zone".to_string(),
                zone_type: ZoneType::Linear,
                leds_min: 1,
                leds_max: 8,
                leds_count: 2,
                matrix: None,
                segments: vec![ZoneSegment {
                    name: "Seg".to_string(),
                    segment_type: 0,
                    start_idx: 0,
                    leds_count: 2,
                    matrix: None,
                    flags: 0,
                }],
                flags: 0,
                active_mode: -1,
                modes: vec![],
                display_name: String::new(),
            }],
            leds: vec![LedData {
                name: "Logo".to_string(),
            }],
            led_display_names: vec!["Key A".to_string()],
            flags: 0,
            display_name: "KB".to_string(),
            configuration: String::new(),
        };
        let colors = vec![Color::new(255, 1, 2), Color::new(3, 254, 0)];

        let mut w = ByteWriter::new();
        original.serialize(&colors, &mut w).unwrap();
        let bytes = w.into_bytes();

        let mut r = ByteReader::new(&bytes);
        let (parsed, parsed_colors) = ControllerData::parse(&mut r).unwrap();
        assert!(r.is_empty(), "trailing {} bytes", r.remaining());
        assert_eq!(parsed, original);
        assert_eq!(parsed_colors, colors);
    }

    /// Pins the event-stream shape: `event_stream()` hands back an
    /// `EventStream` whose `next` is an async method resolving to
    /// `Result<Event, Error>`. Never called — the *type* is what's
    /// checked, not the execution (no session needed).
    #[allow(dead_code)]
    async fn event_stream_next_shape(client: &Client) {
        use openrgb_rs_helper::Event;
        let mut stream = client.event_stream();
        let _ev: Result<Event, Error> = stream.next().await;
    }

    /// The snapshot's public surface stays destructurable with every
    /// field's type intact, and the accessors keep their shapes.
    #[test]
    fn snapshot_fields_and_accessors() {
        use openrgb_rs_helper::{DeviceId, Snapshot};
        let snap = Snapshot::empty();
        // Exhaustive destructuring pins every field name and type; a
        // renamed, retyped or removed field fails here.
        let Snapshot {
            ids,
            controllers,
            colors,
            freshness,
            server_flags,
            generation,
        } = snap.clone();
        assert!(ids.is_empty());
        assert!(controllers.is_empty());
        assert!(colors.is_empty());
        assert!(freshness.is_empty());
        assert_eq!(server_flags, 0);
        assert_eq!(generation, 0);

        assert!(snap.controller(DeviceId(1)).is_none());
        assert!(snap.colors(DeviceId(1)).is_none());
        assert!(snap.freshness(DeviceId(1)).is_none());
        assert!(!snap.layout_available(DeviceId(1)));
    }

    /// The resync diff types stay `Clone + PartialEq + Eq`, and
    /// `DeviceChanges` stays constructible via `Default` (both are
    /// `#[non_exhaustive]`, so struct literals are forbidden outside
    /// the crate). Field reads pin the field types.
    #[test]
    fn resync_diff_types_keep_their_shapes() {
        use openrgb_rs_helper::{DeviceChanges, DeviceFailure, DeviceFingerprint, DeviceId};
        fn assert_clone_eq_default<T: Clone + PartialEq + Eq + Default>() {}
        assert_clone_eq_default::<DeviceChanges>();
        fn assert_clone_eq<T: Clone + PartialEq + Eq>() {}
        assert_clone_eq::<DeviceFailure>();

        let changes = DeviceChanges::default();
        assert!(changes.is_empty());
        let _: &Vec<DeviceFingerprint> = &changes.added;
        let _: &Vec<DeviceFingerprint> = &changes.removed;
        let _: &Vec<(DeviceFingerprint, DeviceId, DeviceId)> = &changes.id_changed;
        let _: &Vec<DeviceFingerprint> = &changes.unchanged;
        let _: &Vec<DeviceFailure> = &changes.failed;

        // Field access on a `#[non_exhaustive]` type stays public.
        for f in &changes.failed {
            let _: DeviceId = f.device;
            let _: &String = &f.message;
        }
    }
}
