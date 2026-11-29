//! Case files: an investigation kept on this computer, with the traces saved into it and the
//! investigator's notes (ADR-0013).
//!
//! Each case is a folder in the cases folder (`<app data>/cases/<case id>/`):
//!
//! - `case.json`: title, notes, a summary of every saved trace and the notes on addresses and
//!   transactions. Rewritten atomically; the previous version is kept as `case.json.bak`.
//! - `traces/<trace id>.json`: one saved trace exactly as the engine produced it (the request,
//!   the result with its data record, and what was on screen). Written once.
//!
//! Every change holds the case's lock file, so two windows (or the app and `chaintrail serve`)
//! never lose each other's changes. An edit of a note says what text it replaces and is
//! refused when that text changed meanwhile ([`ErrorKind::Conflict`]): nothing is overwritten
//! unseen. A saved trace is a record of what was found then; it is never re-run in place.

use std::path::{Path, PathBuf};

use ct_core::{Address, Chain};
use ct_providers::account::normalize_tx_hash;
use ct_providers::bitcoin::normalize_txid;
use ct_trace::Direction;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{ErrorKind, Result, ServiceError};
use crate::fsutil::{FileLock, write_atomic};
use crate::views::{AccountTraceRequest, AccountTraceView, TraceRequest, TraceView};

/// `format` of `case.json`.
pub const CASE_FORMAT: &str = "chaintrail-case";
/// `format` of a saved trace file.
pub const TRACE_FORMAT: &str = "chaintrail-case-trace";
/// `format` of an exported case (one file with the case and all its traces).
pub const EXPORT_FORMAT: &str = "chaintrail-case-export";
/// Version of all three formats. A file with a higher version was written by a newer
/// ChainTrail and is not read (or changed).
pub const FORMAT_VERSION: u32 = 1;

/// Longest case or trace title (characters).
pub const MAX_TITLE: usize = 200;
/// Longest case notes (characters).
pub const MAX_CASE_NOTES: usize = 200_000;
/// Longest note on a saved trace (characters).
pub const MAX_TRACE_NOTE: usize = 50_000;
/// Longest note on an address or transaction (characters).
pub const MAX_ANNOTATION: usize = 10_000;
/// Most traces in one case.
pub const MAX_TRACES: usize = 500;
/// Most notes on addresses and transactions in one case.
pub const MAX_ANNOTATIONS: usize = 20_000;
/// Largest saved screen state (bytes of JSON).
pub const MAX_VIEW_STATE: usize = 256 * 1024;

/// Which trace engine made a saved trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceKind {
    /// `btc_trace`: a [`TraceRequest`] and a [`TraceView`].
    Bitcoin,
    /// `account_trace` (Ethereum, Tron): an [`AccountTraceRequest`] and an [`AccountTraceView`].
    Account,
}

/// `case.json`: the case without its traces' contents. This is also what the UI gets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseFile {
    pub format: String,
    pub version: u32,
    /// Folder name: `YYYY-MM-DD-xxxxxx` (lowercase letters, digits and `-`).
    pub id: String,
    pub title: String,
    pub notes: String,
    pub created_at: u64,
    pub updated_at: u64,
    /// Number of the next saved trace (`t<n>`); numbers are never reused in a case.
    pub next_trace: u32,
    /// In the order they were saved.
    pub traces: Vec<CaseTraceEntry>,
    /// Notes on addresses and transactions, in the order they were first written.
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

/// A saved trace as the case lists it: enough to tell traces apart without opening them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseTraceEntry {
    /// `t1`, `t2`, …: the file `traces/<id>.json`.
    pub id: String,
    pub kind: TraceKind,
    pub title: String,
    pub note: String,
    /// When it was saved into the case (the trace itself ran at `generated_at`).
    pub saved_at: u64,
    pub chain: Chain,
    pub direction: Direction,
    /// The report's seed ("txid:vout", "hash → address (USDT)").
    pub seed: String,
    /// Traced amount in base units of `symbol` (a decimal string).
    pub seed_amount: String,
    pub symbol: String,
    pub decimals: u8,
    pub leads: usize,
    pub endpoints: usize,
    /// Stopped early or branches lost to data errors (the trace shows which).
    pub partial: bool,
    pub generated_at: u64,
    /// From the trace's data record (absent in traces made before it existed).
    pub tip_height: Option<u64>,
    pub label_digest: Option<String>,
    pub app_version: Option<String>,
    /// The trail of earlier traces this one continues ("first > … > previous").
    pub continued_from: Option<String>,
    /// The request that made it (as in the trace file), to run it again from the list.
    pub request: Value,
}

