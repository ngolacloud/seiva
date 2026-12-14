//! The append-only, hash-chained audit log (ADR 0043): the chained entry, its
//! canonical bytes, the verifier and the read port.
//!
//! Each tenant's entries (and the global ones, with no tenant) form one chain:
//! `seq` counts 1, 2, 3, … in the order the entries were written, `prev_hash` is
//! the `entry_hash` of `seq - 1` ([`AUDIT_GENESIS`] for the first), and
//! `entry_hash` is SHA-256 over [`audit_canonical`]. The **store** computes the
//! chain as it appends (an adapter, e.g. the sqlx one, does it in a database
//! trigger), so the writer cannot pick a `seq` or a hash; this module only
//! *re-checks* it, independently of the store, and finds the first break.
//!
//! This crate carries no hash library: the caller passes SHA-256 in
//! (`fn(&[u8]) -> [u8; 32]`), e.g. `|b| sha2::Sha256::digest(b).into()`.

use crate::{AuditEntry, PortResult};
use async_trait::async_trait;

/// The version tag that starts every entry's canonical bytes.
pub const AUDIT_CHAIN_FORMAT: &str = "seiva.audit.v1";

/// The `prev_hash` of a chain's first entry: 32 zero bytes.
pub const AUDIT_GENESIS: [u8; 32] = [0; 32];

/// SHA-256, supplied by the caller (this crate has no hash dependency).
pub type Sha256Fn = fn(&[u8]) -> [u8; 32];

/// One entry of a chain, as the store wrote it.
///
/// `#[non_exhaustive]`: build one with [`ChainedAuditEntry::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChainedAuditEntry {
    /// The store's own id for the row (hashed, so a row cannot be swapped for
    /// another with the same content).
    pub id: i64,
    /// The position in its chain, from 1.
    pub seq: i64,
    /// When it was written, in milliseconds since the Unix epoch.
    pub at_ms: i64,
    /// The `entry_hash` of the entry before ([`AUDIT_GENESIS`] for `seq` 1).
    pub prev_hash: [u8; 32],
    /// SHA-256 of [`audit_canonical`] over this entry.
    pub entry_hash: [u8; 32],
    /// What was audited. Its `tenant` names the chain (`None`: the global one).
    pub entry: AuditEntry,
}

impl ChainedAuditEntry {
    /// An entry as read back from a store.
    #[must_use]
    pub fn new(
        id: i64,
        seq: i64,
        at_ms: i64,
        prev_hash: [u8; 32],
        entry_hash: [u8; 32],
        entry: AuditEntry,
    ) -> Self {
        Self {
            id,
            seq,
            at_ms,
            prev_hash,
            entry_hash,
            entry,
        }
    }
}

fn push_text(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u64).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn push_opt(out: &mut Vec<u8>, s: Option<&str>) {
    match s {
        None => out.push(0),
        Some(s) => {
            out.push(1);
            push_text(out, s);
        }
    }
}

/// The bytes an entry's hash covers (format `seiva.audit.v1`). Numbers are
/// 8 bytes big-endian; a text is its UTF-8 length (8 bytes) then its bytes; an
/// optional text is a `0` byte when absent, else a `1` byte then the text:
///
/// ```text
/// "seiva.audit.v1" ‖ prev_hash ‖ tenant? ‖ seq ‖ id ‖ at_ms ‖ actor ‖ operation
///   ‖ object? ‖ outcome ‖ request_id? ‖ count(details) ‖ (name ‖ value)…
/// ```
///
/// The details go sorted by name (byte order), so their order in the entry does
/// not matter; a name given twice keeps its last value, as a JSON object would.
#[must_use]
pub fn audit_canonical(
    prev_hash: &[u8; 32],
    seq: i64,
    id: i64,
    at_ms: i64,
    entry: &AuditEntry,
) -> Vec<u8> {
    let mut details: Vec<(&str, &str)> = Vec::with_capacity(entry.details.len());
    for (name, value) in &entry.details {
        match details.iter_mut().find(|(n, _)| *n == name.as_str()) {
            Some(slot) => slot.1 = value,
            None => details.push((name, value)),
        }
    }
    details.sort_unstable_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    let mut out = Vec::with_capacity(160);
    out.extend_from_slice(AUDIT_CHAIN_FORMAT.as_bytes());
    out.extend_from_slice(prev_hash);
    push_opt(&mut out, entry.tenant.as_deref());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&at_ms.to_be_bytes());
    push_text(&mut out, &entry.actor);
    push_text(&mut out, &entry.operation);
    push_opt(&mut out, entry.object.as_deref());
    push_text(&mut out, &entry.outcome);
    push_opt(&mut out, entry.request_id.as_deref());
    out.extend_from_slice(&(details.len() as u64).to_be_bytes());
    for (name, value) in details {
        push_text(&mut out, name);
        push_text(&mut out, value);
    }
    out
}

