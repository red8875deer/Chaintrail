//! Paging an address's history out of list APIs that are sorted by block, merged page by page.
//!
//! Account-chain sources list an address's movements in several lists (transactions,
//! internal transactions, token transfers), each sorted by block (or block timestamp on
//! Tron), and each cut at a page size. A merged page is only correct for the blocks every
//! list has fully covered, so a page always ends at a block boundary:
//!
//! 1. Every list is asked for one page starting at the cursor's block `from` (inclusive).
//! 2. A list that returned fewer rows than asked is complete to its end. A full list is
//!    complete up to the block before its last row (that block may continue on its next
//!    page). A full list whose rows are all in block `from` is fetched again for that block
//!    alone, entirely, so it is complete through `from`.
//! 3. The page covers blocks up to the least advanced of these (the horizon) and holds every
//!    row of every list in that range. The next page starts after the last block that had
//!    a row, so a page's range ends at its last movement (a cache can tell from the rows
//!    alone whether the page is deep enough to be final).
//!
//! Keys are block heights (Ethereum) or block timestamps in milliseconds (Tron); both grow
//! strictly from block to block. Cursors are `"<source tag>:<a|d>:<key>"`: the next page's
//! first key, for ascending (`a`) or descending (`d`) listings.

use crate::error::{ProviderError, Result};

/// Order of a listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dir {
    /// Oldest first.
    Asc,
    /// Newest first.
    Desc,
}

impl Dir {
    fn tag(self) -> &'static str {
        match self {
            Dir::Asc => "a",
            Dir::Desc => "d",
        }
    }

    /// The key one step further along the listing, `None` past the end.
    fn step(self, key: u64) -> Option<u64> {
        match self {
            Dir::Asc => key.checked_add(1),
            Dir::Desc => key.checked_sub(1),
        }
    }

    /// The key one step back (before `key` in listing order), `None` before the start.
    fn back(self, key: u64) -> Option<u64> {
        match self {
            Dir::Asc => key.checked_sub(1),
            Dir::Desc => key.checked_add(1),
        }
    }

    /// Whether `key` is at or before `limit` in listing order.
    pub(crate) fn within(self, key: u64, limit: u64) -> bool {
        match self {
            Dir::Asc => key <= limit,
            Dir::Desc => key >= limit,
        }
    }

    /// The less advanced of two keys in listing order.
    fn least(self, a: u64, b: u64) -> u64 {
        match self {
            Dir::Asc => a.min(b),
            Dir::Desc => a.max(b),
        }
    }
}

/// Encode the cursor for a page starting at `key`.
pub(crate) fn encode_cursor(tag: &str, dir: Dir, key: u64) -> String {
    format!("{tag}:{}:{key}", dir.tag())
}

/// Decode a cursor issued by the source tagged `tag` for listings in `dir`. `None` (no
/// cursor) is the start of the listing. A cursor from another source is
/// [`ProviderError::Unsupported`], so a fallback wrapper can hand it to the source it
/// belongs to; a malformed one is invalid input.
pub(crate) fn decode_cursor(
    source_name: &str,
    tag: &str,
    dir: Dir,
    cursor: Option<&str>,
) -> Result<Option<u64>> {
    let Some(c) = cursor else {
        return Ok(None);
    };
    let mut parts = c.trim().splitn(3, ':');
    let (Some(t), Some(d), Some(k)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(ProviderError::InvalidInput(format!(
            "not a page cursor: {c}"
        )));
    };
    if t != tag {
        return Err(ProviderError::Unsupported(format!(
            "{source_name}: page cursor from another source ({c})"
        )));
    }
    if d != dir.tag() {
        return Err(ProviderError::InvalidInput(format!(
            "page cursor is for the other listing order: {c}"
        )));
    }
    k.parse()
        .map(Some)
        .map_err(|_| ProviderError::InvalidInput(format!("not a page cursor: {c}")))
}

/// How far one fetched list is complete, in listing order: `None` when it is complete to its
/// end (it returned fewer rows than asked, or was fetched whole), else the last key it is
/// complete through, which may be before `from` when the list's first rows are already past
/// it (then nothing of it may be used yet).
///
/// `last_key` is the key of the list's last row when the list was full (`None` if it was
/// not full). `whole_from` is true when the list's rows at `from` were fetched entirely.
pub(crate) fn complete_through(dir: Dir, last_key: Option<u64>, whole_from: Option<u64>) -> Reach {
    match (last_key, whole_from) {
        (None, _) => Reach::End,
        (Some(_), Some(from)) => Reach::Through(Some(from)),
        (Some(k), None) => Reach::Through(dir.back(k)),
    }
}

/// How far a list (or a merged page) is complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// Complete to the end of the listing.
    End,
    /// Complete through this key (`None`: through nothing, the key before key 0).
    Through(Option<u64>),
}