/// What a note is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationTarget {
    Address,
    Transaction,
}

/// The investigator's note on an address or a transaction. It is their own text, shown as
/// theirs: never a label and never used by the trace engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Annotation {
    pub chain: Chain,
    pub target: AnnotationTarget,
    /// The address or transaction id, normalised as trace reports write it.
    pub item: String,
    pub note: String,
    pub updated_at: u64,
}

/// `traces/<id>.json`: one saved trace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTrace {
    pub format: String,
    pub version: u32,
    pub id: String,
    pub kind: TraceKind,
    pub saved_at: u64,
    /// The request that made it (`btc_trace` or `account_trace`), to run it again.
    pub request: Value,
    /// The result as the engine returned it, with its data record.
    pub view: Value,
    /// What was on screen (selected lead, hidden flows, open groups): the UI's own record.
    #[serde(default)]
    pub view_state: Option<Value>,
}

/// One case in a single file, to move it to another computer or keep it with other records.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseExport {
    pub format: String,
    pub version: u32,
    pub exported_at: u64,
    pub app_version: String,
    pub case: CaseFile,
    pub traces: Vec<SavedTrace>,
}

/// A case as the list of cases shows it.
#[derive(Debug, Clone, Serialize)]
pub struct CaseSummary {
    pub id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub traces: usize,
    pub annotations: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CaseListView {
    /// Most recently changed first.
    pub cases: Vec<CaseSummary>,
    /// Case folders that could not be read (damaged, or written by a newer version): listed
    /// so a case never disappears without a word.
    pub problems: Vec<String>,
    /// Where the cases are kept.
    pub folder: String,
}

// ---- Requests --------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct CaseIdRequest {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaseCreateRequest {
    pub title: String,
    #[serde(default)]
    pub notes: Option<String>,
}

