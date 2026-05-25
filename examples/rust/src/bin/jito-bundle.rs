/// Jito Bundle Tool — submits atomic bundles to the Jito Block Engine.
///
/// Workflow:
///   1. Fetch the latest blockhash from Yellowstone gRPC
///   2. When --keypair is given, auto-build and sign a SOL tip transaction and
///      append it as the last packet in the bundle
///   3. Connect to Jito Block Engine and resolve a tip account
///      (GetTipAccounts RPC or --tip-account override)
///   4. Submit the bundle via SendBundle
///   5. Monitor the tip transaction (or first user tx) via Yellowstone subscription
///      and report landing slot + latency
///
/// Auto-tip examples:
///
///   # Keypair-only: test Jito connectivity with a single tip transaction
///   jito-bundle --endpoint http://127.0.0.1:10000 \
///     --keypair ~/.config/solana/id.json --tip-lamports 1000
///
///   # Real bundle: your payload transactions + an auto-generated tip
///   jito-bundle --endpoint https://my-yellowstone.example.com \
///     --x-token MY_TOKEN \
///     --keypair ~/.config/solana/id.json \
///     --tip-lamports 50000 \
///     --transaction <BASE64_TX1> \
///     --transaction <BASE64_TX2>
use {
    anyhow::{anyhow, Context},
    base64::{engine::general_purpose::STANDARD as BASE64, Engine},
    clap::{Parser, ValueEnum},
    futures::stream::StreamExt,
    log::{info, warn},
    maplit::hashmap,
    solana_keypair::Keypair,
    solana_pubkey::Pubkey,
    solana_signer::Signer,
    std::{
        path::PathBuf,
        str::FromStr,
        time::{Duration, Instant},
    },
    tonic::{
        transport::{channel::ClientTlsConfig, Endpoint},
        Request,
    },
    tonic_prost::ProstCodec,
    yellowstone_grpc_client::GeyserGrpcClient,
    yellowstone_grpc_proto::prelude::{
        subscribe_update::UpdateOneof, CommitmentLevel, SubscribeRequest,
        SubscribeRequestFilterTransactions,
    },
};

// ---------------------------------------------------------------------------
// Inline Jito proto types (matches jito-labs/searcher-api proto definitions)
// prost is re-exported by tonic_prost so #[derive(prost::Message)] resolves.
// ---------------------------------------------------------------------------

mod jito {
    pub mod packet {
        #[derive(Clone, prost::Message)]
        pub struct Meta {
            #[prost(uint64, tag = "1")]
            pub size: u64,
            #[prost(string, tag = "2")]
            pub addr: String,
            #[prost(uint32, tag = "3")]
            pub port: u32,
            #[prost(uint32, tag = "4")]
            pub flags: u32,
            #[prost(uint32, tag = "5")]
            pub sender_stake: u32,
        }

        /// A single packet whose `data` field holds a raw wire-encoded Solana transaction.
        #[derive(Clone, prost::Message)]
        pub struct Packet {
            #[prost(bytes = "vec", tag = "1")]
            pub data: Vec<u8>,
            #[prost(message, optional, tag = "2")]
            pub meta: Option<Meta>,
        }
    }

    pub mod bundle {
        /// An ordered set of transactions that land atomically or not at all.
        #[derive(Clone, prost::Message)]
        pub struct Bundle {
            #[prost(message, repeated, tag = "1")]
            pub packets: Vec<super::packet::Packet>,
        }

        /// Minimal result type — we only need bundle_id for logging.
        #[derive(Clone, prost::Message)]
        pub struct BundleResult {
            #[prost(string, tag = "1")]
            pub bundle_id: String,
        }
    }

    pub mod searcher {
        #[derive(Clone, prost::Message)]
        pub struct SendBundleRequest {
            #[prost(message, optional, tag = "1")]
            pub bundle: Option<super::bundle::Bundle>,
        }

