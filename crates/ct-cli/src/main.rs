//! `chaintrail` command-line interface.
//!
//! Every feature lands here first, so it can be tested before the desktop UI exists.

mod account_lookup;
mod account_trace_cmd;
mod labels_cmd;
mod lookup;
mod serve;
mod trace_cmd;

use std::io::Write as _;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "chaintrail",
    version,
    about = "Free, open-source crypto tracing"
)]
struct Cli {
    /// Print machine-readable JSON instead of tables.
    #[arg(long, global = true)]
    json: bool,

    /// Do not read or write the local cache.
    #[arg(long, global = true)]
    no_cache: bool,

    /// Cache file (default: your user data folder, chaintrail/cache.sqlite).
    #[arg(long, global = true, value_name = "PATH")]
    cache: Option<std::path::PathBuf>,

    /// Extra folder of label packs (*.toml) to load after the built-in and user labels.
    #[arg(long, global = true, value_name = "DIR")]
    labels: Option<std::path::PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Identify which chain an address belongs to and validate its checksum.
    Check { address: String },
    /// Bitcoin lookups and tracing.
    #[command(subcommand)]
    Btc(BtcCommand),
    /// Ethereum lookups and tracing (ETH and ERC-20 tokens).
    #[command(subcommand)]
    Eth(AccountCommand),
    /// Tron lookups and tracing (TRX and TRC-20 tokens such as USDT).
    #[command(subcommand)]
    Tron(AccountCommand),
    /// Address labels: who owns an address, according to whom.
    #[command(subcommand)]
    Labels(LabelsCommand),
    /// Run the app in your browser (this computer only).
    Serve {
        #[arg(long, default_value_t = 7878)]
        port: u16,
        /// Folder with the built UI (default: app/ui/dist if it exists).
        #[arg(long)]
        ui: Option<std::path::PathBuf>,
        /// Use this access token instead of a random one (for development).
        #[arg(long)]
        token: Option<String>,
    },
}