/// Change a case's title or notes. `previous_notes`: the notes the editor started from; the
/// change is refused if the stored notes differ (changed in another window).
#[derive(Debug, Clone, Deserialize)]
pub struct CaseUpdateRequest {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub previous_notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaseAddTraceRequest {
    pub id: String,
    pub kind: TraceKind,
    pub request: Value,
    pub view: Value,
    #[serde(default)]
    pub view_state: Option<Value>,
    /// Defaults to "Forward/Backward from <seed>".
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaseTraceRequest {
    pub id: String,
    pub trace: String,
}

/// Change a saved trace's title, note or screen state (never its result).
#[derive(Debug, Clone, Deserialize)]
pub struct CaseUpdateTraceRequest {
    pub id: String,
    pub trace: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub previous_note: Option<String>,
    #[serde(default)]
    pub view_state: Option<Value>,
}

/// Write (or, with an empty note, remove) a note on an address or transaction.
#[derive(Debug, Clone, Deserialize)]
pub struct CaseAnnotateRequest {
    pub id: String,
    pub chain: Chain,
    pub target: AnnotationTarget,
    pub item: String,
    pub note: String,
    /// The note the editor started from ("" for a new one); refused if the stored one differs.
    #[serde(default)]
    pub previous: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaseImportRequest {
    pub bundle: Value,
}

/// A saved trace with the case's entry for it.
#[derive(Debug, Clone, Serialize)]
pub struct CaseTraceView {
    pub case_id: String,
    pub case_title: String,
    pub entry: CaseTraceEntry,
    pub request: Value,
    pub view: Value,
    pub view_state: Option<Value>,
}

// ---- The store -------------------------------------------------------------------------

/// The cases folder.
#[derive(Debug, Clone)]
pub struct CaseStore {
    dir: PathBuf,
}

/// Seconds since 1970 (tests set their own clock through the requests' results only).
fn now() -> u64 {
    crate::now_secs()
}

fn conflict(what: &str) -> ServiceError {
    ServiceError::new(
        ErrorKind::Conflict,
        format!(
            "The {what} changed in another window since you opened it, so your change was not saved. Reload to see the other change (copy your text first)."
        ),
    )
}

/// Bounded plain text: no control characters other than tab and line breaks (and none at all
/// in a title). Returned with line breaks as `\n`.
fn check_text(what: &str, s: &str, max: usize, multiline: bool) -> Result<String> {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    if s.chars().count() > max {
        return Err(ServiceError::invalid(format!(
            "The {what} is too long (at most {max} characters)."
        )));
    }
    let bad = s.chars().any(|c| {
        (c.is_control() && !(multiline && (c == '\n' || c == '\t')))
            || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    });
    if bad {
        return Err(ServiceError::invalid(format!(
            "The {what} contains control or text-direction characters; remove them."
        )));
    }
    Ok(s)
}

fn check_title(what: &str, s: &str) -> Result<String> {
    let t = check_text(what, s.trim(), MAX_TITLE, false)?;
    if t.is_empty() {
        return Err(ServiceError::invalid(format!("Give the {what} a name.")));
    }
    Ok(t)
}

/// Case ids are folder names: refuse anything else (no `..`, no separators).
fn check_case_id(id: &str) -> Result<&str> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(id)
    } else {
        Err(ServiceError::invalid(format!("not a case id: {id:?}")))
    }
}

fn check_trace_id(id: &str) -> Result<&str> {
    let ok = id.len() >= 2
        && id.len() <= 10
        && id.starts_with('t')
        && id[1..].bytes().all(|b| b.is_ascii_digit())
        && !id[1..].starts_with('0');
    if ok {
        Ok(id)
    } else {
        Err(ServiceError::invalid(format!(
            "not a saved trace id: {id:?}"
        )))
    }
}

fn not_found(id: &str) -> ServiceError {
    ServiceError::new(
        ErrorKind::NotFound,
        format!("There is no case {id} on this computer (it may have been deleted)."),
    )
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path, format: &str) -> Result<T> {
    let bytes = std::fs::read(path)?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|e| ServiceError::internal(format!("{} is damaged ({e})", path.display())))?;
    check_format(&value, format, &path.display().to_string())?;
    T::deserialize(&value)
        .map_err(|e| ServiceError::internal(format!("{} is damaged ({e})", path.display())))
}

/// The file says what it is, and a version this ChainTrail can read.
fn check_format(value: &Value, format: &str, name: &str) -> Result<()> {
    let f = value.get("format").and_then(Value::as_str);
    if f != Some(format) {
        return Err(ServiceError::invalid(format!(
            "{name} is not a ChainTrail {} file",
            match format {
                CASE_FORMAT => "case",
                TRACE_FORMAT => "saved trace",
                _ => "case export",
            }
        )));
    }
    let v = value.get("version").and_then(Value::as_u64).unwrap_or(0);
    if v > u64::from(FORMAT_VERSION) {
        return Err(ServiceError::invalid(format!(
            "{name} was written by a newer version of ChainTrail (format version {v}); update ChainTrail to open it"
        )));
    }
    Ok(())
}

