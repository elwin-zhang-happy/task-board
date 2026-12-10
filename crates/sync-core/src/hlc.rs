//! Hybrid logical clock: fixed-width, totally ordered timestamps.
//!
//! The textual form is `%016x-%04x-<uuid>`. Sixteen and four lowercase hex
//! digits give every physical/counter pair a fixed width, so sorting the
//! strings and sorting the parsed values agree. The UUID (the device id)
//! breaks ties between devices.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Largest counter that still fits the four-digit textual form.
pub const MAX_COUNTER: u32 = 0xFFFF;

/// Hybrid logical clock timestamp.
///
/// `Ord` compares `(physical_ms, counter, node)`, which is the order the
/// merge rules use. The `node` is the device id that generated the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hlc {
    pub physical_ms: u64,
    pub counter: u32,
    pub node: Uuid,
}

impl Hlc {
    pub fn new(physical_ms: u64, counter: u32, node: Uuid) -> Self {
        Self {
            physical_ms,
            counter,
            node,
        }
    }

    /// Generates the next clock value for `node` at `now_ms`.
    ///
    /// A clock that went backwards (or did not move) keeps the last physical
    /// time and advances the counter instead, so timestamps stay strictly
    /// increasing. A counter overflow carries into the physical component.
    pub fn next(last: Option<&Hlc>, now_ms: u64, node: Uuid) -> Hlc {
        match last {
            Some(last) if now_ms <= last.physical_ms => {
                let counter = last.counter.saturating_add(1);
                if counter > MAX_COUNTER {
                    Hlc {
                        physical_ms: last.physical_ms.saturating_add(1),
                        counter: 0,
                        node,
                    }
                } else {
                    Hlc {
                        physical_ms: last.physical_ms,
                        counter,
                        node,
                    }
                }
            }
            _ => Hlc {
                physical_ms: now_ms,
                counter: 0,
                node,
            },
        }
    }

    /// Advances a local clock to the greatest value seen locally or remotely.
    ///
    /// Called after applying a snapshot or pulled changes so the next local
    /// edit is ordered above everything already observed. The node of the
    /// winning value is kept; when `now_ms` wins, the local node (or the
    /// remote node when there is no local clock yet) is used.
    pub fn observe(last: Option<&Hlc>, remote: &Hlc, now_ms: u64) -> Hlc {
        let mut latest = match last {
            Some(local) if local > remote => *local,
            _ => *remote,
        };
        if now_ms > latest.physical_ms {
            latest = Hlc {
                physical_ms: now_ms,
                counter: 0,
                node: last.map_or(remote.node, |hlc| hlc.node),
            };
        }
        latest
    }
}

impl fmt::Display for Hlc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_assert!(
            self.counter <= MAX_COUNTER,
            "HLC counter {} does not fit four hex digits",
            self.counter
        );
        write!(
            f,
            "{:016x}-{:04x}-{}",
            self.physical_ms, self.counter, self.node
        )
    }
}

impl FromStr for Hlc {
    type Err = HlcError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut parts = text.splitn(3, '-');
        let physical = parts.next().ok_or(HlcError::Format)?;
        let counter = parts.next().ok_or(HlcError::Format)?;
        let node = parts.next().ok_or(HlcError::Format)?;
        if physical.len() != 16 || counter.len() != 4 {
            return Err(HlcError::Format);
        }
        let physical_ms = u64::from_str_radix(physical, 16).map_err(|_| HlcError::NotHex)?;
        let counter = u32::from_str_radix(counter, 16).map_err(|_| HlcError::NotHex)?;
        let node = Uuid::parse_str(node).map_err(|_| HlcError::Node)?;
        Ok(Hlc {
            physical_ms,
            counter,
            node,
        })
    }
}

