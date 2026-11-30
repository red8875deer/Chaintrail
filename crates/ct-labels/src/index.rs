//! In-memory label index.

use std::collections::HashMap;
use std::path::Path;

use ct_core::{Address, Claim, Confidence, EntityCategory, Label, LabelLookup};

use crate::USER_PACK_ID;
use crate::error::LabelError;
use crate::pack::{PackFile, PackMeta};

/// A label with the pack it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelRecord {
    pub address: Address,
    pub entity: String,
    pub category: EntityCategory,
    pub confidence: Confidence,
    /// URL or reference where the label can be checked.
    pub source: String,
    pub note: Option<String>,
    pub pack_id: String,
    pub as_of: Option<String>,
}

impl LabelRecord {
    pub fn to_label(&self) -> Label {
        Label {
            address: self.address.clone(),
            entity: self.entity.clone(),
            category: self.category,
            claim: Claim::Attribution {
                source: self.pack_id.clone(),
                confidence: self.confidence,
                as_of: self.as_of.clone(),
                url: Some(self.source.clone()),
            },
            note: self.note.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PackSummary {
    pub meta: PackMeta,
    pub labels: usize,
    /// Where it was loaded from: "built-in" or a file path.
    pub origin: String,
    /// The pack's file name, never its folder (built-in packs: their file in `data/labels`);
    /// `None` for a pack added without a file ([`LabelIndex::add_pack`]).
    pub file: Option<String>,
    /// SHA3-256 of the pack file (lowercase hex): which version of the pack was used. Anyone
    /// can check it against the file (`openssl dgst -sha3-256 <file>`). A pack added without
    /// its file ([`LabelIndex::add_pack`]) is hashed as [`PackFile::to_toml`] writes it.
    pub digest: String,
}

/// SHA3-256 of `bytes`, lowercase hex.
pub fn sha3_hex(bytes: &[u8]) -> String {
    use sha3::{Digest, Sha3_256};
    Sha3_256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// All loaded labels, indexed by address.
#[derive(Debug, Default)]
pub struct LabelIndex {
    packs: Vec<PackSummary>,
    by_address: HashMap<Address, Vec<LabelRecord>>,
}

impl LabelIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Index of the packs compiled into the binary.
    pub fn with_builtin() -> Result<Self, LabelError> {
        let mut index = Self::new();
        for (name, text) in crate::builtin_packs() {
            index.add_pack_text(text, name, "built-in")?;
        }
        Ok(index)
    }

    /// Add a pack. A pack with the same id as an existing one replaces it (so a freshly
    /// downloaded OFAC list replaces the built-in snapshot).
    pub fn add_pack(&mut self, pack: PackFile, origin: &str) -> Result<usize, LabelError> {
        let digest = sha3_hex(pack.to_toml().as_bytes());
        self.insert(pack, origin, digest, None)
    }

    /// Parse a pack file's text and add it ([`Self::add_pack`]), recording the file's digest.
    pub fn add_pack_text(
        &mut self,
        text: &str,
        name_for_errors: &str,
        origin: &str,
    ) -> Result<usize, LabelError> {
        let pack = PackFile::parse(text, name_for_errors)?;
        let file = Path::new(name_for_errors)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        self.insert(pack, origin, sha3_hex(text.as_bytes()), file)
    }

    fn insert(
        &mut self,
        pack: PackFile,
        origin: &str,
        digest: String,
        file: Option<String>,
    ) -> Result<usize, LabelError> {
        let labels = pack.labels()?;
        let id = pack.pack.id.clone();
        if self.packs.iter().any(|p| p.meta.id == id) {
            self.packs.retain(|p| p.meta.id != id);
            for list in self.by_address.values_mut() {
                list.retain(|r| r.pack_id != id);
            }
            self.by_address.retain(|_, list| !list.is_empty());
        }
        let count = labels.len();
        for l in labels {
            let record = LabelRecord {
                address: l.address.clone(),
                entity: l.entity,
                category: l.category,
                confidence: l.confidence,
                source: l.source,
                note: l.note,
                pack_id: id.clone(),
                as_of: pack.pack.as_of.clone(),
            };
            let list = self.by_address.entry(l.address).or_default();
            if !list.contains(&record) {
                list.push(record);
            }
        }
        self.packs.push(PackSummary {
            meta: pack.pack,
            labels: count,
            origin: origin.to_string(),
            file,
            digest,
        });
        Ok(count)
    }

    /// Load every `*.toml` pack in `dir` (sorted by file name). A missing folder is fine.
    /// As [`Self::load_dir`], but a pack that cannot be read or parsed is skipped and
    /// reported (one damaged file must not stop the app); returns labels added and problems.
    pub fn load_dir_lenient(&mut self, dir: &Path) -> (usize, Vec<String>) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (0, Vec::new()),
            Err(e) => return (0, vec![format!("{}: {e}", dir.display())]),
        };
        let mut paths: Vec<_> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        paths.sort();
        let mut total = 0;
        let mut problems = Vec::new();
        for p in paths {
            let name = p.display().to_string();
            let loaded = std::fs::read_to_string(&p)
                .map_err(|e| e.to_string())
                .and_then(|text| {
                    self.add_pack_text(&text, &name, &name)
                        .map_err(|e| e.to_string())
                });
            match loaded {
                Ok(n) => total += n,
                Err(e) => problems.push(format!("label pack {name} was skipped: {e}")),
            }
        }
        (total, problems)
    }

    pub fn load_dir(&mut self, dir: &Path) -> Result<usize, LabelError> {
        let io = |e| LabelError::Io {
            path: dir.display().to_string(),
            source: e,
        };
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(io(e)),
        };
        let mut paths: Vec<_> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        paths.sort();
        let mut total = 0;
        for p in paths {
            let text = std::fs::read_to_string(&p).map_err(|e| LabelError::Io {
                path: p.display().to_string(),
                source: e,
            })?;
            let name = p.display().to_string();
            total += self.add_pack_text(&text, &name, &name)?;
        }
        Ok(total)
    }