/// Checks a trace before it is saved: the request and the result read as the engine's own,
/// and the result is the trace the request asks for. Returns the entry the case lists.
fn summarize(id: String, kind: TraceKind, request: &Value, view: &Value) -> Result<CaseTraceEntry> {
    let bad = |what: &str, e: serde_json::Error| {
        ServiceError::invalid(format!("not a ChainTrail trace {what}: {e}"))
    };
    let entry = |chain,
                 direction,
                 seed: String,
                 seed_amount: String,
                 symbol: String,
                 decimals,
                 leads: Vec<(bool, bool)>,
                 generated_at,
                 data: Option<&crate::views::TraceData>,
                 continued_from: Option<String>| CaseTraceEntry {
        id,
        kind,
        title: String::new(),
        note: String::new(),
        saved_at: now(),
        chain,
        direction,
        seed,
        seed_amount,
        symbol,
        decimals,
        endpoints: leads.iter().filter(|(e, _)| *e).count(),
        partial: leads.iter().any(|(_, p)| *p),
        leads: leads.len(),
        generated_at,
        tip_height: data.and_then(|d| d.tip_height),
        label_digest: data.map(|d| d.labels.digest.clone()),
        app_version: data.map(|d| d.app_version.clone()),
        continued_from,
        request: request.clone(),
    };
    use ct_trace::{LeadKind, StopReason};
    let lead = |k: &LeadKind| {
        (
            matches!(k, LeadKind::Endpoint),
            matches!(
                k,
                LeadKind::Unexplored {
                    stop: StopReason::Stopped | StopReason::Error(_)
                }
            ),
        )
    };
    match kind {
        TraceKind::Bitcoin => {
            let req = TraceRequest::deserialize(request).map_err(|e| bad("request", e))?;
            let v = TraceView::deserialize(view).map_err(|e| bad("result", e))?;
            let r = &v.report;
            let seed_tx = r.seed.split([':', ' ']).next().unwrap_or_default();
            if normalize_txid(&req.txid)? != seed_tx || req.direction != r.direction {
                return Err(ServiceError::invalid(
                    "the trace result does not belong to its request",
                ));
            }
            Ok(entry(
                Chain::Bitcoin,
                r.direction,
                r.seed.clone(),
                r.seed_amount.to_string(),
                "BTC".into(),
                8,
                r.leads.iter().map(|l| lead(&l.kind)).collect(),
                v.generated_at,
                v.data.as_ref(),
                r.config.continued_from.clone(),
            ))
        }
        TraceKind::Account => {
            let req = AccountTraceRequest::deserialize(request).map_err(|e| bad("request", e))?;
            let v = AccountTraceView::deserialize(view).map_err(|e| bad("result", e))?;
            let r = &v.report;
            if req.chain != r.chain
                || normalize_tx_hash(r.chain, &req.hash)? != r.seed_tx
                || req.direction != r.direction
            {
                return Err(ServiceError::invalid(
                    "the trace result does not belong to its request",
                ));
            }
            Ok(entry(
                r.chain,
                r.direction,
                r.seed.clone(),
                r.seed_amount.to_string(),
                r.seed_asset.symbol.clone(),
                r.seed_asset.decimals,
                r.leads.iter().map(|l| lead(&l.kind)).collect(),
                v.generated_at,
                v.data.as_ref(),
                r.config.continued_from.clone(),
            ))
        }
    }
}

/// "Forward from 1a2b3c4d…:0" (the seed shortened as the UI shows it).
fn default_title(e: &CaseTraceEntry) -> String {
    let dir = match e.direction {
        Direction::Forward => "Forward",
        Direction::Backward => "Backward",
    };
    let short = |s: &str| {
        if s.len() > 16 && s.is_ascii() {
            format!("{}…{}", &s[..8], &s[s.len() - 6..])
        } else {
            s.to_string()
        }
    };
    let seed: Vec<String> = e
        .seed
        .split(' ')
        .map(|part| match part.split_once(':') {
            Some((tx, vout)) => format!("{}:{vout}", short(tx)),
            None => short(part),
        })
        .collect();
    let chain = match e.chain {
        Chain::Bitcoin => "",
        Chain::Ethereum => " on Ethereum",
        Chain::Tron => " on Tron",
    };
    format!("{dir}{chain} from {}", seed.join(" "))
}

fn check_view_state(v: Option<Value>) -> Result<Option<Value>> {
    match v {
        Some(Value::Null) | None => Ok(None),
        Some(v) => {
            if serde_json::to_vec(&v)
                .map(|b| b.len())
                .unwrap_or(usize::MAX)
                > MAX_VIEW_STATE
            {
                return Err(ServiceError::invalid("the saved screen state is too large"));
            }
            Ok(Some(v))
        }
    }
}

