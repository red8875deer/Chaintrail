//! ChainTrail desktop app: a Tauri window around the UI in `app/ui`.
//!
//! Every command maps one-to-one onto `ct_service::AppService`, with the same names and
//! request/response shapes as `chaintrail serve`. Commands take one argument named `req`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ct_service::views::*;
use ct_service::{AppService, ServiceConfig, ServiceError};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

/// Running traces by the id the page gave them, with the flag that stops each. A Stop that
/// arrives before its trace starts is kept briefly (`EARLY_STOP_KEEP`), marked `early`.
#[derive(Default)]
struct TraceRuns(Mutex<HashMap<String, Run>>);

struct Run {
    stop: Arc<AtomicBool>,
    early: bool,
    since: std::time::Instant,
}

const EARLY_STOP_KEEP: std::time::Duration = std::time::Duration::from_secs(60);
const MAX_RUNS: usize = 1_000;

/// Removes a trace from the registry when its command ends, only if the entry is its own.
struct Registration<'a> {
    runs: &'a TraceRuns,
    id: Option<String>,
    stop: Arc<AtomicBool>,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        if let Some(id) = &self.id {
            let mut r = self.runs.0.lock().unwrap();
            if r.get(id).is_some_and(|x| Arc::ptr_eq(&x.stop, &self.stop)) {
                r.remove(id);
            }
        }
    }
}

/// Request naming a running trace.
#[derive(Debug, Deserialize)]
struct TraceIdRequest {
    id: String,
}

/// Request type for commands without parameters.
#[derive(Debug, Default, Deserialize)]
struct Empty {}

/// Payload of the `trace_progress` event.
#[derive(Debug, Clone, Serialize)]
struct TraceProgress {
    /// The trace this belongs to (a page may have started a newer one).
    id: Option<String>,
    txs_examined: u32,
    pending: usize,
    leads: usize,
}

type Res<T> = Result<T, ServiceError>;

#[tauri::command]
fn status(service: State<'_, AppService>, req: Empty) -> StatusView {
    let _ = req;
    service.status()
}

#[tauri::command]
async fn resolve(service: State<'_, AppService>, req: ResolveRequest) -> Res<ResolveView> {
    service.resolve(req).await
}

#[tauri::command]
async fn account_tx(service: State<'_, AppService>, req: AccountTxRequest) -> Res<AccountTxView> {
    service.account_tx(req).await
}

#[tauri::command]
async fn account_address(
    service: State<'_, AppService>,
    req: AccountAddressRequest,
) -> Res<AccountAddressView> {
    service.account_address(req).await
}

#[tauri::command]
async fn btc_address(service: State<'_, AppService>, req: AddressRequest) -> Res<AddressView> {
    service.btc_address(req).await
}

#[tauri::command]
async fn btc_tx(service: State<'_, AppService>, req: TxRequest) -> Res<TxView> {
    service.btc_tx(req).await
}

#[tauri::command]
async fn btc_trace(
    app: tauri::AppHandle,
    service: State<'_, AppService>,
    runs: State<'_, TraceRuns>,
    req: TraceRequest,
    id: Option<String>,
) -> Res<TraceView> {
    // A Stop that arrived before this command is honoured.
    let stop = match &id {
        Some(id) => {
            let mut r = runs.0.lock().unwrap();
            match r.get_mut(id) {
                Some(run) if run.early => {
                    run.early = false;
                    run.stop.clone()
                }
                _ => {
                    let stop = Arc::new(AtomicBool::new(false));
                    r.insert(
                        id.clone(),
                        Run {
                            stop: stop.clone(),
                            early: false,
                            since: std::time::Instant::now(),
                        },
                    );
                    stop
                }
            }
        }
        None => Arc::new(AtomicBool::new(false)),
    };
    let _registered = Registration {
        runs: &runs,
        id: id.clone(),
        stop: stop.clone(),
    };
    let mut last = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let progress_id = id.clone();
    service
        .btc_trace_stoppable(
            req,
            &mut |p: ct_trace::Progress| {
                // At most ~10 events per second.
                if last.elapsed() >= std::time::Duration::from_millis(100) {
                    last = std::time::Instant::now();
                    let _ = app.emit(
                        "trace_progress",
                        TraceProgress {
                            id: progress_id.clone(),
                            txs_examined: p.txs_examined,
                            pending: p.pending,
                            leads: p.leads,
                        },
                    );
                }
            },
            &stop,
        )
        .await
}