/// The horizon of several lists: the least advanced reach.
pub(crate) fn horizon(dir: Dir, reaches: impl IntoIterator<Item = Reach>) -> Reach {
    reaches
        .into_iter()
        .fold(Reach::End, |acc, r| match (acc, r) {
            (Reach::End, r) | (r, Reach::End) => r,
            (Reach::Through(None), _) | (_, Reach::Through(None)) => Reach::Through(None),
            (Reach::Through(Some(a)), Reach::Through(Some(b))) => {
                Reach::Through(Some(dir.least(a, b)))
            }
        })
}

/// Whether a row with `key` belongs on the page with horizon `h`.
pub(crate) fn on_page(dir: Dir, key: u64, h: Reach) -> bool {
    match h {
        Reach::End => true,
        Reach::Through(None) => false,
        Reach::Through(Some(limit)) => dir.within(key, limit),
    }
}

/// The next page's first key: after the most advanced key on the page, or after the horizon
/// when the page is empty. `None` when the lists are exhausted (or the key space is).
pub(crate) fn next_key(
    dir: Dir,
    from: Option<u64>,
    most_advanced_on_page: Option<u64>,
    h: Reach,
) -> Option<u64> {
    match (h, most_advanced_on_page) {
        (Reach::End, _) => None,
        (Reach::Through(_), Some(k)) => dir.step(k),
        (Reach::Through(Some(limit)), None) => dir.step(limit),
        // Nothing is complete yet: the lists' first rows are all past `from`. Cannot happen
        // when every full list starting at its first row was handled; stay put.
        (Reach::Through(None), None) => from,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_round_trip_and_reject_foreign_ones() {
        let c = encode_cursor("bs1", Dir::Asc, 123);
        assert_eq!(c, "bs1:a:123");
        assert_eq!(
            decode_cursor("x", "bs1", Dir::Asc, Some(&c)).unwrap(),
            Some(123)
        );
        assert_eq!(decode_cursor("x", "bs1", Dir::Asc, None).unwrap(), None);
        assert!(matches!(
            decode_cursor("x", "tg1", Dir::Asc, Some(&c)),
            Err(ProviderError::Unsupported(_))
        ));
        assert!(matches!(
            decode_cursor("x", "bs1", Dir::Desc, Some(&c)),
            Err(ProviderError::InvalidInput(_))
        ));
        assert!(matches!(
            decode_cursor("x", "bs1", Dir::Asc, Some("bs1:a:zz")),
            Err(ProviderError::InvalidInput(_))
        ));
        assert!(matches!(
            decode_cursor("x", "bs1", Dir::Asc, Some("garbage")),
            Err(ProviderError::InvalidInput(_))
        ));
    }

    #[test]
    fn horizon_is_the_least_advanced_list() {
        use Reach::*;
        // A full list whose last row is at block 50 is complete through 49.
        assert_eq!(
            complete_through(Dir::Asc, Some(50), None),
            Through(Some(49))
        );
        assert_eq!(
            complete_through(Dir::Desc, Some(50), None),
            Through(Some(51))
        );
        // Fetched whole at `from`.
        assert_eq!(
            complete_through(Dir::Asc, Some(7), Some(7)),
            Through(Some(7))
        );
        assert_eq!(complete_through(Dir::Asc, None, None), End);
        assert_eq!(complete_through(Dir::Asc, Some(0), None), Through(None));

        assert_eq!(horizon(Dir::Asc, [End, End]), End);
        assert_eq!(horizon(Dir::Asc, [End, Through(Some(9))]), Through(Some(9)));
        assert_eq!(
            horizon(Dir::Asc, [Through(Some(20)), Through(Some(9))]),
            Through(Some(9))
        );
        assert_eq!(
            horizon(Dir::Desc, [Through(Some(20)), Through(Some(9))]),
            Through(Some(20))
        );
        assert_eq!(horizon(Dir::Asc, [Through(None), End]), Through(None));
    }

    #[test]
    fn next_page_starts_after_the_last_row() {
        use Reach::*;
        assert!(on_page(Dir::Asc, 9, Through(Some(9))));
        assert!(!on_page(Dir::Asc, 10, Through(Some(9))));
        assert!(on_page(Dir::Desc, 10, Through(Some(9))));
        assert!(on_page(Dir::Asc, u64::MAX, End));
        // Rows up to block 5 on a page complete through 9: blocks 6..=9 had no movement.
        assert_eq!(
            next_key(Dir::Asc, Some(0), Some(5), Through(Some(9))),
            Some(6)
        );
        assert_eq!(
            next_key(Dir::Asc, Some(0), None, Through(Some(9))),
            Some(10)
        );
        assert_eq!(next_key(Dir::Asc, Some(0), Some(5), End), None);
        assert_eq!(
            next_key(Dir::Desc, None, Some(5), Through(Some(3))),
            Some(4)
        );
        assert_eq!(next_key(Dir::Desc, None, Some(0), Through(Some(0))), None);
    }
}