/// The address or transaction id as trace reports write it.
fn normalize_item(chain: Chain, target: AnnotationTarget, item: &str) -> Result<String> {
    let item = item.trim();
    Ok(match target {
        AnnotationTarget::Address => Address::parse(chain, item)?.to_string(),
        AnnotationTarget::Transaction => match chain {
            Chain::Bitcoin => normalize_txid(item)?,
            c => normalize_tx_hash(c, item)?,
        },
    })
}

impl CaseStore {
    pub fn new(dir: PathBuf) -> Self {
        CaseStore { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn case_dir(&self, id: &str) -> Result<PathBuf> {
        Ok(self.dir.join(check_case_id(id)?))
    }

    fn lock(&self, id: &str) -> Result<FileLock> {
        let dir = self.case_dir(id)?;
        if !dir.join("case.json").exists() {
            return Err(not_found(id));
        }
        FileLock::acquire(
            dir.join("case.lock"),
            "the case is busy (another ChainTrail window is saving it); try again",
        )
    }

    fn read(&self, id: &str) -> Result<CaseFile> {
        let path = self.case_dir(id)?.join("case.json");
        if !path.exists() {
            return Err(not_found(id));
        }
        read_json(&path, CASE_FORMAT)
    }

    fn write(&self, case: &mut CaseFile) -> Result<()> {
        case.updated_at = now().max(case.updated_at);
        case.version = FORMAT_VERSION;
        let path = self.case_dir(&case.id)?.join("case.json");
        let json =
            serde_json::to_vec_pretty(case).map_err(|e| ServiceError::internal(e.to_string()))?;
        write_atomic(&path, json)?;
        Ok(())
    }

    /// Read, change and write one case under its lock.
    fn change(&self, id: &str, f: impl FnOnce(&mut CaseFile) -> Result<()>) -> Result<CaseFile> {
        let _lock = self.lock(id)?;
        let mut case = self.read(id)?;
        f(&mut case)?;
        self.write(&mut case)?;
        Ok(case)
    }

    pub fn list(&self) -> CaseListView {
        let mut cases = Vec::new();
        let mut problems = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !e.path().is_dir() || check_case_id(&name).is_err() {
                    continue;
                }
                if !e.path().join("case.json").exists() {
                    // A folder still being created, or left by a failed import.
                    continue;
                }
                match self.read(&name) {
                    Ok(c) => cases.push(CaseSummary {
                        id: c.id,
                        title: c.title,
                        created_at: c.created_at,
                        updated_at: c.updated_at,
                        traces: c.traces.len(),
                        annotations: c.annotations.len(),
                    }),
                    Err(err) => problems.push(format!("Case {name} could not be read: {err}")),
                }
            }
        }
        cases.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        problems.sort();
        CaseListView {
            cases,
            problems,
            folder: self.dir.display().to_string(),
        }
    }

