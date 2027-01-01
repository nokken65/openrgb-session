# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keep-a-changelog.org/),
and this project follows [Conventional Commits](https://www.conventionalcommits.org/).

## [0.3.0] - 2027-01-01

### 🚀 Features

- **session**: Report profile-load confirmation status [**breaking**]
- **test-utils**: Serve profile and settings admin packets

### 🐛 Bug Fixes

- **session**: Export I2cBusInfo from the crate root

### 📚 Documentation

- Add changelog for v0.2.0

### 🧪 Testing

- Pin ModeData serde JSON shape

### ⚙️ Miscellaneous Tasks

- Release v0.3.0

## [0.2.0] - 2026-12-31

### 🚀 Features

- **admin**: Surface network-unwritable settings sections

### 🚜 Refactor

- Use is_multiple_of for modulo checks

### 📚 Documentation

- **readme**: Add crates.io and docs.rs badges
- Add CHANGELOG.md and git-cliff configuration
- **readme**: Add cargo add install snippet

### ⚙️ Miscellaneous Tasks

- Release v0.2.0

### 💼 Other

- Add dependabot config for cargo and github-actions
- **deps**: Bump tokio from 1.53.5 to 1.55.0
- **deps**: Bump criterion from 0.7.0 to 0.8.2
- **deps**: Bump proptest from 1.8.0 to 1.12.0
- **deps**: Bump actions/checkout from 5 to 7
- Bump MSRV to 1.88 [**breaking**]

## [0.1.0] - 2026-12-30

### 🚀 Features

- **client**: Architectural improvements and search optimization
- **color**: Support #RGB short hex form in Color::from_hex
- **events**: Add flat SignalUpdatePayload enum for signal events
- **settings**: Typed get_settings_typed<T> behind serde feature
- **consts**: Typed DeviceType enum with From<i32>/Into<i32>
- **modes**: Validate ModeData speed/brightness ranges on serialize
- **fingerprint**: Version fingerprints with v<N>: prefix
- **client**: Unify auto-ACK dispatch, route error-Acks, buffer handshake events
- **client**: Reader-task architecture via Connection
- **events**: Drop-oldest event queue with Lagged marker
- **client**: Unified cache policy with automatic SignalUpdate application
- **client**: Stale-layout tracking for resize_zone + set_all_leds safety
- **client**: Load_profile_and_refresh waits for confirmation, no forced custom mode
- **client**: Reconnect state invalidation + graceful close()
- **client**: Add public set_request_timeout API
- Mark Error/ProtocolError/ClientError as non_exhaustive [**breaking**]
- Migrate to session actor architecture [**breaking**]
- **session**: Make SessionConfig constructible from external crates
- UpdateMode echo, DeviceFailure, frame size limit [**breaking**]
- Fan-out events via event_stream; bounded close [**breaking**]

### 🐛 Bug Fixes

- Critical response-matching, read-deadline, and overflow fixes [**breaking**]
- **examples**: Guard rainbow frame print against frame 0
- **client**: Cache policy consistency
- Reconnect DNS re-resolution, error message, docs, CI [**breaking**]
- **client**: Request deadline + duplicate-slot guard, handshake timeout, cache eviction
- **stream**: Set TCP_NODELAY after keepalive to avoid option reset
- **connection**: Critical lifecycle fixes
- **client**: Fingerprint collisions no longer evict live devices
- **protocol**: Protocol hardening [**breaking**]
- Data_size validation, string serialization consolidation
- Queue close on drop, Lagged accumulation, cache clearing
- Parse error logging, gitignore, overflow warnings, HSV docs
- **client**: Bound event queue length under sustained overflow
- **client**: Clear in-flight table on reader death
- **events**: Align SignalUpdate data_size check with self-inclusive convention
- **connection**: Poison in-flight key on timeout to prevent late reply misrouting
- **connection**: Add write deadlines on all write paths
- **client**: Validate geometry/addressing bounds before sending
- **protocol**: Replace as-casts with checked casts in serializers
- **protocol**: ModeData range validation order + parse-time clamping
- **protocol**: Reject strings with internal NUL at parse time
- **protocol**: MatrixMap checked_mul + corrected entry-limit docs
- Precise error diagnostics — InvalidLength, NegativeValue, ServerRejected details [**breaking**]
- **client**: Apply_server_state uses PacketId enum + updates server_flags
- Add ClientError::NoLeds for legitimately empty controllers instead of a misleading StaleCache error
- Restore the taken command buffer on write errors instead of dropping it
- Mark SignalUpdatePayload non_exhaustive
- **protocol**: Device_info/plugin parsers validate data_size
- Resolve fingerprint collisions deterministically during resync — smallest device ID wins
- Delegate parse_server_name to the shared NUL-terminated parser; derive Debug for ByteReader
- **events**: Doctest match arm for non_exhaustive SignalUpdatePayload
- **connection**: Poison connection on write failure to prevent framing desync
- **connection**: Poison on write cancellation, tombstone timed-out slots, preserve Lagged counts
- **config**: Strict u32-domain bounds check in resize_zone
- **client**: Preserve set_request_timeout across reconnect
- **color**: Sanitize non-finite inputs in from_hsv/lerp
- **protocol**: Check profile data_size and guard ControllerList count
- Make ModeData clamp observable and verify string NUL rejection in proptest
- **connection**: Poison on write_raw I/O error; skip auto-ack when poisoned
- **connection**: Tombstone cancelled slots and bound tombstone lifetime with TTL
- Minor robustness fixes across connection and event queue
- Minor parser and color-policy cleanups
- Request-deadline tombstones, event-queue guards, parser cleanups
- Reader diagnostics, Lagged resync, config marker, docs
- UpdateLeds wire format and auto-ACK payload
- Persistent framing, in-place socket state, actor lifecycle
- Descriptor auto-fetch + usable snapshot after connect
- Connect/handshake deadlines, real first-connect errors, error-Ack matching
- Freshness enforcement, UPDATELEDS apply, Lagged delivery
- Write-deadline fault, handshake replay, atomic resync, no-skip publish, bounded command channel
- Protocol-conformance and dead-code cleanup [**breaking**]
- Docs/hygiene, LED single-serialization, latency docs, live-test guarantee [**breaking**]
- Connect API hardening and deterministic snapshot
- **msrv**: Restore 1.81 CI by pinning edition-2024 deps in the lock
- **protocol**: Lossy UTF-8, HSV precision, matrix cap, packet tables
- **session**: Auto-ACK no longer written inline in the read loop
- **session**: Stray-Ack attribution — back-to-back same-kind requests no longer cross-match (found via live flake)
- **protocol**: Keep inverted mode ranges as declared by the server
- **session**: Make the actor's lifecycle honestly observable
- **session**: Make the handshake budget configurable and the client name safe
- **session**: Fetch descriptors before mode ops and gate flash saves
- **session**: Close the profile-confirmation race and batch the re-fetch
- **session**: Report per-device descriptor failures and pin protocol constants to the SDK [**breaking**]
- **session**: Bound batch and drain passes with total budgets; tame reconnect backoff
- Lenient parsers for mangled strings; resync commits partially [**breaking**]
- **session**: DeviceChanges::is_empty accounts for failed devices
- **session**: Keep queued frames out of the replaced session
- **protocol**: Cap parser preallocation by minimum wire bytes per record, and odds and ends
- **session**: The reply wait no longer starves write commands
- **session**: The reply Ack is consumed inside the wait, not guessed
- **session**: The fault cause reaches the caller; mode marks are FIFO
- **session**: Request budgets start before the send phase
- **session**: Resync keeps descriptors by fingerprint, not by ID
- **session**: Publish the snapshot at visibility boundaries, not inside mutation batches
- Five breaking public-API fixes in one pass [**breaking**]
- **session**: Zone and single-LED records coalesce per target instead of piling up in a FIFO
- **session**: Handshake reads under the configured frame limit, not the wire limit
- Close() takes &self and is idempotent [**breaking**]
- **examples**: Slice the frame to each device's own LED count
- **session**: EventStream survives actor death; single list of write-only commands
- **session**: ErrorInvalidId invalidates the ID entry; fingerprint queries are no longer deferred
- Make is_local_client a synchronous accessor [**breaking**]
- **session**: ErrorInvalidId eviction also catches UpdateMode rejections and clears the mode queue
- **session**: Drain the EventStream buffer before checking the dead flag
- **session**: Single accounting of inbound bytes — next_frame plus the handshake
- **session**: Replace the panic on command routing with safe handling
- **protocol**: Reject negative zone_idx in device-specific zone configuration at serialize time
- **session**: Report InvalidLength, not a fabricated version, on a malformed negotiation reply
- **protocol**: Accumulate zone LED counts in u64 [**breaking**]
- **session**: Log search completeness-sync session failures
- **protocol**: Keep writers atomic when data_size overflows u32
- **actor**: Report the effective write budget in WriteTimeout faults
- **protocol**: Raise MAX_PACKET_SIZE to the SDK's 8 MiB default
- **examples**: Subscribe to log events before requesting the buffer
- **session**: Propagate descriptor-batch session errors on connect
- **actor**: Keep evicted descriptor in retired on cache-mutating rejection

### 🚜 Refactor

- **client**: Modularize client, rename OpenRgbClient to Client [**breaking**]
- **device_info**: I2c_bus_info returns a named I2cBusInfo struct
- **protocol**: Move Color and its impl into src/protocol/color.rs
- **api**: Unify zone_idx as i32, add PluginIndex newtype [**breaking**]
- Dead surface removed; deferred items documented [**breaking**]
- Connection module is pub(crate) — no doc links to hidden type [**breaking**]
- **protocol**: Remove try_into().unwrap() from Header::parse
- Lower ProtocolStream send/write_raw to pub(crate) [**breaking**]
- **session**: Shared cancel-safe framer
- **protocol**: ByteWriter::write_data_size_prefixed
- **session**: Split actor.rs into a directory module; extract pure data types
- **session**: Route every outbound frame through one bounded drain
- **session**: Close the raw-send escape hatch and mark public types non_exhaustive [**breaking**]
- Split LED colors out of ControllerData into their own map [**breaking**]
- Pull the data_size policy into one helper with an explicit strictness on the parser [**breaking**]
- **session**: Fingerprint mirror in the actor, close budget from config, and odds and ends
- **session**: Replace literal header size with HEADER_SIZE
- **protocol**: Use explicit indexing for the declared-size read
- **session**: Remove the unused SessionError alias [**breaking**]
- **actor**: Dedupe scripted-server handshake in tests
- **session**: Drop unreachable FaultStats re-export [**breaking**]

### 📚 Documentation

- Document all public items and enable missing_docs lint
- **command**: Bound the Command::clear reuse example loop
- NaN behavior for Color::from_hsv/lerp + serde error-chain loss
- Fix all 13 rustdoc warnings (links to private items, redundant targets)
- Remove duplicate doc summaries and stale header.rs comment
- Add Connection semantics section to README
- Strip dangling internal references from comments
- **ci**: Drop a dangling internal reference from the audit job comment
- **readme**: Disclose that the entire codebase is AI/LLM-generated
- Strip dangling internal references from connection.rs comments
- Fix broken and private intra-doc links
- Consistency contract, stale docs refresh, design dispositions
- Remove internal planning-document references from comments
- Stop claiming DeviceListUpdated is applied to state
- Fix desyncs from actual behavior, and refresh examples
- Name the concrete model in the AI-generation note — Qwen4-35B-A3B-UD-Q4_K_XL
- The cached view of searches, zone-record validation, retired-store bound
- Resolve desyncs — PendingWrite, the serialization invariant, timeouts, retired store
- Pin tokio for MSRV users; honest comment about the envelope
- Make the flag-name comment self-contained
- **session**: Make the TCP_NODELAY-ordering rationale self-contained
- Remove the duplicated auto-reconnect bullet
- List settings and plugin coverage in the live-tests blurb
- **validation**: Correct the validate() checks-performed list
- **readme**: List close and load_profile in the features table
- Fix two doc-comment typos
- **actor**: Make serve_command_while_waiting doc precise
- **session**: Remove unpaired paren in snap() doc
- **events**: Parse_event routes in the actor, not the client handle
- **readme**: Drop unpublished badges, add resilience and i686 notes
- **readme**: Add CI and MSRV badges, link license badge to LICENSE

### ⚡ Performance

- Eliminate intermediate allocations in hot paths
- **client**: Fingerprint index for O(1) find_by_fingerprint, shared fetch path
- Buffer reuse and framing improvements
- **session**: ArcSwap for the COW snapshot
- **session**: Pipelined descriptor fetches

### 🎨 Styling

- Apply rustfmt to golden-vector test

### 🧪 Testing

- **live**: Drop global lock from read-only live tests so they run in parallel
- **utils**: Log MockServer connection errors instead of silently dropping them
- **proptest**: Generate ModeData with sane ranges and in-range values
- Hostile-input proptests, CI matrix, mock-server parity
- **protocol**: Add golden-vector byte lock-down tests for data_size convention
- **proptest**: Add extended generators for internal NUL, inverted ranges, MatrixMap boundary
- **client**: Add compile-time Send+Sync assertions for Client/Command/Event
- **stream**: Add regression for abrupt peer death mid-frame
- **benches**: Criterion benchmarks for parser and actor
- **protocol**: Make oversized-count guard test 32-bit aware
- **live**: Add visual eyeball tests with zone-mode reset
- **downstream**: Pin the descriptor round-trip and EventStream/Snapshot shapes
- A rejected Ack for a cache-mutating packet evicts the cache entry
- **live**: Subscribe to detection events before triggering the rescan
- **actor**: Cover UpdateMode Ack FIFO patch at unit level

### ⚙️ Miscellaneous Tasks

- Initial commit
- Remove generated repomix output dump
- Docs/hygiene pass
- Untrack the internal development notes directory, ignore it
- Exclude AGENTS.md from version control
- Ignore local notes/ directory
- Ignore the reviews/ directory
- Cosmetics for examples and test helpers
- **examples**: Drop dead first_section_value in device_info

### 💼 Other

- Add i686 target matrix and non-blocking cast_possible_truncation report
- Add blocking cargo-audit job for dependency advisories
- Enable -W cast_possible_truncation in the non-blocking report
- The mode generator sometimes inverts the min/max range
- Drop the finding-ID prefix from the audit job comment
- Make the cast-report comment self-contained
- Rename crate to openrgb-session [**breaking**]
- Install gcc-multilib for i686 test job
- Bump actions/checkout to v5