/// Why an entry does not follow the one before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuditBreak {
    /// Its `seq` is not the next one: an entry before it was removed, or the
    /// entries were reordered.
    Missing,
    /// Its `prev_hash` is not the hash of the entry before.
    Relinked,
    /// Its content no longer gives its `entry_hash`: it was edited.
    Edited,
}

impl AuditBreak {
    /// The stable wire name: `missing`, `relinked` or `edited`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Relinked => "relinked",
            Self::Edited => "edited",
        }
    }
}

/// Re-checks a chain entry by entry, in `seq` order.
#[derive(Debug, Clone)]
pub struct AuditChain {
    checked: i64,
    head: [u8; 32],
}

impl Default for AuditChain {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditChain {
    /// A verifier at the start of a chain.
    #[must_use]
    pub fn new() -> Self {
        Self {
            checked: 0,
            head: AUDIT_GENESIS,
        }
    }

    /// Checks the next entry. On success it becomes the head; on a break the
    /// verifier stays where it was.
    pub fn check(&mut self, row: &ChainedAuditEntry, sha256: Sha256Fn) -> Result<(), AuditBreak> {
        if row.seq != self.checked + 1 {
            return Err(AuditBreak::Missing);
        }
        if row.prev_hash != self.head {
            return Err(AuditBreak::Relinked);
        }
        let hash = sha256(&audit_canonical(
            &row.prev_hash,
            row.seq,
            row.id,
            row.at_ms,
            &row.entry,
        ));
        if hash != row.entry_hash {
            return Err(AuditBreak::Edited);
        }
        self.checked = row.seq;
        self.head = row.entry_hash;
        Ok(())
    }

    /// How many entries followed, from the first.
    #[must_use]
    pub fn checked(&self) -> i64 {
        self.checked
    }

    /// The hash of the last entry that followed ([`AUDIT_GENESIS`] if none).
    #[must_use]
    pub fn head(&self) -> [u8; 32] {
        self.head
    }
}

/// The result of checking one chain again ([`verify_chain`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AuditVerification {
    /// How many entries followed, from the first (all of them when whole).
    pub entries: i64,
    /// The hash of the last entry that followed. Kept somewhere else, it shows
    /// later that no entry was removed from the end, which the chain alone
    /// cannot show.
    pub head: [u8; 32],
    /// The first entry that does not follow, and why; `None` when whole.
    pub broken: Option<(i64, AuditBreak)>,
}

impl AuditVerification {
    /// Every entry follows the one before, from the first to the last.
    #[must_use]
    pub fn is_whole(&self) -> bool {
        self.broken.is_none()
    }
}

/// The **read** side of the chained audit log (ADR 0043): a chain, oldest
/// first, a page at a time. It is also the export: the pages carry the hashes
/// the store wrote, so whoever holds them can check them again.
#[async_trait]
pub trait AuditChainLog: Send + Sync {
    /// The entries of `tenant`'s chain (`None`: the global one) whose `seq` is
    /// greater than `after_seq`, in `seq` order, at most `limit` of them.
    async fn chain(
        &self,
        tenant: Option<&str>,
        after_seq: i64,
        limit: u32,
    ) -> PortResult<Vec<ChainedAuditEntry>>;
}