    /// A new, empty case folder with a fresh id.
    fn new_folder(&self) -> Result<String> {
        std::fs::create_dir_all(&self.dir)?;
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let day = &ct_core::time::format_utc(t.as_secs())[..10];
        let mut seed = t.as_nanos() as u64 ^ (u64::from(std::process::id()) << 32);
        for _ in 0..64 {
            // splitmix64: spreads the clock over the six hex digits.
            seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let id = format!("{day}-{:06x}", z & 0xFF_FFFF);
            match std::fs::create_dir(self.dir.join(&id)) {
                Ok(()) => return Ok(id),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err(ServiceError::internal("could not find a free case id"))
    }

    pub fn create(&self, req: CaseCreateRequest) -> Result<CaseFile> {
        let title = check_title("case", &req.title)?;
        let notes = check_text(
            "case notes",
            req.notes.as_deref().unwrap_or(""),
            MAX_CASE_NOTES,
            true,
        )?;
        let id = self.new_folder()?;
        let t = now();
        let mut case = CaseFile {
            format: CASE_FORMAT.into(),
            version: FORMAT_VERSION,
            id,
            title,
            notes,
            created_at: t,
            updated_at: t,
            next_trace: 1,
            traces: Vec::new(),
            annotations: Vec::new(),
        };
        if let Err(e) = self.write(&mut case) {
            let _ = std::fs::remove_dir_all(self.dir.join(&case.id));
            return Err(e);
        }
        Ok(case)
    }

    pub fn get(&self, id: &str) -> Result<CaseFile> {
        self.read(id)
    }

    pub fn update(&self, req: CaseUpdateRequest) -> Result<CaseFile> {
        let title = req
            .title
            .as_deref()
            .map(|t| check_title("case", t))
            .transpose()?;
        let notes = req
            .notes
            .as_deref()
            .map(|n| check_text("case notes", n, MAX_CASE_NOTES, true))
            .transpose()?;
        let previous = req
            .previous_notes
            .as_deref()
            .map(|n| n.replace("\r\n", "\n").replace('\r', "\n"));
        self.change(&req.id, |c| {
            if let Some(n) = notes {
                if previous.as_ref().is_some_and(|p| *p != c.notes) {
                    return Err(conflict("case notes"));
                }
                c.notes = n;
            }
            if let Some(t) = title {
                c.title = t;
            }
            Ok(())
        })
    }

    /// Deletes the case folder and everything in it.
    pub fn delete(&self, id: &str) -> Result<()> {
        let dir = self.case_dir(id)?;
        if !dir.join("case.json").exists() {
            return Err(not_found(id));
        }
        let lock = self.lock(id)?;
        // Moved out of the cases folder first, so a half-deleted case is never listed.
        let gone = self.dir.join(format!(".deleting-{id}"));
        let _ = std::fs::remove_dir_all(&gone);
        std::fs::rename(&dir, &gone)?;
        drop(lock);
        std::fs::remove_dir_all(&gone)?;
        Ok(())
    }

    pub fn add_trace(&self, req: CaseAddTraceRequest) -> Result<CaseFile> {
        let title = req
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(|t| check_title("trace", t))
            .transpose()?;
        let note = check_text(
            "trace note",
            req.note.as_deref().unwrap_or(""),
            MAX_TRACE_NOTE,
            true,
        )?;
        let view_state = check_view_state(req.view_state)?;
        // Checked before the lock: reading a large result takes a moment.
        let mut entry = summarize(String::new(), req.kind, &req.request, &req.view)?;
        let mut saved = SavedTrace {
            format: TRACE_FORMAT.into(),
            version: FORMAT_VERSION,
            id: String::new(),
            kind: req.kind,
            saved_at: entry.saved_at,
            request: req.request,
            view: req.view,
            view_state,
        };
        self.change(&req.id, |c| {
            if c.traces.len() >= MAX_TRACES {
                return Err(ServiceError::invalid(format!(
                    "A case holds at most {MAX_TRACES} traces; start another case."
                )));
            }
            let id = format!("t{}", c.next_trace);
            c.next_trace += 1;
            entry.id = id.clone();
            entry.title = title.unwrap_or_else(|| default_title(&entry));
            entry.note = note;
            saved.id = id.clone();
            let dir = self.case_dir(&c.id)?.join("traces");
            std::fs::create_dir_all(&dir)?;
            let json =
                serde_json::to_vec(&saved).map_err(|e| ServiceError::internal(e.to_string()))?;
            write_atomic(&dir.join(format!("{id}.json")), json)?;
            c.traces.push(entry);
            Ok(())
        })
    }

    fn read_trace(&self, id: &str, trace: &str) -> Result<SavedTrace> {
        let path = self
            .case_dir(id)?
            .join("traces")
            .join(format!("{}.json", check_trace_id(trace)?));
        if !path.exists() {
            return Err(ServiceError::new(
                ErrorKind::NotFound,
                format!("The saved trace {trace} is missing from case {id}."),
            ));
        }
        read_json(&path, TRACE_FORMAT)
    }

    pub fn trace(&self, id: &str, trace: &str) -> Result<CaseTraceView> {
        check_trace_id(trace)?;
        let case = self.read(id)?;
        let entry = case
            .traces
            .iter()
            .find(|t| t.id == trace)
            .cloned()
            .ok_or_else(|| {
                ServiceError::new(
                    ErrorKind::NotFound,
                    format!("Case {id} has no saved trace {trace} (it may have been removed)."),
                )
            })?;
        let saved = self.read_trace(id, trace)?;
        Ok(CaseTraceView {
            case_id: case.id,
            case_title: case.title,
            entry,
            request: saved.request,
            view: saved.view,
            view_state: saved.view_state,
        })
    }

    pub fn update_trace(&self, req: CaseUpdateTraceRequest) -> Result<CaseFile> {
        let trace = check_trace_id(&req.trace)?.to_string();
        let title = req
            .title
            .as_deref()
            .map(|t| check_title("trace", t))
            .transpose()?;
        let note = req
            .note
            .as_deref()
            .map(|n| check_text("trace note", n, MAX_TRACE_NOTE, true))
            .transpose()?;
        let previous = req
            .previous_note
            .as_deref()
            .map(|n| n.replace("\r\n", "\n").replace('\r', "\n"));
        let view_state = match req.view_state {
            Some(v) => Some(check_view_state(Some(v))?),
            None => None,
        };
        self.change(&req.id, |c| {
            let e = c.traces.iter_mut().find(|t| t.id == trace).ok_or_else(|| {
                ServiceError::new(ErrorKind::NotFound, format!("no saved trace {trace}"))
            })?;
            if let Some(n) = note {
                if previous.as_ref().is_some_and(|p| *p != e.note) {
                    return Err(conflict("trace note"));
                }
                e.note = n;
            }
            if let Some(t) = title {
                e.title = t;
            }
            if let Some(state) = view_state {
                let mut saved = self.read_trace(&c.id, &trace)?;
                saved.view_state = state;
                let json = serde_json::to_vec(&saved)
                    .map_err(|e| ServiceError::internal(e.to_string()))?;
                let path = self
                    .case_dir(&c.id)?
                    .join("traces")
                    .join(format!("{trace}.json"));
                write_atomic(&path, json)?;
                // Only the newest copy of a large trace is kept.
                let _ = std::fs::remove_file(path.with_extension("json.bak"));
            }
            Ok(())
        })
    }

    pub fn remove_trace(&self, id: &str, trace: &str) -> Result<CaseFile> {
        let trace = check_trace_id(trace)?.to_string();
        self.change(id, |c| {
            let before = c.traces.len();
            c.traces.retain(|t| t.id != trace);
            if c.traces.len() == before {
                return Err(ServiceError::new(
                    ErrorKind::NotFound,
                    format!("no saved trace {trace}"),
                ));
            }
            let path = self
                .case_dir(&c.id)?
                .join("traces")
                .join(format!("{trace}.json"));
            let _ = std::fs::remove_file(&path);
            Ok(())
        })
    }

    pub fn annotate(&self, req: CaseAnnotateRequest) -> Result<CaseFile> {
        let item = normalize_item(req.chain, req.target, &req.item)?;
        let note = check_text("note", req.note.trim_end(), MAX_ANNOTATION, true)?;
        let previous = req
            .previous
            .as_deref()
            .map(|n| n.replace("\r\n", "\n").replace('\r', "\n"));
        self.change(&req.id, |c| {
            let at = c
                .annotations
                .iter()
                .position(|a| a.chain == req.chain && a.target == req.target && a.item == item);
            let current = at.map(|i| c.annotations[i].note.as_str()).unwrap_or("");
            if previous.as_deref().is_some_and(|p| p.trim_end() != current) {
                return Err(conflict("note"));
            }
            match (at, note.trim().is_empty()) {
                (Some(i), true) => {
                    c.annotations.remove(i);
                }
                (Some(i), false) => {
                    c.annotations[i].note = note;
                    c.annotations[i].updated_at = now();
                }
                (None, true) => {}
                (None, false) => {
                    if c.annotations.len() >= MAX_ANNOTATIONS {
                        return Err(ServiceError::invalid(format!(
                            "A case holds at most {MAX_ANNOTATIONS} notes on addresses and transactions."
                        )));
                    }
                    c.annotations.push(Annotation {
                        chain: req.chain,
                        target: req.target,
                        item,
                        note,
                        updated_at: now(),
                    });
                }
            }
            Ok(())
        })
    }

    pub fn export(&self, id: &str) -> Result<CaseExport> {
        // Under the lock, so the traces listed are the traces included.
        let _lock = self.lock(id)?;
        let case = self.read(id)?;
        let traces = case
            .traces
            .iter()
            .map(|t| self.read_trace(id, &t.id))
            .collect::<Result<Vec<_>>>()?;
        Ok(CaseExport {
            format: EXPORT_FORMAT.into(),
            version: FORMAT_VERSION,
            exported_at: now(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            case,
            traces,
        })
    }

    /// Adds an exported case as a new case (a new id: an import never replaces a case). Every
    /// trace and note is checked as if it were saved here.
    pub fn import(&self, bundle: Value) -> Result<CaseFile> {
        check_format(&bundle, EXPORT_FORMAT, "This file")?;
        let export = CaseExport::deserialize(&bundle)
            .map_err(|e| ServiceError::invalid(format!("This case file is damaged: {e}")))?;
        let src = export.case;
        if src.traces.len() > MAX_TRACES || src.annotations.len() > MAX_ANNOTATIONS {
            return Err(ServiceError::invalid(
                "This case file holds too many traces or notes.",
            ));
        }
        let mut case = CaseFile {
            format: CASE_FORMAT.into(),
            version: FORMAT_VERSION,
            id: String::new(),
            title: check_title("case", &src.title)?,
            notes: check_text("case notes", &src.notes, MAX_CASE_NOTES, true)?,
            created_at: src.created_at,
            updated_at: now(),
            next_trace: 1,
            traces: Vec::new(),
            annotations: Vec::new(),
        };
        let mut files = Vec::new();
        for entry in &src.traces {
            let saved = export
                .traces
                .iter()
                .find(|t| t.id == entry.id)
                .ok_or_else(|| {
                    ServiceError::invalid(format!("This case file lacks its trace {}.", entry.id))
                })?;
            let n = case.next_trace;
            case.next_trace += 1;
            let id = format!("t{n}");
            let mut e = summarize(id.clone(), saved.kind, &saved.request, &saved.view)?;
            e.title = check_title("trace", &entry.title)?;
            e.note = check_text("trace note", &entry.note, MAX_TRACE_NOTE, true)?;
            e.saved_at = entry.saved_at;
            let file = SavedTrace {
                format: TRACE_FORMAT.into(),
                version: FORMAT_VERSION,
                id: id.clone(),
                kind: saved.kind,
                saved_at: entry.saved_at,
                request: saved.request.clone(),
                view: saved.view.clone(),
                view_state: check_view_state(saved.view_state.clone())?,
            };
            case.traces.push(e);
            files.push(file);
        }
        for a in &src.annotations {
            case.annotations.push(Annotation {
                chain: a.chain,
                target: a.target,
                item: normalize_item(a.chain, a.target, &a.item)?,
                note: check_text("note", &a.note, MAX_ANNOTATION, true)?,
                updated_at: a.updated_at,
            });
        }
        case.id = self.new_folder()?;
        let written = (|| -> Result<()> {
            let dir = self.dir.join(&case.id).join("traces");
            std::fs::create_dir_all(&dir)?;
            for f in &files {
                let json =
                    serde_json::to_vec(f).map_err(|e| ServiceError::internal(e.to_string()))?;
                write_atomic(&dir.join(format!("{}.json", f.id)), json)?;
            }
            // Last: the case appears in the list only once all its traces are written.
            self.write(&mut case)
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_dir_all(self.dir.join(&case.id));
            return Err(e);
        }
        Ok(case)
    }
}

#[cfg(test)]
mod tests;
