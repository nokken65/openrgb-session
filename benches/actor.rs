//! Criterion benchmark for session-actor throughput:
//! a full client→actor→mock-server→actor→client request/response
//! round trip (`RequestControllerData`).
//!
//! The mock server lives behind the `test-utils` feature, so without it
//! the benchmark target still compiles (CI runs `--no-default-features
//! --all-targets`) but measures nothing.
//!
//! Run with `cargo bench --features test-utils`.

use criterion::{criterion_group, criterion_main, Criterion};

#[cfg(feature = "test-utils")]
fn bench_actor_roundtrip(c: &mut Criterion) {
    use openrgb_rs_helper::{
        test_utils::MockServer, Client, ControllerData, DeviceId, SessionConfig,
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(MockServer::start()).unwrap();
    rt.block_on(
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("Bench", 100)),
    );
    let mut cfg = SessionConfig::default();
    cfg.addr = server.addr().into();
    let client = rt.block_on(Client::connect_with(cfg)).unwrap();

    // Warm-up: first request pays one-time costs (snapshot publish, ...).
    rt.block_on(client.controller_data(DeviceId(1))).unwrap();

    c.bench_function("actor/controller_data_roundtrip", |b| {
        b.to_async(&rt).iter(|| client.controller_data(DeviceId(1)));
    });

    let _ = rt.block_on(client.close());
    rt.block_on(server.shutdown());
}

#[cfg(not(feature = "test-utils"))]
fn bench_actor_roundtrip(_c: &mut Criterion) {
    eprintln!(
        "actor bench skipped: this build lacks the `test-utils` feature, \
         so there is no MockServer to benchmark against"
    );
}

criterion_group!(benches, bench_actor_roundtrip);
criterion_main!(benches);