    /// Every label for `address`, best first.
    pub fn all(&self, address: &Address) -> Vec<&LabelRecord> {
        let mut v: Vec<&LabelRecord> = self
            .by_address
            .get(address)
            .map(|l| l.iter().collect())
            .unwrap_or_default();
        v.sort_by_key(|r| rank(r));
        v
    }

    pub fn packs(&self) -> &[PackSummary] {
        &self.packs
    }

    /// One digest for all the label data in use: SHA3-256 over each pack's id and digest,
    /// sorted by id (`id digest` lines). Two indexes with the same packs give the same value.
    pub fn digest(&self) -> String {
        let mut lines: Vec<String> = self
            .packs
            .iter()
            .map(|p| format!("{} {}\n", p.meta.id, p.digest))
            .collect();
        lines.sort();
        sha3_hex(lines.concat().as_bytes())
    }

    /// Number of labelled addresses.
    pub fn len(&self) -> usize {
        self.by_address.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_address.is_empty()
    }
}

/// Sort key: strongest confidence, then sanctions (most important to surface), then the
/// user's own labels, then load order.
fn rank(r: &LabelRecord) -> (std::cmp::Reverse<Confidence>, bool, bool) {
    (
        std::cmp::Reverse(r.confidence),
        r.category != EntityCategory::Sanctioned,
        r.pack_id != USER_PACK_ID,
    )
}