#[derive(Subcommand)]
enum LabelsCommand {
    /// Show every label for an address.
    Lookup { address: String },
    /// List loaded label packs with their sources and licences.
    Packs,
    /// Add your own label (stored in your user data folder, labels/user.toml).
    Add {
        address: String,
        /// Who owns it, e.g. "Example Exchange".
        #[arg(long)]
        entity: String,
        /// exchange, token_issuer, mixer, bridge, dex, defi, swap_service,
        /// payment_processor, wallet_service, mining_pool, gambling, darknet, scam,
        /// ransomware, hack, terrorist_financing, sanctioned, individual, unknown_service
        #[arg(long)]
        category: String,
        /// low, medium or high.
        #[arg(long, default_value = "medium")]
        confidence: String,
        #[arg(long)]
        note: Option<String>,
        /// Where this can be checked (URL or reference).
        #[arg(long)]
        source: Option<String>,
    },
    /// Download the latest OFAC sanctions list (or read --file) and update the labels.
    UpdateOfac {
        /// Use a local SDN.XML instead of downloading.
        #[arg(long)]
        file: Option<std::path::PathBuf>,
        /// Where to write the pack (default: your user labels folder).
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
}

#[derive(Subcommand)]
enum BtcCommand {
    /// Address balance and recent transactions.
    Address {
        address: String,
        /// Number of 25-transaction pages to fetch.
        #[arg(long, default_value_t = 1)]
        pages: u32,
    },
    /// Transaction inputs and outputs, where each output went next, and heuristics.
    Tx { txid: String },
    /// Follow funds from a transaction and list where they ended up (or came from).
    Trace {
        /// Transaction to start from.
        txid: String,
        /// Start from this output only.
        #[arg(long)]
        vout: Option<u32>,
        /// Start from the outputs of the transaction paying this address.
        #[arg(long)]
        to: Option<String>,
        /// Trace backwards: where did the funds come from?
        #[arg(long)]
        backward: bool,
        /// Maximum transactions between the start and a lead.
        #[arg(long, default_value_t = 8)]
        max_hops: u32,
        /// Maximum transactions to fetch.
        #[arg(long, default_value_t = 100)]
        max_txs: u32,
        /// Ignore branches smaller than this many BTC (default: 0.1% of the start amount).
        #[arg(long)]
        min_btc: Option<String>,
        /// Do not look up address activity (faster, but busy service wallets are missed).
        #[arg(long)]
        no_address_checks: bool,
        /// Save every fetched response to this JSON file, for offline replay.
        #[arg(long, value_name = "FILE")]
        record: Option<std::path::PathBuf>,
        /// Ignore all label packs (golden cases are recorded and replayed without labels).
        #[arg(long)]
        no_labels: bool,
        /// Trace as the chain stood at this block: spends in later blocks are ignored (to
        /// repeat a trace at the chain tip it recorded).
        #[arg(long, value_name = "BLOCK")]
        as_of: Option<u64>,
    },
}

#[derive(Subcommand)]
enum AccountCommand {
    /// Address facts, label and recent movements of every asset, newest first.
    Address {
        address: String,
        /// Continue with older movements (the cursor printed at the end of a page).
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Transaction status, fee and every value movement in it (native, internal, token).
    Tx { hash: String },
    /// Follow funds from a transfer and list where they ended up (or came from).
    Trace {
        /// Transaction to start from.
        hash: String,
        /// The address the transaction paid (the funds to follow).
        #[arg(long)]
        to: String,
        /// Token contract of the funds (default: the chain's own coin, ETH or TRX).
        #[arg(long)]
        token: Option<String>,
        /// Trace backwards: where did the funds come from?
        #[arg(long)]
        backward: bool,
        /// Maximum transfers between the start and a lead.
        #[arg(long, default_value_t = 8)]
        max_hops: u32,
        /// Maximum addresses whose history is read.
        #[arg(long, default_value_t = 60)]
        max_addresses: u32,
        /// Maximum movements read per address history (busier addresses are leads).
        #[arg(long, default_value_t = 2000)]
        max_history: u32,
        /// Ignore branches smaller than this amount of the traced asset, e.g. 100 (default:
        /// 0.1% of the start amount).
        #[arg(long)]
        min: Option<String>,
        /// How an address's outgoing transfers are matched to what it received: pro-rata,
        /// fifo, lifo, libr or poison (see docs/TRACING.md).
        #[arg(long, default_value = "pro-rata")]
        rule: String,
        /// Do not look up address activity (faster, but busy service wallets are missed).
        #[arg(long)]
        no_address_checks: bool,
        /// Save every fetched response to this JSON file, for offline replay.
        #[arg(long, value_name = "FILE")]
        record: Option<std::path::PathBuf>,
        /// Ignore all label packs (golden cases are recorded and replayed without labels).
        #[arg(long)]
        no_labels: bool,
        /// Trace as the chain stood at this block: movements in later blocks are ignored (to
        /// repeat a trace at the chain tip it recorded).
        #[arg(long, value_name = "BLOCK")]
        as_of: Option<u64>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    // Warnings (a data source falling back, a cache write failing) go to stderr.
    tracing_subscriber::fmt()
        .with_max_level(tracing_subscriber::filter::LevelFilter::WARN)
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
    let cli = Cli::parse();
    let opts = cli_opts(&cli);
    let output = match cli.command {
        Command::Check { address } => lookup::check(&address, cli.json)?,
        Command::Serve { port, ui, token } => {
            let service = ct_service::AppService::new(ct_service::ServiceConfig {
                cache: cli.cache.clone(),
                no_cache: cli.no_cache,
                extra_labels: cli.labels.clone(),
                cases: None,
            })?;
            let ui = ui.or_else(|| {
                let d = std::path::PathBuf::from("app/ui/dist");
                d.join("index.html").exists().then_some(d)
            });
            let token = match token {
                Some(t) => t,
                None => serve::new_token()?,
            };
            serve::run(service, port, ui, token).await?;
            String::new()
        }
        Command::Labels(cmd) => match cmd {
            LabelsCommand::Lookup { address } => {
                let index = labels_cmd::load_index(cli.labels.as_deref())?;
                labels_cmd::lookup(&index, &address, cli.json)?
            }
            LabelsCommand::Packs => {
                labels_cmd::packs(&labels_cmd::load_index(cli.labels.as_deref())?)?
            }
            LabelsCommand::Add {
                address,
                entity,
                category,
                confidence,
                note,
                source,
            } => labels_cmd::add(labels_cmd::AddArgs {
                address,
                entity,
                category,
                confidence,
                note,
                source,
            })?,
            LabelsCommand::UpdateOfac { file, out } => {
                labels_cmd::update_ofac(file.as_deref(), out.as_deref()).await?
            }
        },
        Command::Eth(cmd) => run_account(&opts, ct_core::Chain::Ethereum, cmd).await?,
        Command::Tron(cmd) => run_account(&opts, ct_core::Chain::Tron, cmd).await?,
        Command::Btc(cmd) => {
            let provider = bitcoin_provider(cli.no_cache, cli.cache.as_deref())?;
            let provider: &dyn ct_providers::BitcoinProvider = provider.as_ref();
            match cmd {
                BtcCommand::Address { address, pages } => {
                    let labels = labels_cmd::load_index(cli.labels.as_deref())?;
                    lookup::btc_address(provider, &labels, &address, pages, cli.json).await?
                }
                BtcCommand::Tx { txid } => {
                    let labels = labels_cmd::load_index(cli.labels.as_deref())?;
                    lookup::btc_tx(provider, &labels, &txid, cli.json).await?
                }
                BtcCommand::Trace {
                    txid,
                    vout,
                    to,
                    backward,
                    max_hops,
                    max_txs,
                    min_btc,
                    no_address_checks,
                    record,
                    no_labels,
                    as_of,
                } => {
                    let args = trace_cmd::TraceArgs {
                        txid,
                        vout,
                        to,
                        backward,
                        max_hops,
                        max_txs,
                        min_btc,
                        no_address_checks,
                        record,
                        as_of,
                    };
                    if no_labels {
                        trace_cmd::btc_trace(provider, &ct_trace::NoLabels, args, cli.json).await?
                    } else {
                        let labels = labels_cmd::load_index(cli.labels.as_deref())?;
                        trace_cmd::btc_trace(provider, &labels, args, cli.json).await?
                    }
                }
            }
        }
    };
    emit(&output)
}

/// The global options a subcommand needs once `cli.command` has been moved out.
struct Opts {
    json: bool,
    no_cache: bool,
    cache: Option<std::path::PathBuf>,
    labels: Option<std::path::PathBuf>,
}

fn cli_opts(cli: &Cli) -> Opts {
    Opts {
        json: cli.json,
        no_cache: cli.no_cache,
        cache: cli.cache.clone(),
        labels: cli.labels.clone(),
    }
}

async fn run_account(o: &Opts, chain: ct_core::Chain, cmd: AccountCommand) -> Result<String> {
    let provider = account_provider(chain, o.no_cache, o.cache.as_deref())?;
    let p: &dyn ct_providers::AccountProvider = provider.as_ref();
    Ok(match cmd {
        AccountCommand::Address { address, cursor } => {
            let labels = labels_cmd::load_index(o.labels.as_deref())?;
            account_lookup::account_address(p, &labels, chain, &address, cursor.as_deref(), o.json)
                .await?
        }
        AccountCommand::Tx { hash } => {
            let labels = labels_cmd::load_index(o.labels.as_deref())?;
            account_lookup::account_tx(p, &labels, chain, &hash, o.json).await?
        }
        AccountCommand::Trace {
            hash,
            to,
            token,
            backward,
            max_hops,
            max_addresses,
            max_history,
            min,
            rule,
            no_address_checks,
            record,
            no_labels,
            as_of,
        } => {
            let args = account_trace_cmd::AccountTraceArgs {
                chain,
                hash,
                to,
                token,
                backward,
                max_hops,
                max_addresses,
                max_history,
                min,
                rule,
                no_address_checks,
                record,
                as_of,
            };
            if no_labels {
                account_trace_cmd::account_trace(p, &ct_trace::NoLabels, args, o.json).await?
            } else {
                let labels = labels_cmd::load_index(o.labels.as_deref())?;
                account_trace_cmd::account_trace(p, &labels, args, o.json).await?
            }
        }
    })
}

/// The free public sources for an account chain, wrapped in the local cache unless disabled.
fn account_provider(
    chain: ct_core::Chain,
    no_cache: bool,
    path: Option<&std::path::Path>,
) -> Result<Box<dyn ct_providers::AccountProvider>> {
    let live = match chain {
        ct_core::Chain::Ethereum => ct_providers::default_ethereum_provider()?,
        ct_core::Chain::Tron => ct_providers::default_tron_provider()?,
        ct_core::Chain::Bitcoin => anyhow::bail!("Bitcoin is not an account chain"),
    };
    if no_cache {
        return Ok(Box::new(live));
    }
    let store = open_store(path)?;
    Ok(Box::new(ct_store::CachedAccount::new(
        live,
        store,
        ct_store::CachePolicy::default(),
    )))
}

fn open_store(path: Option<&std::path::Path>) -> Result<ct_store::Store> {
    let path = match path {
        Some(p) => p.to_path_buf(),
        None => ct_store::Store::default_path()
            .context("no user data folder found; pass --cache PATH or --no-cache")?,
    };
    ct_store::Store::open(&path).with_context(|| format!("opening cache {}", path.display()))
}

/// The free public provider chain, wrapped in the local cache unless disabled.
fn bitcoin_provider(
    no_cache: bool,
    path: Option<&std::path::Path>,
) -> Result<Box<dyn ct_providers::BitcoinProvider>> {
    let live = ct_providers::default_bitcoin_provider()?;
    if no_cache {
        return Ok(Box::new(live));
    }
    let store = open_store(path)?;
    Ok(Box::new(ct_store::CachedBitcoin::new(
        live,
        store,
        ct_store::CachePolicy::default(),
    )))
}

/// Write to stdout, treating a closed pipe (e.g. `| head`) as success.
fn emit(text: &str) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        other => Ok(other?),
    }
}