#[tauri::command]
async fn account_trace(
    app: tauri::AppHandle,
    service: State<'_, AppService>,
    runs: State<'_, TraceRuns>,
    req: AccountTraceRequest,
    id: Option<String>,
) -> Res<AccountTraceView> {
    // A Stop that arrived before this command is honoured.
    let stop = match &id {
        Some(id) => {
            let mut r = runs.0.lock().unwrap();
            match r.get_mut(id) {
                Some(run) if run.early => {
                    run.early = false;
                    run.stop.clone()
                }
                _ => {
                    let stop = Arc::new(AtomicBool::new(false));
                    r.insert(
                        id.clone(),
                        Run {
                            stop: stop.clone(),
                            early: false,
                            since: std::time::Instant::now(),
                        },
                    );
                    stop
                }
            }
        }
        None => Arc::new(AtomicBool::new(false)),
    };
    let _registered = Registration {
        runs: &runs,
        id: id.clone(),
        stop: stop.clone(),
    };
    let mut last = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let progress_id = id.clone();
    service
        .account_trace_stoppable(
            req,
            &mut |p: ct_trace::Progress| {
                // At most ~10 events per second.
                if last.elapsed() >= std::time::Duration::from_millis(100) {
                    last = std::time::Instant::now();
                    let _ = app.emit(
                        "trace_progress",
                        TraceProgress {
                            id: progress_id.clone(),
                            txs_examined: p.txs_examined,
                            pending: p.pending,
                            leads: p.leads,
                        },
                    );
                }
            },
            &stop,
        )
        .await
}

/// Stop a running trace: it ends early with what it found.
#[tauri::command]
fn trace_stop(runs: State<'_, TraceRuns>, req: TraceIdRequest) {
    let mut r = runs.0.lock().unwrap();
    r.retain(|_, run| !run.early || run.since.elapsed() < EARLY_STOP_KEEP);
    match r.get(&req.id) {
        Some(run) => run.stop.store(true, Ordering::Relaxed),
        // Not started yet: remember the Stop for when it does.
        None if req.id.len() <= 64 && r.len() < MAX_RUNS => {
            r.insert(
                req.id,
                Run {
                    stop: Arc::new(AtomicBool::new(true)),
                    early: true,
                    since: std::time::Instant::now(),
                },
            );
        }
        None => {}
    }
}

#[tauri::command]
fn label_lookup(service: State<'_, AppService>, req: LabelLookupRequest) -> Res<Vec<LabelView>> {
    service.label_lookup(req)
}

#[tauri::command]
fn label_packs(service: State<'_, AppService>, req: Empty) -> Vec<PackView> {
    let _ = req;
    service.label_packs()
}

/// Runs service work that reads and writes files (and may wait for another window's lock)
/// on the blocking thread pool, so neither the window nor the async workers wait for it.
async fn blocking<T: Send + 'static>(
    app: tauri::AppHandle,
    work: impl FnOnce(&AppService) -> Res<T> + Send + 'static,
) -> Res<T> {
    tauri::async_runtime::spawn_blocking(move || work(&app.state::<AppService>()))
        .await
        .map_err(|e| ServiceError::internal(format!("the request stopped unexpectedly: {e}")))?
}

/// Writes the user's labels and reloads every pack: off the main thread.
#[tauri::command]
async fn label_add(app: tauri::AppHandle, req: AddLabelRequest) -> Res<Vec<LabelView>> {
    blocking(app, move |s| s.label_add(req)).await
}

#[tauri::command]
async fn update_ofac(service: State<'_, AppService>, req: Empty) -> Res<OfacUpdateView> {
    let _ = req;
    service.update_ofac().await
}

// Case files (ADR-0013). Run on the blocking pool, so reading and writing a large saved
// trace (or waiting for another window's lock) never holds up the window or other commands.
use ct_service::cases::{
    CaseAddTraceRequest, CaseAnnotateRequest, CaseCreateRequest, CaseExport, CaseFile,
    CaseIdRequest, CaseImportRequest, CaseListView, CaseTraceRequest, CaseTraceView,
    CaseUpdateRequest, CaseUpdateTraceRequest,
};

#[tauri::command]
async fn case_list(app: tauri::AppHandle, req: Empty) -> Res<CaseListView> {
    let _ = req;
    blocking(app, |s| s.case_list()).await
}

#[tauri::command]
async fn case_create(app: tauri::AppHandle, req: CaseCreateRequest) -> Res<CaseFile> {
    blocking(app, move |s| s.case_create(req)).await
}

#[tauri::command]
async fn case_get(app: tauri::AppHandle, req: CaseIdRequest) -> Res<CaseFile> {
    blocking(app, move |s| s.case_get(req)).await
}

#[tauri::command]
async fn case_update(app: tauri::AppHandle, req: CaseUpdateRequest) -> Res<CaseFile> {
    blocking(app, move |s| s.case_update(req)).await
}

#[tauri::command]
async fn case_delete(app: tauri::AppHandle, req: CaseIdRequest) -> Res<()> {
    blocking(app, move |s| s.case_delete(req)).await
}

#[tauri::command]
async fn case_add_trace(app: tauri::AppHandle, req: CaseAddTraceRequest) -> Res<CaseFile> {
    blocking(app, move |s| s.case_add_trace(req)).await
}

#[tauri::command]
async fn case_trace(app: tauri::AppHandle, req: CaseTraceRequest) -> Res<CaseTraceView> {
    blocking(app, move |s| s.case_trace(req)).await
}

#[tauri::command]
async fn case_update_trace(app: tauri::AppHandle, req: CaseUpdateTraceRequest) -> Res<CaseFile> {
    blocking(app, move |s| s.case_update_trace(req)).await
}