        #[derive(Clone, prost::Message)]
        pub struct SendBundleResponse {
            #[prost(string, tag = "1")]
            pub uuid: String,
        }

        #[derive(Clone, prost::Message)]
        pub struct SubscribeBundleResultsRequest {}

        #[derive(Clone, prost::Message)]
        pub struct GetTipAccountsRequest {}

        #[derive(Clone, prost::Message)]
        pub struct GetTipAccountsResponse {
            #[prost(string, repeated, tag = "1")]
            pub accounts: Vec<String>,
        }
    }
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Parser)]
#[clap(
    author,
    version,
    about = "Submit Jito bundles using Yellowstone gRPC for blockhash & confirmation"
)]
struct Args {
    /// Yellowstone gRPC endpoint.
    /// Falls back to the YELLOWSTONE_ENDPOINT environment variable.
    #[clap(long, env = "YELLOWSTONE_ENDPOINT", default_value_t = String::from("http://127.0.0.1:10000"))]
    endpoint: String,

    /// Yellowstone auth token.
    /// Falls back to the YELLOWSTONE_X_TOKEN environment variable.
    #[clap(long, env = "YELLOWSTONE_X_TOKEN")]
    x_token: Option<String>,

    /// Jito Block Engine gRPC endpoint.
    /// Falls back to JITO_ENDPOINT environment variable.
    #[clap(
        long,
        env = "JITO_ENDPOINT",
        default_value_t = String::from("https://mainnet.block-engine.jito.wtf")
    )]
    jito_endpoint: String,

    /// Optional Jito bearer auth token (added as `authorization: Bearer <TOKEN>` header).
    /// Falls back to JITO_AUTH_TOKEN environment variable.
    #[clap(long, env = "JITO_AUTH_TOKEN")]
    jito_auth_token: Option<String>,

    /// Base64 (or base58) wire-encoded transaction to include in the bundle.
    /// Repeat this flag for multiple transactions. Max 4 user txs (+ 1 auto-tip = 5 total).
    #[clap(long = "transaction", value_name = "BASE64_TX")]
    transactions: Vec<String>,

    /// Keypair file (JSON byte-array format).
    /// When provided, a SOL tip transaction is automatically built, signed,
    /// and appended as the last packet of the bundle.
    /// Falls back to KEYPAIR_PATH environment variable.
    #[clap(long, env = "KEYPAIR_PATH")]
    keypair: Option<PathBuf>,

    /// Tip amount in lamports for the auto-generated tip transaction.
    /// Falls back to TIP_LAMPORTS environment variable.
    #[clap(long, env = "TIP_LAMPORTS", default_value_t = 10_000)]
    tip_lamports: u64,

    /// Override the Jito tip account pubkey (skips the GetTipAccounts RPC).
    /// Falls back to JITO_TIP_ACCOUNT environment variable.
    #[clap(long, env = "JITO_TIP_ACCOUNT")]
    tip_account: Option<String>,

    /// Commitment level for blockhash fetch and confirmation monitoring.
    #[clap(long, default_value_t = ArgsCommitment::Confirmed)]
    commitment: ArgsCommitment,

    /// Seconds to wait for on-chain confirmation before giving up.
    #[clap(long, default_value_t = 30)]
    timeout_secs: u64,

    /// Max gRPC message size in bytes (default: 4 MiB).
    #[clap(long, default_value_t = 4 * 1024 * 1024)]
    max_decoding_message_size: usize,
}

#[derive(Debug, Clone, Copy, ValueEnum, Default)]
enum ArgsCommitment {
    Processed,
    #[default]
    Confirmed,
    Finalized,
}

impl From<ArgsCommitment> for CommitmentLevel {
    fn from(c: ArgsCommitment) -> Self {
        match c {
            ArgsCommitment::Processed => CommitmentLevel::Processed,
            ArgsCommitment::Confirmed => CommitmentLevel::Confirmed,
            ArgsCommitment::Finalized => CommitmentLevel::Finalized,
        }
    }
}

