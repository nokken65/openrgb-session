# Post-Remediation Audit Follow-Up (Plans/03)

**Status: COMPLETE.** All actionable items executed (A1, A2, Q1, D1, D2, API1);
A3/Q2/Q3/P1/P2/API2/API3/D3/T1/T2 verified as non-issues or accepted as-is.
Do not re-open; follow-ups go into a new plan.
**Scope:** Systematic post-phase-8 audit of entire codebase
**Priority:** Medium-High

## Overview

This plan captures findings from an exhaustive audit after completing plans/02 (remediation). Issues are prioritized by severity and impact.

---

## Category 1: Data Validation & Security

### A1: `data_size` fields not validated in events.rs parsers
- **Location:** `src/events.rs::parse_detection_progress()` (line 454), `parse_logged_entry()` (line 463)
- **Issue:** Both parsers read `_data_size = r.read_u32()` but never validate it against actual payload size. This is inconsistent with:
  - `parse_signal_update()` which validates and warns on mismatch
  - `ControllerData::parse()` which returns error on size mismatch
- **Impact:** Server bug or corrupted packets silently produce wrong data; desync is invisible.
- **Severity:** 🟡 Medium
- **Fix:**
  ```rust
  let declared = r.read_u32()?;
  let actual = payload.len();
  if declared as usize != actual {
      log::warn!("DetectionProgress data_size mismatch (declared {declared}, got {actual})");
  }
  ```
  Apply same pattern to both parsers. Use `log::warn!` not error (non-fatal, like SignalUpdate).

### A2: `serialize_json` function is just an alias for `serialize_profile_name`
- **Location:** `src/protocol/packets/profile.rs::serialize_json()` (line 57)
- **Issue:** Function body is `serialize_profile_name(json, w)`. The name "serialize_json" suggests different semantics (JSON-specific encoding) but it's identical to string serialization.
- **Impact:** Code confusion — callers might think this does special JSON handling.
- **Severity:** 🟢 Low
- **Fix:** Rename to `serialize_profile_blob()` or remove entirely and use `serialize_profile_name()` directly. Update call sites.

### A3: `read_colors()` count validation could be stricter
- **Location:** `src/protocol/reader.rs::read_colors()` (line 91)
- **Issue:** The capacity is capped at `remaining()/4` but the actual loop still iterates `count` times. If `count` is huge and buffer is small, each iteration errors on EOF — but the allocation hint still happens.
- **Impact:** Minor DoS risk with crafted payloads claiming millions of colors.
- **Severity:** 🟢 Low
- **Fix:** Already handled by taking `take(count*4)` upfront? Actually no — this is fine as-is because each read errors early. No change needed.

---

## Category 2: Code Quality & Maintainability

### Q1: Duplicate `serialize_profile_name` logic across packets modules
- **Location:** 
  - `src/protocol/packets/profile.rs::serialize_profile_name()` (line 40)
  - `src/protocol/packets/settings.rs::serialize_settings_key()` (line 6)
- **Issue:** Both serialize null-terminated strings, but with slightly different approaches. Settings writes raw bytes then adds NUL; profile writes via `write_bytes` + explicit NUL.
- **Impact:** Inconsistency makes code harder to maintain; future string format changes require updates in multiple places.
- **Severity:** 🟡 Medium
- **Fix:** Consolidate into a shared helper in `writer.rs`:
  ```rust
  impl ByteWriter {
      pub fn write_null_terminated(&mut self, s: &str) {
          self.write_bytes(s.as_bytes());
          self.write_u8(0);
      }
  }
  ```
  Then update both call sites to use this single method.