/// Checks `tenant`'s whole chain again from the store, a page at a time, and
/// stops at the first entry that does not follow.
pub async fn verify_chain(
    log: &dyn AuditChainLog,
    tenant: Option<&str>,
    sha256: Sha256Fn,
) -> PortResult<AuditVerification> {
    const PAGE: u32 = 500;
    let mut chain = AuditChain::new();
    let mut after = 0;
    loop {
        let page = log.chain(tenant, after, PAGE).await?;
        for row in &page {
            if let Err(why) = chain.check(row, sha256) {
                return Ok(AuditVerification {
                    entries: chain.checked(),
                    head: chain.head(),
                    broken: Some((row.seq, why)),
                });
            }
        }
        match page.last() {
            Some(last) if page.len() == PAGE as usize => after = last.seq,
            _ => break,
        }
    }
    Ok(AuditVerification {
        entries: chain.checked(),
        head: chain.head(),
        broken: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Not SHA-256: a stand-in so the verifier's logic is tested without a hash
    /// library (the adapters test the real SHA-256 against their store). It is
    /// enough that a change to the bytes changes the result.
    fn toy_hash(bytes: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        let mut acc: u64 = 0xcbf2_9ce4_8422_2325;
        for (i, b) in bytes.iter().enumerate() {
            acc = (acc ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
            out[i % 32] ^= (acc >> 24) as u8;
        }
        for (i, slot) in out.iter_mut().enumerate() {
            acc = acc.rotate_left(7).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ i as u64;
            *slot ^= acc as u8;
        }
        out
    }

    fn entry(n: i64) -> AuditEntry {
        AuditEntry::new("alice", "POST /v1/users", "201")
            .in_tenant(Some("t1"))
            .on_object(Some(format!("u{n}")))
            .with_detail("role", "member")
    }

    fn chain_of(n: i64) -> Vec<ChainedAuditEntry> {
        let mut prev = AUDIT_GENESIS;
        (1..=n)
            .map(|seq| {
                let e = entry(seq);
                let id = 100 + seq;
                let at = 1_700_000_000_000 + seq;
                let hash = toy_hash(&audit_canonical(&prev, seq, id, at, &e));
                let row = ChainedAuditEntry::new(id, seq, at, prev, hash, e);
                prev = hash;
                row
            })
            .collect()
    }

    fn check_all(rows: &[ChainedAuditEntry]) -> Result<AuditChain, (i64, AuditBreak)> {
        let mut c = AuditChain::new();
        for r in rows {
            c.check(r, toy_hash).map_err(|why| (r.seq, why))?;
        }
        Ok(c)
    }

    #[test]
    fn a_whole_chain_follows_and_its_head_is_the_last_hash() {
        let rows = chain_of(5);
        let c = check_all(&rows).expect("whole");
        assert_eq!(c.checked(), 5);
        assert_eq!(c.head(), rows[4].entry_hash);
        assert_eq!(AuditChain::new().head(), AUDIT_GENESIS);
    }

    #[test]
    fn an_edited_entry_is_found_where_it_was_edited() {
        let mut rows = chain_of(5);
        rows[2].entry.outcome = "403".into();
        assert_eq!(check_all(&rows).unwrap_err(), (3, AuditBreak::Edited));
        let mut rows = chain_of(5);
        rows[1].at_ms += 1;
        assert_eq!(check_all(&rows).unwrap_err(), (2, AuditBreak::Edited));
        let mut rows = chain_of(5);
        rows[3].entry.details.push(("extra".into(), "x".into()));
        assert_eq!(check_all(&rows).unwrap_err(), (4, AuditBreak::Edited));
    }

    #[test]
    fn a_removed_entry_breaks_the_one_after_it() {
        let mut rows = chain_of(5);
        rows.remove(2);
        assert_eq!(check_all(&rows).unwrap_err(), (4, AuditBreak::Missing));
    }

    #[test]
    fn a_relinked_entry_is_told_from_an_edited_one() {
        let mut rows = chain_of(5);
        rows[2].prev_hash = [7; 32];
        assert_eq!(check_all(&rows).unwrap_err(), (3, AuditBreak::Relinked));
    }

    #[test]
    fn a_chain_rebuilt_from_an_edit_still_shows_against_a_kept_head() {
        // Whoever can rewrite every row can rebuild a chain that follows; the
        // head kept outside is what tells it apart.
        let honest = chain_of(4);
        let mut forged = chain_of(4);
        forged[1].entry.outcome = "403".into();
        let mut prev = AUDIT_GENESIS;
        for r in &mut forged {
            r.prev_hash = prev;
            r.entry_hash = toy_hash(&audit_canonical(&prev, r.seq, r.id, r.at_ms, &r.entry));
            prev = r.entry_hash;
        }
        let c = check_all(&forged).expect("a rebuilt chain follows");
        assert_ne!(c.head(), honest[3].entry_hash);
    }

    #[test]
    fn the_canonical_bytes_tell_absent_from_empty_and_ignore_detail_order() {
        let base = AuditEntry::new("a", "op", "200");
        let none = audit_canonical(&AUDIT_GENESIS, 1, 1, 0, &base);
        let empty = audit_canonical(&AUDIT_GENESIS, 1, 1, 0, &base.clone().in_tenant(Some("")));
        assert_ne!(none, empty);
        let ab = base.clone().with_detail("a", "1").with_detail("b", "2");
        let ba = base.clone().with_detail("b", "2").with_detail("a", "1");
        assert_eq!(
            audit_canonical(&AUDIT_GENESIS, 1, 1, 0, &ab),
            audit_canonical(&AUDIT_GENESIS, 1, 1, 0, &ba)
        );
        // A name given twice keeps its last value.
        let twice = base.clone().with_detail("a", "0").with_detail("a", "1");
        assert_eq!(
            audit_canonical(&AUDIT_GENESIS, 1, 1, 0, &twice),
            audit_canonical(&AUDIT_GENESIS, 1, 1, 0, &base.with_detail("a", "1"))
        );
        // Lengths keep fields apart: moving a byte between two fields changes it.
        let x = AuditEntry::new("ab", "c", "200");
        let y = AuditEntry::new("a", "bc", "200");
        assert_ne!(
            audit_canonical(&AUDIT_GENESIS, 1, 1, 0, &x),
            audit_canonical(&AUDIT_GENESIS, 1, 1, 0, &y)
        );
        assert!(none.starts_with(AUDIT_CHAIN_FORMAT.as_bytes()));
    }

    struct Paged {
        rows: Vec<ChainedAuditEntry>,
        asked: Mutex<Vec<i64>>,
    }

    #[async_trait]
    impl AuditChainLog for Paged {
        async fn chain(
            &self,
            _tenant: Option<&str>,
            after_seq: i64,
            limit: u32,
        ) -> PortResult<Vec<ChainedAuditEntry>> {
            self.asked.lock().unwrap().push(after_seq);
            Ok(self
                .rows
                .iter()
                .filter(|r| r.seq > after_seq)
                .take(limit as usize)
                .cloned()
                .collect())
        }
    }

    /// Runs a future that never waits (the test logs answer at once).
    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        use std::task::{Context, Poll, Waker};
        let mut cx = Context::from_waker(Waker::noop());
        let mut f = std::pin::pin!(f);
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn verify_chain_reads_every_page_and_reports_the_break() {
        let log = Paged {
            rows: chain_of(1_200),
            asked: Mutex::new(Vec::new()),
        };
        let v = block_on(verify_chain(&log, Some("t1"), toy_hash)).expect("reads");
        assert!(v.is_whole());
        assert_eq!(v.entries, 1_200);
        assert_eq!(v.head, log.rows[1_199].entry_hash);
        assert_eq!(*log.asked.lock().unwrap(), vec![0, 500, 1_000]);

        let mut rows = chain_of(1_200);
        rows[700].entry.actor = "mallory".into();
        let log = Paged {
            rows,
            asked: Mutex::new(Vec::new()),
        };
        let v = block_on(verify_chain(&log, Some("t1"), toy_hash)).expect("reads");
        assert_eq!(v.broken, Some((701, AuditBreak::Edited)));
        assert_eq!(v.entries, 700);
        assert_eq!(v.head, log.rows[699].entry_hash);
    }

    #[test]
    fn an_empty_chain_is_whole_with_the_genesis_head() {
        let log = Paged {
            rows: Vec::new(),
            asked: Mutex::new(Vec::new()),
        };
        let v = block_on(verify_chain(&log, None, toy_hash)).expect("reads");
        assert!(v.is_whole());
        assert_eq!((v.entries, v.head), (0, AUDIT_GENESIS));
    }
}
