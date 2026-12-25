//! Byte ranges: reading part of an object, which is what seeking in a video is.

use crate::storage::error::{StorageError, StorageResult};

/// The part of an object a caller asks for, before its size is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteRange {
    /// From `start` to `end` inclusive, or to the end of the object.
    From {
        /// The first byte.
        start: u64,
        /// The last byte, inclusive; `None` for the rest of the object.
        end: Option<u64>,
    },
    /// The last `n` bytes (an MP4 player asks for these to find the index).
    Last(u64),
}

/// A [`ByteRange`] resolved against an object of `total` bytes: never empty, never
/// past the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedRange {
    /// The first byte.
    pub start: u64,
    /// The last byte, inclusive.
    pub end: u64,
    /// The size of the whole object.
    pub total: u64,
}

impl ResolvedRange {
    /// How many bytes the range covers.
    #[must_use]
    #[allow(clippy::len_without_is_empty)] // it is never empty, by construction
    pub fn len(&self) -> u64 {
        self.end - self.start + 1
    }

    /// The `Content-Range` header value (`bytes 0-499/1234`).
    #[must_use]
    pub fn content_range(&self) -> String {
        format!("bytes {}-{}/{}", self.start, self.end, self.total)
    }
}

impl ByteRange {
    /// Parses a `Range` header. `None` means "answer with the whole object", which
    /// RFC 9110 §14.2 prescribes for a unit or syntax the server does not support —
    /// several ranges at once included: no player needs them, and assembling them
    /// is a known amplification vector.
    #[must_use]
    pub fn parse(header: &str) -> Option<Self> {
        let (unit, spec) = header.trim().split_once('=')?;
        if !unit.trim().eq_ignore_ascii_case("bytes") {
            return None;
        }
        // `u64::from_str` accepts a leading `+`; the grammar is digits only.
        let number = |text: &str| -> Option<u64> {
            text.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| text.parse().ok())?
        };
        match spec.trim().split_once('-')? {
            ("", last) => Some(Self::Last(number(last)?)),
            (start, "") => Some(Self::From {
                start: number(start)?,
                end: None,
            }),
            (start, end) => {
                let (start, end) = (number(start)?, number(end)?);
                (start <= end).then_some(Self::From {
                    start,
                    end: Some(end),
                })
            }
        }
    }

    /// Fits the range to an object of `total` bytes, clamping an end past it.
    ///
    /// # Errors
    ///
    /// [`StorageError::RangeNotSatisfiable`] when no byte of the object is in it.
    pub fn resolve(self, total: u64) -> StorageResult<ResolvedRange> {
        let refused = StorageError::RangeNotSatisfiable { size: total };
        let Some(last) = total.checked_sub(1) else {
            return Err(refused);
        };
        let (start, end) = match self {
            Self::From { start, end } => (start, end.unwrap_or(last).min(last)),
            Self::Last(0) => return Err(refused),
            Self::Last(n) => (total.saturating_sub(n), last),
        };
        if start > end {
            return Err(refused);
        }
        Ok(ResolvedRange { start, end, total })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_forms_a_player_sends() {
        let from = |start, end| Some(ByteRange::From { start, end });
        assert_eq!(ByteRange::parse("bytes=0-499"), from(0, Some(499)));
        assert_eq!(ByteRange::parse("bytes=500-"), from(500, None));
        assert_eq!(ByteRange::parse("Bytes = -500"), Some(ByteRange::Last(500)));
        for whole in [
            "bytes=0-1,5-6",
            "items=0-1",
            "bytes=5-1",
            "bytes=-",
            "bytes=+1-2",
            "bytes",
            "bytes=0-99999999999999999999999",
        ] {
            assert_eq!(ByteRange::parse(whole), None, "{whole}");
        }
    }

    #[test]
    fn a_range_is_clamped_to_the_object_or_refused() {
        let resolve = |header: &str, total| ByteRange::parse(header).unwrap().resolve(total);
        let r = resolve("bytes=2-99", 10).unwrap();
        assert_eq!((r.start, r.end, r.len()), (2, 9, 8));
        assert_eq!(r.content_range(), "bytes 2-9/10");
        assert_eq!(resolve("bytes=-99", 10).unwrap().start, 0);
        for (header, total) in [("bytes=10-", 10), ("bytes=-0", 10), ("bytes=0-", 0)] {
            assert!(matches!(
                resolve(header, total),
                Err(StorageError::RangeNotSatisfiable { size }) if size == total
            ));
        }
    }
}