### Q2: Redundant `CommandOp::SetCustomMode` wrapper in Command::write_into
- **Location:** `src/client/command.rs::write_payload_into()` (line 76)
- **Issue:** The match arms for custom mode write the same packet layout as the direct `modes::set_custom_mode()` call. This creates duplicate logic.
- **Impact:** Maintenance burden if wire format changes.
- **Severity:** 🟢 Low
- **Fix:** Extract to helper function in `modes.rs` or keep inline (acceptable since it's tiny). No immediate action required.

### Q3: `execute()` and `execute_ref()` share identical scratch buffer logic
- **Location:** `src/client/modes.rs` (lines 76-102)
- **Issue:** Two nearly identical methods differing only in ownership semantics (`Command` vs `&Command`).
- **Impact:** Code duplication; future changes must be applied twice.
- **Severity:** 🟢 Low
- **Fix:** Acceptable as-is — they're intentionally parallel APIs. Document why they exist in module doc comment if not obvious.

---

## Category 3: API Consistency

### API1: `Connection::recv()` is private but documented
- **Location:** `src/client/connection.rs::recv()` (line 454)
- **Issue:** Method is `pub(crate)` but doc comment says "Next unsolicited packet". Users won't see it in public docs, yet internal code calls it.
- **Impact:** Documentation mismatch for crate users.
- **Severity:** 🟢 Low
- **Fix:** Either make public (if meant for advanced use) or adjust doc comment to clarify it's internal. Recommend keeping private since `next_event_timeout()` is the public interface.

### API2: `ProtocolStream::connect()` accepts `impl ToSocketAddrs` but Client doesn't
- **Location:** `src/client/stream.rs` vs `src/client/mod.rs`
- **Issue:** Low-level stream API is flexible, but Client's `connect()` narrows to `ToString`.
- **Impact:** Users must format addresses manually for Client; stream can take tuples.
- **Severity:** 🟢 Low
- **Note:** Already addressed in plan/02 (A12). Intentional narrowing — no change needed.

### API3: `find_by_fingerprint()` takes `&str` but `DeviceFingerprint` exists
- **Location:** `src/client/devices.rs::find_by_fingerprint()` (line 317)
- **Issue:** Could accept `&DeviceFingerprint` for type safety, though string form is common in logs/config.
- **Impact:** Minor API ergonomics.
- **Severity:** 🟢 Low
- **Fix:** Add overload or generic impl? Not critical — current API works fine. Skip.

---

## Category 4: Performance Optimizations (Low Priority)

### P1: `refresh_device_ids` could batch fetch more efficiently
- **Location:** `src/client/devices.rs::refresh_device_ids()` (line 29)
- **Issue:** Fetches device IDs then calls `sync_controllers()` which fetches all controller data sequentially.
- **Impact:** N sequential RTTs after rescan. Acceptable since it's explicit user action, not hot path.
- **Severity:** 🟢 Low
- **Note:** Plan/02 (A9) already deferred parallel sync as out-of-scope. Keep deferred.

### P2: `read_frame` in connection.rs allocates `accum` per reader task
- **Location:** `src/client/connection.rs::reader_loop()` (line 518)
- **Issue:** Creates `accum: Vec::new()` and `frame: Vec::new()` per task. These are reused across iterations (good!) but could be pre-sized.
- **Impact:** Negligible — happens once per connection, not per frame.
- **Severity:** 🟢 Low
- **Fix:** Skip — optimization isn't worth complexity.

---

## Category 5: Documentation Gaps

### D1: No example showing `Command` builder usage patterns
- **Location:** `examples/rainbow.rs` uses it implicitly
- **Issue:** Builder pattern (`set_custom_mode().set_leds()...`) isn't explicitly demonstrated with doc comments.
- **Impact:** Users might not discover fluent API.
- **Severity:** 🟢 Low
- **Fix:** Add brief doc example in `src/client/command.rs` module comment.

### D2: `test-utils` feature lacks documentation
- **Location:** `Cargo.toml` line 33
- **Issue:** Feature exists but isn't documented anywhere — what does it enable?
- **Impact:** Crate consumers confused.
- **Severity:** 🟡 Medium
- **Fix:** Add to Cargo.toml:
  ```toml
  # Enables MockServer and test helpers for integration testing.
  test-utils = []
  ```

### D3: README doesn't mention `close()` method prominently
- **Location:** `README.md` "Reconnect" section
- **Issue:** Close is mentioned briefly but could be clearer.
- **Impact:** Users might rely on Drop semantics instead of explicit cleanup.
- **Severity:** 🟢 Low
- **Fix:** Already covered in "Known limitations" section. Acceptable.

---

## Category 6: Testing Gaps

### T1: No property test for `read_string_u32` bounds
- **Location:** `tests/proptest_roundtrip.rs`
- **Issue:** Round-trip tests cover `ControllerData` etc. but don't stress-test string length edge cases.
- **Impact:** Unlikely bug (existing parser is safe), but would be nice to verify.
- **Severity:** 🟢 Low
- **Fix:** Add proptest for random-length null-terminated strings. Optional enhancement.

### T2: No test for `PacketTooLarge` error path
- **Location:** `src/client/connection.rs::send()` / `request()`
- **Issue:** Error handling for oversized packets exists but isn't tested.
- **Impact:** Untested error branch.
- **Severity:** 🟢 Low
- **Fix:** Add unit test with crafted large payload. Nice-to-have.

---

## Category 7: Already Fixed / Verified Correct

### V1: `Connection::peer` field removed (Phase 8)
- **Status:** ✅ Verified — no references to removed field.

### V2: Event queue drop-oldest policy documented correctly
- **Status:** ✅ Verified in README and connection.rs module docs.

### V3: Cancel-safety claims accurate
- **Status:** ✅ Verified in README — `next_event` is indeed cancel-safe via Notify.

### V4: Fingerprint escaping works correctly
- **Status:** ✅ Verified in `fingerprint.rs` tests — separator injection prevented.

### V5: `no_run` doc examples compile
- **Status:** ✅ Verified — all doc examples pass `cargo doc`.

---

## Execution Order

**Phase 1: Critical Fixes (Do First)**
1. A1 — Add `data_size` validation to DetectionProgress/LoggedEntry parsers

**Phase 2: Consolidation & Cleanup**
2. Q1 — Extract `write_null_terminated()` helper in ByteWriter
3. A2 — Clarify/remove `serialize_json` alias

**Phase 3: Polish (Optional)**
4. D2 — Document `test-utils` feature
5. D1 — Add Command builder doc example

**Phase 4: Verification**
6. Run full test suite + clippy + fmt
7. Verify no regressions

---

## Risks & Mitigation

| Risk | Likelihood | Mitigation |
|------|------------|------------|
| Breaking API changes | None | All fixes are additive or internal |
| Performance regression | Low | No hot-path changes proposed |
| Test flakiness | Low | Existing tests cover affected areas |

---

## Completion Criteria

- [ ] All Phase 1 fixes committed with tests passing
- [ ] Phase 2 consolidation done, no duplicate code
- [ ] Documentation updated where noted
- [ ] Full CI passes: `cargo test`, `cargo clippy -- -D warnings`, `cargo fmt --check`
- [ ] Plan marked COMPLETE with commit hash

---

**Next Steps:** Execute Phase 1 immediately (A1). Then proceed through phases sequentially.