impl LabelLookup for LabelIndex {
    fn lookup(&self, address: &Address) -> Option<Label> {
        self.all(address).first().map(|r| r.to_label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ct_core::Chain;

    fn pack(id: &str, entity: &str, category: &str, confidence: &str) -> PackFile {
        PackFile::parse(
            &format!(
                r#"
[pack]
id = "{id}"
title = "t"
source = "https://example.org/{id}"
licence = "CC0"
category = "{category}"
confidence = "{confidence}"
[[group]]
entity = "{entity}"
bitcoin = ["1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa"]
"#
            ),
            id,
        )
        .unwrap()
    }

    fn genesis() -> Address {
        Address::parse(Chain::Bitcoin, "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa").unwrap()
    }

    #[test]
    fn best_label_wins() {
        let mut i = LabelIndex::new();
        i.add_pack(pack("a", "Low One", "exchange", "low"), "test")
            .unwrap();
        i.add_pack(pack("b", "Sanctioned One", "sanctioned", "high"), "test")
            .unwrap();
        i.add_pack(pack("c", "Exchange One", "exchange", "high"), "test")
            .unwrap();
        let best = i.lookup(&genesis()).unwrap();
        assert_eq!(best.entity, "Sanctioned One");
        assert!(matches!(best.claim, Claim::Attribution { ref source, .. } if source == "b"));
        assert_eq!(i.all(&genesis()).len(), 3);
        assert_eq!(i.len(), 1);
    }

    #[test]
    fn user_labels_win_ties() {
        let mut i = LabelIndex::new();
        i.add_pack(pack("c", "Exchange One", "exchange", "high"), "test")
            .unwrap();
        i.add_pack(pack(USER_PACK_ID, "My Label", "exchange", "high"), "test")
            .unwrap();
        assert_eq!(i.lookup(&genesis()).unwrap().entity, "My Label");
    }

    #[test]
    fn digests_identify_pack_versions() {
        let text = "[pack]\nid = \"a\"\ntitle = \"t\"\nsource = \"https://example.org\"\nlicence = \"CC0\"\ncategory = \"exchange\"\nconfidence = \"high\"\n[[group]]\nentity = \"E\"\nbitcoin = [\"1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa\"]\n";
        let mut i = LabelIndex::new();
        i.add_pack_text(text, "a.toml", "test").unwrap();
        // The file's own digest, as `openssl dgst -sha3-256` prints it.
        assert_eq!(i.packs()[0].digest, sha3_hex(text.as_bytes()));
        assert_eq!(
            sha3_hex(b""),
            "a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a"
        );
        let first = i.digest();
        let mut same = LabelIndex::new();
        same.add_pack_text(text, "copy.toml", "elsewhere").unwrap();
        assert_eq!(same.digest(), first, "same packs, same digest");
        // A changed pack (one more address) changes both digests.
        let mut changed = LabelIndex::new();
        changed
            .add_pack_text(
                &text.replace("\"]", "\", \"1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2\"]"),
                "a.toml",
                "test",
            )
            .unwrap();
        assert_ne!(changed.packs()[0].digest, i.packs()[0].digest);
        assert_ne!(changed.digest(), first);
        // Built-in packs are hashed as the files in data/labels.
        let builtin = LabelIndex::with_builtin().unwrap();
        let (name, text) = crate::builtin_packs()[0];
        let id = PackFile::parse(text, name).unwrap().pack.id;
        let p = builtin.packs().iter().find(|p| p.meta.id == id).unwrap();
        assert_eq!(p.digest, sha3_hex(text.as_bytes()));
    }

    #[test]
    fn same_id_replaces() {
        let mut i = LabelIndex::new();
        i.add_pack(pack("ofac-sdn", "Old", "sanctioned", "high"), "built-in")
            .unwrap();
        i.add_pack(pack("ofac-sdn", "New", "sanctioned", "high"), "download")
            .unwrap();
        assert_eq!(i.all(&genesis()).len(), 1);
        assert_eq!(i.lookup(&genesis()).unwrap().entity, "New");
        assert_eq!(i.packs().len(), 1);
        assert_eq!(i.packs()[0].origin, "download");
    }

    #[test]
    fn loads_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("x.toml"),
            pack("x", "X", "mixer", "medium").to_toml(),
        )
        .unwrap();
        std::fs::write(dir.path().join("ignore.txt"), "not a pack").unwrap();
        let mut i = LabelIndex::new();
        assert_eq!(i.load_dir(dir.path()).unwrap(), 1);
        assert_eq!(
            i.lookup(&genesis()).unwrap().category,
            EntityCategory::Mixer
        );
        assert_eq!(i.load_dir(&dir.path().join("missing")).unwrap(), 0);
    }
}