#[tauri::command]
async fn case_remove_trace(app: tauri::AppHandle, req: CaseTraceRequest) -> Res<CaseFile> {
    blocking(app, move |s| s.case_remove_trace(req)).await
}

#[tauri::command]
async fn case_annotate(app: tauri::AppHandle, req: CaseAnnotateRequest) -> Res<CaseFile> {
    blocking(app, move |s| s.case_annotate(req)).await
}

#[tauri::command]
async fn case_export(app: tauri::AppHandle, req: CaseIdRequest) -> Res<CaseExport> {
    blocking(app, move |s| s.case_export(req)).await
}

#[tauri::command]
async fn case_import(app: tauri::AppHandle, req: CaseImportRequest) -> Res<CaseFile> {
    blocking(app, move |s| s.case_import(req)).await
}

/// An export to save: the suggested file name and its bytes.
#[derive(Debug, Deserialize)]
struct SaveRequest {
    name: String,
    bytes: Vec<u8>,
}

/// A case to export: its id and the suggested file name.
#[derive(Debug, Deserialize)]
struct CaseSaveRequest {
    id: String,
    name: String,
}

/// Export a case to a file the investigator chooses (a save dialog, opening in Downloads).
/// Written here, so a large case never crosses to the page and back as bytes. Returns the
/// path written, or `None` if the dialog was cancelled.
#[tauri::command]
async fn save_case_export(
    app: tauri::AppHandle,
    req: CaseSaveRequest,
) -> Result<Option<String>, ServiceError> {
    let id = req.id;
    let json = blocking(app.clone(), move |s| {
        let bundle = s.case_export(CaseIdRequest { id })?;
        serde_json::to_vec(&bundle).map_err(|e| ServiceError::internal(e.to_string()))
    })
    .await?;
    let name = std::path::Path::new(&req.name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("chaintrail-case.json")
        .to_string();
    let mut dialog = app
        .dialog()
        .file()
        .set_file_name(&name)
        .add_filter("JSON", &["json"]);
    if let Ok(dir) = app.path().download_dir() {
        dialog = dialog.set_directory(dir);
    }
    let Some(path) = dialog.blocking_save_file() else {
        return Ok(None);
    };
    let path = path
        .into_path()
        .map_err(|e| ServiceError::internal(e.to_string()))?;
    std::fs::write(&path, json).map_err(|e| {
        ServiceError::internal(format!("could not save {}: {e}", path.display()))
    })?;
    Ok(Some(path.display().to_string()))
}

/// Save an export where the investigator chooses (a save dialog, opening in Downloads).
/// Returns the path written, or `None` if the dialog was cancelled.
#[tauri::command]
async fn save_export(app: tauri::AppHandle, req: SaveRequest) -> Result<Option<String>, String> {
    // Only a plain file name is suggested: the dialog decides the folder.
    let name = std::path::Path::new(&req.name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("chaintrail-export")
        .to_string();
    let mut dialog = app.dialog().file().set_file_name(&name);
    if let Ok(dir) = app.path().download_dir() {
        dialog = dialog.set_directory(dir);
    }
    if let Some(ext) = std::path::Path::new(&name)
        .extension()
        .and_then(|e| e.to_str())
    {
        dialog = dialog.add_filter(ext.to_uppercase(), &[ext]);
    }
    let Some(path) = dialog.blocking_save_file() else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|e| e.to_string())?;
    std::fs::write(&path, &req.bytes)
        .map_err(|e| format!("could not save {}: {e}", path.display()))?;
    Ok(Some(path.display().to_string()))
}

/// Warnings and errors go to `chaintrail.log` in the app's data folder (the window has no
/// console), so problems such as a data source falling back can be looked up later.
fn start_log() -> Option<std::path::PathBuf> {
    let dir = ct_store::app_data_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("chaintrail.log");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    tracing_subscriber::fmt()
        .with_max_level(tracing_subscriber::filter::LevelFilter::WARN)
        .with_writer(std::sync::Mutex::new(file))
        .with_ansi(false)
        .with_target(false)
        .init();
    Some(path)
}

fn main() {
    let log = start_log();
    let service = match AppService::new(ServiceConfig::default()) {
        Ok(s) => s,
        Err(e) => {
            // Rare: a damaged cache or label file is worked around inside the service.
            tracing::error!("ChainTrail could not start: {e}");
            eprintln!(
                "ChainTrail could not start: {e}{}",
                log.map(|p| format!(" (details in {})", p.display()))
                    .unwrap_or_default()
            );
            std::process::exit(1);
        }
    };
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(service)
        .manage(TraceRuns::default())
        .invoke_handler(tauri::generate_handler![
            save_export,
            save_case_export,
            trace_stop,
            status,
            resolve,
            btc_address,
            btc_tx,
            btc_trace,
            account_tx,
            account_address,
            account_trace,
            label_lookup,
            label_packs,
            label_add,
            update_ofac,
            case_list,
            case_create,
            case_get,
            case_update,
            case_delete,
            case_add_trace,
            case_trace,
            case_update_trace,
            case_remove_trace,
            case_annotate,
            case_export,
            case_import
        ])
        .run(tauri::generate_context!())
        .expect("error while running ChainTrail");
}
