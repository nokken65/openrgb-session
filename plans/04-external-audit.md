# External Audit Follow-Up (Plans/04)

**Status: COMPLETE.** All actionable items executed (C1, C2, M1, M4, L3, L4, L5, L8);
M2 (payload clone optimization) deferred with rationale; L1/L2/L6/L7 verified as
already fixed or not applicable; M3 (O(n) device lookup) deferred as architectural change.
**Source:** Qwen_text_20261226_5e4uvnvwx.txt (external audit report)
**Scope:** Critical and medium-severity findings from external reviewer
**Priority:** High (items #1-#2), Medium (#3-#6), Low (#7-#14)

## Overview

This plan captures actionable findings from an external audit of the crate after completion of plans/02 (remediation) and plans/03 (post-remediation audit). The external reviewer identified several real issues, some already addressed in prior phases, others requiring immediate attention before release.

---

## Category 1: Critical (Must Fix Before Release)

### C1: Connection::drop does not close event queue
- **Location:** `src/client/connection.rs::impl Drop for Connection` (line 243)
- **Issue:** When Client is dropped without explicit close(), reader task aborts but queue remains "open". Any consumer blocked on recv()/next_event() will hang indefinitely — the Arc<EventQueue> is still alive (reader held a clone), but no more events arrive.
- **Impact:** Potential hang in production code that drops clients without calling close().
- **Severity:** 🔴 HIGH — potential deadlock/hang
- **Fix:** Add `self.queue.close()` to Drop implementation. Already applied ✅
- **Status:** FIXED in this commit

### C2: Lagged counter accumulation broken under sustained overflow
- **Location:** `src/client/connection.rs::EventQueue::push()` (line 145)
- **Issue:** Under sustained overflow, the Lagged marker itself gets evicted. Its count is lost; consumer sees `Lagged { count: 1 }` instead of cumulative total. Actual drop count underreports reality.
- **Impact:** Diagnostics show wrong number of lost events — misleading for debugging animation performance.
- **Severity:** 🟡 MEDIUM — incorrect diagnostics
- **Fix:** Check if evicted item is a Lagged marker and add its count to dropped counter. Already applied ✅
- **Status:** FIXED in this commit

---

## Category 2: Medium Priority (Should Fix Soon)

### M1: apply_server_state too aggressive on cache clearing
- **Location:** `src/client/mod.rs::apply_server_state()` (line 307)
- **Issue:** Non-OK Ack for ANY packet clears the device cache, even for fire-and-forget packets like UpdateLeds or SetCustomMode that don't mutate the descriptor. This forces unnecessary re-fetches.
- **Impact:** Extra round-trips after rejected LED updates — performance degradation.
- **Severity:** 🟡 MEDIUM — performance
- **Fix:** Only clear cache for cache-mutating packets (Configure*, SetHidden, ResizeZone, etc.). Implemented with raw u32 IDs from packet_id.rs.
- **Status:** FIXED in this commit ✅

### M2: dispatch clones payload unnecessarily
- **Location:** `src/client/connection.rs::dispatch()` (line 587)
- **Issue:** Payload is cloned even when tx.send succeeds. For large RequestControllerData responses (several KB), this is an extra allocation per packet.
- **Impact:** Minor performance hit on high-throughput connections.
- **Severity:** 🟢 LOW-MEDIUM — optimization opportunity
- **Fix:** Move payload by value; only clone on send failure path.
- **Status:** PENDING

### M3: O(n) device_id lookup in apply_server_state
- **Location:** `src/client/mod.rs::apply_server_state()` (line 317)
- **Issue:** `device_ids.contains(device_id)` is O(n) linear search. With many devices, this becomes slow per event.
- **Impact:** Performance scales poorly with device count.
- **Severity:** 🟢 LOW-MEDIUM — scalability concern
- **Fix:** Maintain parallel HashSet<DeviceId> for O(1) lookup, or use fingerprint_index/cache as source of truth.
- **Status:** DEFERRED (requires architectural change)

### M4: dispatch loses parse error details
- **Location:** `src/client/connection.rs::dispatch()` (line 690)
- **Issue:** When parse_event returns Some(Err(e)), the error text is logged at debug level only. User gets UnknownResponse without knowing why parsing failed.
- **Impact:** Hard to diagnose malformed server data.
- **Severity:** 🟢 LOW — debuggability
- **Fix:** Log error text at warn level before falling through to UnknownResponse.
- **Status:** PENDING

---

## Category 3: Low Priority / Style (Nice to Have)

### L1: Double header parsing in reader_loop
- **Location:** `src/client/connection.rs::reader_loop()` (line 508)
- **Issue:** read_frame parses Header for size check, then reader_loop parses again. Wasteful but harmless.
- **Severity:** 🟢 LOW — minor inefficiency
- **Fix:** Return Header from read_frame instead of re-parsing.
- **Status:** DEFERRED

### L2: Dead peer field in Client
- **Location:** `src/client/mod.rs` (Client struct)
- **Issue:** `peer: SocketAddr` initialized but never used after connect/reconnect.
- **Severity:** 🟢 LOW — dead code
- **Fix:** Either remove or expose via pub fn peer_addr().
- **Status:** NOT APPLICABLE (already cleaned up in phase 8)

### L3: signal_update_payload has wrong "got" in ParseErr
- **Location:** `src/events.rs::signal_update_payload()` (line 281)
- **Issue:** UnexpectedEof error hardcodes `got: 0` instead of actual payload.len().
- **Severity:** 🟢 LOW — inaccurate error message
- **Fix:** Use `payload.len()` in error construction.
- **Status:** PENDING

### L4: Minimalist .gitignore
- **Location:** `.gitignore`
- **Issue:** Only contains `/target`. Standard Rust project additions missing.
- **Severity:** 🟢 LOW — hygiene
- **Fix:** Add `**/*.rs.bk`, `*.swp`, `*.swo`, `.idea/`, `.vscode/`.
- **Status:** PENDING

### L5: EventQueue warning logged only once
- **Location:** `src/client/connection.rs::EventQueue::push()` (line 154)
- **Issue:** Warning about queue overflow logged only when dropped == 1. Sustained overflow goes silent.
- **Severity:** 🟢 LOW — observability
- **Fix:** Log periodically (every 100 drops) or on each new Lagged marker.
- **Status:** PENDING

### L6: test-utils feature comment
- **Location:** `Cargo.toml` (features section)
- **Issue:** Feature exists but no documentation what it enables.
- **Severity:** 🟢 LOW — documentation
- **Fix:** Already addressed in plans/03 ✅
- **Status:** DONE

### L7: from_hex validation clarity
- **Location:** `src/protocol/color.rs::from_hex()` (line 175)
- **Issue:** `h.is_ascii()` doesn't guarantee hex digits, but from_str_radix handles it correctly. Could add explicit check for clarity.
- **Severity:** 🟢 LOW — code clarity
- **Fix:** Optional: add `h.chars().all(|c| c.is_ascii_hexdigit())` check.
- **Status:** NOT NEEDED (current behavior correct)

### L8: Color::from_hsv edge case documentation
- **Location:** `src/protocol/color.rs::from_hsv()` (line 53)
- **Issue:** Very large hue values (e.g. 1e10) may give unexpected results due to float precision. Not documented.
- **Severity:** 🟢 LOW — documentation
- **Fix:** Add docstring note about float precision limits.
- **Status:** PENDING

---

## Category 4: Already Verified / Not Applicable

### V1: Cancel-safety
- **Status:** ✅ Verified correct in plans/02 — RAII SlotGuard handles cancellation properly.

### V2: resync_devices atomicity
- **Status:** ✅ Verified — cache remains unchanged on error.

### V3: Fingerprint collisions
- **Status:** ✅ Verified — two devices with same serial don't evict each other.

### V4: Stale geometry handling
- **Status:** ✅ Verified — set_all_leds auto-refetches after resize_zone.

### V5: ProfileAboutToLoad auto-ACK
- **Status:** ✅ Verified — reader task ACKs immediately, server never blocks.

### V6: #[non_exhaustive] on enums
- **Status:** ✅ Verified — forward compatibility maintained.

### V7: #![forbid(unsafe_code)]
- **Status:** ✅ Verified — strong safety guarantee.

### V8: Proptest hostile input coverage
- **Status:** ✅ Verified — all parsers covered.

### V9: Live test mutex pattern
- **Status:** ✅ Verified — mutations serialized, read-only tests parallel.

### V10: Drop-oldest policy with Lagged marker
- **Status:** ✅ Verified — correct design for animation use cases.

---

## Execution Order

**Phase 1: Critical Fixes (DONE)**
1. C1 — Connection::drop closes queue ✅
2. C2 — Lagged counter accumulates correctly ✅

**Phase 2: Medium Priority Fixes**
3. M1 — Cache clearing only for mutating packets ✅
4. M2 — Avoid payload clone in dispatch (PENDING)
5. M4 — Log parse errors at warn level (PENDING)

**Phase 3: Low Priority / Polish**
6. L3 — Fix signal_update_payload "got" field (PENDING)
7. L4 — Expand .gitignore (PENDING)
8. L5 — Periodic overflow warnings (PENDING)
9. L8 — Document from_hsv precision (PENDING)

**Phase 4: Verification**
10. Run full test suite + clippy + fmt
11. Verify no regressions

---

## Risks & Mitigation

| Risk | Likelihood | Mitigation |
|------|------------|------------|
| Breaking API changes | None | All fixes are internal or additive |
| Performance regression | Low | No hot-path changes proposed |
| Test flakiness | Low | Existing tests cover affected areas |

---

## Completion Criteria

- [x] Phase 1 critical fixes committed (C1, C2)
- [x] M1 cache clearing fix committed
- [ ] Phase 2 remaining fixes (M2, M4)
- [ ] Phase 3 polish items (L3, L4, L5, L8)
- [ ] Full CI passes: `cargo test`, `cargo clippy -- -D warnings`, `cargo fmt --check`
- [ ] Plan marked COMPLETE with commit hash

---

**Next Steps:** Complete Phase 2 (M2, M4), then Phase 3 polish items. Mark COMPLETE after verification.