impl std::fmt::Display for ArgsCommitment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArgsCommitment::Processed => write!(f, "processed"),
            ArgsCommitment::Confirmed => write!(f, "confirmed"),
            ArgsCommitment::Finalized => write!(f, "finalized"),
        }
    }
}

// ---------------------------------------------------------------------------
// Solana transaction helpers (no extra crate dependencies)
// ---------------------------------------------------------------------------

/// Encodes a value as a Solana compact-u16 (variable-length little-endian).
fn compact_u16(mut value: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(3);
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value > 0 {
            out.push(byte | 0x80);
        } else {
            out.push(byte);
            break;
        }
    }
    out
}

/// Builds and signs a minimal legacy SOL-transfer transaction.
///
/// Wire format:
///   compact_u16(sig_count=1) | signature[64] | header[3] |
///   compact_u16(3) | from[32] | to[32] | system_program[32] |
///   recent_blockhash[32] |
///   compact_u16(1) | program_id_index=2 | compact_u16(2) | 0 | 1 |
///   compact_u16(12) | <Transfer discriminant u32> | <lamports u64>
fn build_tip_tx(
    from: &Keypair,
    to: &Pubkey,
    lamports: u64,
    recent_blockhash: &[u8; 32],
) -> Vec<u8> {
    let from_pk = from.pubkey();
    let system_program = Pubkey::default(); // all-zeros = 11111...111

    // --- Build message (the bytes that get signed) ---
    let mut msg = Vec::with_capacity(256);

    // Header: [num_required_sigs, num_readonly_signed, num_readonly_unsigned]
    msg.extend_from_slice(&[1u8, 0, 1]);

    // Account keys: [from, to, system_program]
    msg.extend(compact_u16(3));
    msg.extend_from_slice(&from_pk.to_bytes());
    msg.extend_from_slice(&to.to_bytes());
    msg.extend_from_slice(&system_program.to_bytes());

    // Recent blockhash
    msg.extend_from_slice(recent_blockhash);

    // Instructions (1): System::Transfer
    //   program_id_index = 2 (system_program)
    //   account_indices   = [0 (from), 1 (to)]
    //   data              = 2u32_le ++ lamports_u64_le
    let mut ix_data = [0u8; 12];
    ix_data[..4].copy_from_slice(&2u32.to_le_bytes()); // Transfer discriminant
    ix_data[4..].copy_from_slice(&lamports.to_le_bytes());

    msg.extend(compact_u16(1)); // instruction count
    msg.push(2u8); // program_id index
    msg.extend(compact_u16(2)); // account index count
    msg.push(0u8); // from
    msg.push(1u8); // to
    msg.extend(compact_u16(12)); // data length
    msg.extend_from_slice(&ix_data);

    // --- Sign ---
    let sig = from.sign_message(&msg);

    // --- Assemble wire transaction ---
    let mut wire = Vec::with_capacity(1 + 64 + msg.len());
    wire.extend(compact_u16(1)); // signature count = 1
    wire.extend_from_slice(sig.as_ref()); // 64-byte signature
    wire.extend_from_slice(&msg);
    wire
}

/// Accepts base64 or base58 encoded wire transactions.
fn decode_tx(s: &str) -> anyhow::Result<Vec<u8>> {
    if let Ok(bytes) = BASE64.decode(s.trim()) {
        return Ok(bytes);
    }
    bs58::decode(s.trim())
        .into_vec()
        .map_err(|_| anyhow!("could not decode as base64 or base58: {}", &s[..s.len().min(32)]))
}

