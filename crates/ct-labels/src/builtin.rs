//! Label packs compiled into the binary, from `data/labels/*.toml` (see `build.rs`).

/// `(file name, contents)` of every built-in pack.
pub fn builtin_packs() -> &'static [(&'static str, &'static str)] {
    BUILTIN
}

const BUILTIN: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/builtin_packs.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_pack_is_valid() {
        let index = crate::LabelIndex::with_builtin().unwrap();
        assert_eq!(index.packs().len(), BUILTIN.len());
        assert!(BUILTIN.iter().any(|(n, _)| *n == "ofac-sdn.toml"));
    }

    #[test]
    fn ofac_snapshot_covers_ethereum_and_tron() {
        let (_, text) = BUILTIN.iter().find(|(n, _)| *n == "ofac-sdn.toml").unwrap();
        let labels = crate::PackFile::parse(text, "ofac-sdn")
            .unwrap()
            .labels()
            .unwrap();
        let count = |chain| labels.iter().filter(|l| l.address.chain() == chain).count();
        // The 2026-11-23 snapshot has 353 Tron (TRX, USDT-TRC20) and 128 Ethereum labels; a
        // refresh with far fewer points to an importer problem, not to OFAC.
        assert!(count(ct_core::Chain::Tron) > 100);
        assert!(count(ct_core::Chain::Ethereum) > 50);
        assert!(
            labels
                .iter()
                .all(|l| l.category == ct_core::EntityCategory::Sanctioned)
        );
    }
}