impl TryFrom<String> for Hlc {
    type Error = HlcError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<Hlc> for String {
    fn from(hlc: Hlc) -> Self {
        hlc.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum HlcError {
    #[error("HLC must be 16 hex digits, 4 hex digits, then a UUID, separated by `-`")]
    Format,
    #[error("HLC physical time or counter is not hexadecimal")]
    NotHex,
    #[error("HLC node is not a UUID")]
    Node,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(byte: u8) -> Uuid {
        let mut bytes = [0u8; 16];
        bytes[15] = byte;
        Uuid::from_bytes(bytes)
    }

    #[test]
    fn formats_fixed_width_and_roundtrips() {
        let hlc = Hlc::new(0x0000_019b_3f4a_2c10, 0, node(1));
        let text = hlc.to_string();
        assert_eq!(
            text,
            "0000019b3f4a2c10-0000-00000000-0000-0000-0000-000000000001"
        );
        assert_eq!(text.parse::<Hlc>(), Ok(hlc));
        let small = Hlc::new(1, 0xFFFF, node(2));
        assert_eq!(
            small.to_string(),
            "0000000000000001-ffff-00000000-0000-0000-0000-000000000002"
        );
        assert_eq!(small.to_string().parse::<Hlc>(), Ok(small));
    }

    #[test]
    fn rejects_malformed_text() {
        for text in [
            "",
            "0000019b3f4a2c10",
            "0000019b3f4a2c10-0000",
            "0000019b3f4a2c1-0000-00000000-0000-0000-0000-000000000001",
            "0000019b3f4a2c10-000-00000000-0000-0000-0000-000000000001",
            "0000019b3f4a2c10-0000-not-a-uuid",
            "zzzzzzzzzzzzzzzz-0000-00000000-0000-0000-0000-000000000001",
            "0000019b3f4a2c10-zzzz-00000000-0000-0000-0000-000000000001",
        ] {
            assert!(text.parse::<Hlc>().is_err(), "{text:?} should not parse");
        }
    }

    #[test]
    fn order_is_physical_then_counter_then_node() {
        let a = Hlc::new(100, 0, node(9));
        let b = Hlc::new(100, 1, node(1));
        let c = Hlc::new(101, 0, node(0));
        assert!(a < b);
        assert!(b < c);
        assert_eq!(
            [c, a, b]
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>(),
            [a, b, c].into_iter().collect()
        );
    }

    #[test]
    fn node_breaks_full_ties() {
        let low = Hlc::new(100, 2, node(1));
        let high = Hlc::new(100, 2, node(2));
        assert!(low < high);
        assert!(low.to_string() < high.to_string());
    }

    #[test]
    fn textual_order_matches_value_order() {
        let values = [
            Hlc::new(0, 0, node(0)),
            Hlc::new(0, 1, node(0)),
            Hlc::new(1, 0, node(0)),
            Hlc::new(1, 0, node(1)),
            Hlc::new(u64::MAX, MAX_COUNTER, node(9)),
        ];
        for pair in values.windows(2) {
            assert!(pair[0] < pair[1]);
            assert!(pair[0].to_string() < pair[1].to_string());
        }
    }

    #[test]
    fn next_without_last_starts_at_now() {
        let hlc = Hlc::next(None, 42, node(1));
        assert_eq!(hlc, Hlc::new(42, 0, node(1)));
    }

    #[test]
    fn next_moves_forward_with_the_clock() {
        let last = Hlc::new(100, 5, node(1));
        assert_eq!(
            Hlc::next(Some(&last), 101, node(1)),
            Hlc::new(101, 0, node(1))
        );
    }

    #[test]
    fn next_keeps_physical_time_when_clock_regresses() {
        let last = Hlc::new(100, 2, node(1));
        assert_eq!(
            Hlc::next(Some(&last), 90, node(1)),
            Hlc::new(100, 3, node(1))
        );
        assert_eq!(
            Hlc::next(Some(&last), 100, node(1)),
            Hlc::new(100, 3, node(1))
        );
    }

    #[test]
    fn next_carries_counter_overflow_into_physical_time() {
        let last = Hlc::new(100, MAX_COUNTER, node(1));
        assert_eq!(
            Hlc::next(Some(&last), 100, node(1)),
            Hlc::new(101, 0, node(1))
        );
    }

    #[test]
    fn next_is_strictly_greater_than_last_even_on_regression() {
        let last = Hlc::new(100, 0xFFFF, node(1));
        assert!(Hlc::next(Some(&last), 0, node(1)) > last);
    }

    #[test]
    fn observe_advances_to_the_greatest_seen_value() {
        let last = Hlc::new(100, 1, node(1));
        let remote = Hlc::new(200, 0, node(2));
        assert_eq!(Hlc::observe(Some(&last), &remote, 150), remote);
        assert_eq!(
            Hlc::observe(Some(&last), &remote, 250),
            Hlc::new(250, 0, node(1))
        );
        assert_eq!(Hlc::observe(Some(&last), &remote, 120), remote);
        let older = Hlc::new(50, 9, node(3));
        assert_eq!(Hlc::observe(Some(&last), &older, 90), last);
        assert_eq!(Hlc::observe(None, &remote, 10), remote);
    }

    #[test]
    fn serde_uses_the_textual_form() {
        let hlc = Hlc::new(7, 3, node(4));
        let json = serde_json::to_string(&hlc).unwrap();
        assert_eq!(
            json,
            "\"0000000000000007-0003-00000000-0000-0000-0000-000000000004\""
        );
        assert_eq!(serde_json::from_str::<Hlc>(&json).unwrap(), hlc);
        assert!(serde_json::from_str::<Hlc>("\"nope\"").is_err());
    }
}