/// Extracts the first 64-byte signature from a wire transaction and base58-encodes it.
fn first_signature(tx: &[u8]) -> anyhow::Result<String> {
    // compact-u16: first byte for counts < 128
    let sig_count = *tx.first().ok_or_else(|| anyhow!("empty transaction"))? as usize;
    if sig_count == 0 || tx.len() < 1 + 64 {
        return Err(anyhow!("transaction has no signature"));
    }
    Ok(bs58::encode(&tx[1..65]).into_string())
}

// ---------------------------------------------------------------------------
// Jito gRPC client (raw tonic, no codegen)
// ---------------------------------------------------------------------------

async fn connect_jito(
    endpoint: &str,
) -> anyhow::Result<tonic::client::Grpc<tonic::transport::Channel>> {
    let mut builder = Endpoint::from_shared(endpoint.to_string())
        .context("invalid Jito endpoint")?
        .tcp_nodelay(true)
        .http2_keep_alive_interval(Duration::from_secs(10))
        .keep_alive_timeout(Duration::from_secs(5));

    if endpoint.starts_with("https") {
        builder = builder
            .tls_config(ClientTlsConfig::new().with_native_roots())
            .context("TLS config error")?;
    }

    let channel = builder
        .connect()
        .await
        .context("failed to connect to Jito Block Engine")?;

    Ok(tonic::client::Grpc::new(channel))
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    env_logger::init_from_env(
        env_logger::Env::default().filter_or(env_logger::DEFAULT_FILTER_ENV, "info"),
    );

    let args = Args::parse();

    if args.transactions.is_empty() && args.keypair.is_none() {
        return Err(anyhow!(
            "Provide at least one --transaction or --keypair (for auto-tip)"
        ));
    }

    // -----------------------------------------------------------------------
    // 1. Connect to Yellowstone and fetch the latest blockhash
    // -----------------------------------------------------------------------
    info!("Connecting to Yellowstone at {}", args.endpoint);

    let mut ys = GeyserGrpcClient::build_from_shared(args.endpoint.clone())?
        .x_token(args.x_token.clone())?
        .tls_config(ClientTlsConfig::new().with_native_roots())?
        .max_decoding_message_size(args.max_decoding_message_size)
        .connect()
        .await
        .context("failed to connect to Yellowstone")?;

    let commitment: CommitmentLevel = args.commitment.into();

    let bh_resp = ys
        .get_latest_blockhash(Some(commitment))
        .await
        .context("GetLatestBlockhash failed")?;

    let blockhash_b58 = bh_resp.blockhash.clone();
    let blockhash_bytes: Vec<u8> = bs58::decode(&blockhash_b58)
        .into_vec()
        .context("blockhash is not valid base58")?;
    anyhow::ensure!(
        blockhash_bytes.len() == 32,
        "unexpected blockhash length {}",
        blockhash_bytes.len()
    );
    let mut blockhash_arr = [0u8; 32];
    blockhash_arr.copy_from_slice(&blockhash_bytes);

    info!(
        "Blockhash: {} (slot {}, valid ≤ block {})",
        blockhash_b58, bh_resp.slot, bh_resp.last_valid_block_height
    );

    // -----------------------------------------------------------------------
    // 2. Load keypair (optional)
    //    Solana keygen JSON files contain 64 bytes: [seed(32) | pubkey(32)].
    //    new_from_array derives the pubkey from the seed, so we use bytes[0..32].
    // -----------------------------------------------------------------------
    let keypair: Option<Keypair> = if let Some(path) = &args.keypair {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading keypair file {path:?}"))?;
        let bytes: Vec<u8> =
            serde_json::from_str(&raw).context("keypair file must be a JSON byte array")?;
        anyhow::ensure!(
            bytes.len() >= 32,
            "keypair file must contain at least 32 bytes, got {}",
            bytes.len()
        );
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&bytes[..32]);
        let kp = Keypair::new_from_array(seed);
        // If the file stored 64 bytes, verify the embedded pubkey matches
        if bytes.len() >= 64 {
            let embedded_pk: [u8; 32] = bytes[32..64].try_into().unwrap();
            anyhow::ensure!(
                kp.pubkey().to_bytes() == embedded_pk,
                "keypair file seed does not match the embedded public key — file may be corrupted"
            );
        }
        info!("Loaded keypair: {}", kp.pubkey());
        Some(kp)
    } else {
        None
    };

    // -----------------------------------------------------------------------
    // 3. Connect to Jito Block Engine
    // -----------------------------------------------------------------------
    info!("Connecting to Jito Block Engine at {}", args.jito_endpoint);
    let mut jito = connect_jito(&args.jito_endpoint).await?;

    // -----------------------------------------------------------------------
    // 4. Resolve tip account
    // -----------------------------------------------------------------------
    let tip_account: Pubkey = if let Some(ref s) = args.tip_account {
        Pubkey::from_str(s).context("--tip-account is not a valid pubkey")?
    } else {
        jito.ready()
            .await
            .map_err(|e| anyhow!("Jito not ready: {e}"))?;

        let resp = jito
            .unary::<_, jito::searcher::GetTipAccountsResponse, _>(
                Request::new(jito::searcher::GetTipAccountsRequest {}),
                "/searcher.SearcherService/GetTipAccounts".parse()?,
                ProstCodec::<
                    jito::searcher::GetTipAccountsRequest,
                    jito::searcher::GetTipAccountsResponse,
                >::default(),
            )
            .await
            .context("GetTipAccounts RPC failed")?
            .into_inner();

        let accounts = resp.accounts;
        anyhow::ensure!(!accounts.is_empty(), "Jito returned no tip accounts");

        // Pick pseudo-randomly from the available pool
        let idx = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .subsec_nanos() as usize)
            % accounts.len();

        let chosen = &accounts[idx];
        info!("Tip account: {} ({} available)", chosen, accounts.len());
        Pubkey::from_str(chosen).context("invalid tip account pubkey from Jito")?
    };

    // -----------------------------------------------------------------------
    // 5. Assemble transactions
    //    User transactions come first; the tip (when auto-generated) is always
    //    appended last — Jito validators expect this ordering.
    //    We monitor the tip tx signature when available because it is unique
    //    per run (fresh blockhash + fresh signature), giving us a reliable
    //    landing signal regardless of whether user txs were previously seen.
    // -----------------------------------------------------------------------
    let mut wire_txs: Vec<Vec<u8>> = args
        .transactions
        .iter()
        .enumerate()
        .map(|(i, s)| decode_tx(s).with_context(|| format!("transaction #{i}")))
        .collect::<anyhow::Result<_>>()?;

    // tip_sig is Some when we auto-generate the tip tx; used for monitoring.
    let tip_sig: Option<String> = if let Some(ref kp) = keypair {
        anyhow::ensure!(
            wire_txs.len() < 5,
            "already 5 transactions — no room for auto-tip (Jito limit is 5)"
        );
        let tip_tx = build_tip_tx(kp, &tip_account, args.tip_lamports, &blockhash_arr);
        let sig = first_signature(&tip_tx)?;
        info!(
            "Auto-tip: {} lamports → {} | signer {} | sig {}",
            args.tip_lamports,
            tip_account,
            kp.pubkey(),
            sig
        );
        wire_txs.push(tip_tx);
        Some(sig)
    } else {
        None
    };

    anyhow::ensure!(
        !wire_txs.is_empty(),
        "bundle is empty — add --transaction or --keypair"
    );
    anyhow::ensure!(
        wire_txs.len() <= 5,
        "Jito bundles are limited to 5 transactions (got {})",
        wire_txs.len()
    );

    // Prefer the tip tx signature for monitoring; fall back to first user tx.
    let monitor_sig = tip_sig
        .clone()
        .map(Ok)
        .unwrap_or_else(|| first_signature(&wire_txs[0]))?;

    info!(
        "Bundle: {} tx(s) | monitoring {}",
        wire_txs.len(),
        monitor_sig
    );

    // -----------------------------------------------------------------------
    // 6. Start Yellowstone subscription before sending (avoid race condition)
    // -----------------------------------------------------------------------
    let (_sub_tx, mut sub_rx) = ys
        .subscribe_with_request(Some(SubscribeRequest {
            transactions: hashmap! {
                "monitor".to_string() => SubscribeRequestFilterTransactions {
                    vote: Some(false),
                    failed: Some(false),
                    signature: Some(monitor_sig.clone()),
                    account_include: vec![],
                    account_exclude: vec![],
                    account_required: vec![],
                },
            },
            commitment: Some(commitment as i32),
            ..Default::default()
        }))
        .await
        .context("failed to subscribe to Yellowstone")?;

    // -----------------------------------------------------------------------
    // 7. Build and submit the bundle
    // -----------------------------------------------------------------------
    let bundle = jito::bundle::Bundle {
        packets: wire_txs
            .into_iter()
            .map(|data| jito::packet::Packet {
                data,
                meta: Some(jito::packet::Meta::default()),
            })
            .collect(),
    };

    let mut send_req = Request::new(jito::searcher::SendBundleRequest {
        bundle: Some(bundle),
    });
    if let Some(ref token) = args.jito_auth_token {
        send_req
            .metadata_mut()
            .insert("authorization", format!("Bearer {token}").parse()?);
    }

    let start = Instant::now();

    jito.ready()
        .await
        .map_err(|e| anyhow!("Jito not ready: {e}"))?;

    let uuid = jito
        .unary::<_, jito::searcher::SendBundleResponse, _>(
            send_req,
            "/searcher.SearcherService/SendBundle".parse()?,
            ProstCodec::<
                jito::searcher::SendBundleRequest,
                jito::searcher::SendBundleResponse,
            >::default(),
        )
        .await
        .context("SendBundle RPC failed")?
        .into_inner()
        .uuid;

    info!("Bundle accepted by Jito — UUID: {uuid}");

    // -----------------------------------------------------------------------
    // 8. Wait for on-chain confirmation via Yellowstone stream
    // -----------------------------------------------------------------------
    let timeout = Duration::from_secs(args.timeout_secs);
    info!(
        "Waiting for {} confirmation (timeout {}s)…",
        args.commitment, args.timeout_secs
    );

    loop {
        if start.elapsed() > timeout {
            eprintln!("\nBundle UUID : {uuid}");
            eprintln!("Signature   : {monitor_sig}");
            return Err(anyhow!(
                "bundle not confirmed within {}s",
                args.timeout_secs
            ));
        }

        tokio::select! {
            msg = sub_rx.next() => {
                match msg {
                    Some(Ok(update)) => {
                        if let Some(UpdateOneof::Transaction(tx_up)) = update.update_oneof {
                            if let Some(info) = tx_up.transaction {
                                let sig = bs58::encode(&info.signature).into_string();
                                if sig == monitor_sig {
                                    let elapsed = start.elapsed();
                                    println!("\nBundle landed!");
                                    println!("  UUID      : {uuid}");
                                    if tip_sig.as_deref() == Some(sig.as_str()) {
                                        println!("  Tip sig   : {sig}");
                                    } else {
                                        println!("  Signature : {sig}");
                                    }
                                    println!("  Slot      : {}", tx_up.slot);
                                    println!("  Latency   : {:.3}s", elapsed.as_secs_f64());
                                    return Ok(());
                                }
                            }
                        }
                    }
                    Some(Err(e)) => {
                        warn!("stream error: {e}");
                        return Err(e.into());
                    }
                    None => return Err(anyhow!("Yellowstone stream closed unexpectedly")),
                }
            }
            _ = tokio::time::sleep(Duration::from_secs(5)) => {
                info!("still waiting… ({:.0}s elapsed)", start.elapsed().as_secs_f64());
            }
        }
    }
}
