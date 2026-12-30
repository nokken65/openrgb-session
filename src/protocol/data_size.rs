//! Shared policy for the leading `data_size` counter that prefixes most
//! wire payloads.
//!
//! The counter counts the whole payload *including itself* (the
//! serialize convention: `data_size = 4 + inner.len()`, and the counter
//! is part of what it describes), so a well-formed packet has
//! `declared == payload.len()`. Parsers differ in how strictly they
//! hold the server to that number — see [`DataSizePolicy`].

use crate::error::ProtocolError;
use crate::protocol::ByteReader;

/// How strictly a parser treats the leading `data_size` counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DataSizePolicy {
    /// The declared size is a hint: the body is parsed by its own field
    /// descriptions, and a mismatch (padding or over-declaration) is
    /// tolerated with a warning. A live device must not vanish from the
    /// cache because a server miscounted its own payload.
    Lenient,
    /// Over-declaration — the counter claims more bytes than the payload
    /// actually carries — is rejected with
    /// [`ProtocolError::InvalidDataSize`]; under-declaration is tolerated
    /// with a warning. For payloads where over-declaration always signals
    /// a bug (in the server or in transit) with no live scenario in which
    /// such a payload should be silently accepted.
    Strict,
}

/// Validate the leading `data_size` counter against the actual payload
/// length, per `policy`, and return a reader positioned just past the
/// counter together with the declared value.
///
/// A payload shorter than the counter itself fails with
/// [`ProtocolError::UnexpectedEof`]. Any mismatch between declared and
/// actual length is logged with `what` as context, so a server (or a
/// middlebox) that skews its own counter stays traceable.
pub(crate) fn data_size_reader<'a>(
    payload: &'a [u8],
    policy: DataSizePolicy,
    what: &'static str,
) -> Result<(ByteReader<'a>, u32), ProtocolError> {
    if payload.len() < 4 {
        return Err(ProtocolError::UnexpectedEof {
            needed: 4,
            got: payload.len(),
        });
    }
    // Explicit byte indexing, matching Header::parse's no-unwrap policy
    // for production parse paths: the length guard above makes this safe,
    // and indexing keeps a future refactor from turning it into a panic.
    let declared = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    if matches!(policy, DataSizePolicy::Strict) && declared as usize > payload.len() {
        return Err(ProtocolError::InvalidDataSize(declared));
    }
    if declared as usize != payload.len() {
        log::warn!(
            "{what}: data_size mismatch (declared {declared}, got {})",
            payload.len()
        );
    }
    Ok((ByteReader::new(&payload[4..]), declared))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Payload with the given declared counter followed by `body_len`
    /// filler bytes.
    fn payload(declared: u32, body_len: usize) -> Vec<u8> {
        let mut v = declared.to_le_bytes().to_vec();
        v.resize(4 + body_len, 0xAB);
        v
    }

    #[test]
    fn lenient_tolerates_over_declaration() {
        let p = payload(1024, 10); // claims 1 KiB, carries 14 bytes
        let (r, declared) = data_size_reader(&p, DataSizePolicy::Lenient, "Test").unwrap();
        assert_eq!(declared, 1024);
        assert_eq!(r.remaining(), 10);
    }

    #[test]
    fn strict_rejects_over_declaration() {
        let p = payload(1024, 10);
        let err = data_size_reader(&p, DataSizePolicy::Strict, "Test").unwrap_err();
        assert!(matches!(err, ProtocolError::InvalidDataSize(1024)));
    }

    #[test]
    fn both_policies_tolerate_under_declaration() {
        for policy in [DataSizePolicy::Lenient, DataSizePolicy::Strict] {
            let p = payload(4, 10); // claims only the counter, carries 10 more
            let (r, _) = data_size_reader(&p, policy, "Test").unwrap();
            assert_eq!(r.remaining(), 10);
        }
    }

    #[test]
    fn short_payload_fails() {
        let err = data_size_reader(&[0, 0], DataSizePolicy::Lenient, "Test").unwrap_err();
        assert!(matches!(
            err,
            ProtocolError::UnexpectedEof { needed: 4, got: 2 }
        ));
    }
}
