import {
  Connection,
  Keypair,
  PublicKey,
  SystemProgram,
  TransactionInstruction,
  TransactionMessage,
  VersionedTransaction,
} from "@solana/web3.js";
import { config } from "./config";

// Jito tip accounts (mainnet) — one is chosen at random per bundle
const JITO_TIP_ACCOUNTS: PublicKey[] = [
  "96gYZGLnJYVFmbjzopPSU6QiEV5fGqZNyN9nmNhvrZU5",
  "HFqU5x63VTqvQss8hp11i4wVV8bD44PvwucfZ2bU7gRe",
  "Cw8CFyM9FkoMi7K7Crf6HNQqf4uEMzpKw6QNghXLvLkY",
  "ADaUMid9yfUytqMBgopwjb2DTLSokTSzL1qdRoodqskh",
  "DfXygSm4jCyNCybVYYK6DwvWqjKee8pbDmJGcLWNDXjh",
  "ADuUkR4vqLUMWXxW9gh6D6L8pMSawimctcNZ5pGwDcEt",
  "DttWaMuVvTiduZRnguLF7jNxTgiMBZ1hyAumKUiL2KRL",
  "3AVi9Tg9Uo68tJfuvoKvqKNWKkC5wPdSSdeBnizKZ6jT",
].map((s) => new PublicKey(s));

function randomTipAccount(): PublicKey {
  return JITO_TIP_ACCOUNTS[Math.floor(Math.random() * JITO_TIP_ACCOUNTS.length)];
}

/** Build a versioned transaction from a set of instructions */
async function buildVersionedTx(
  connection: Connection,
  payer: Keypair,
  instructions: TransactionInstruction[]
): Promise<VersionedTransaction> {
  const { blockhash } = await connection.getLatestBlockhash("confirmed");

  const msg = new TransactionMessage({
    payerKey: payer.publicKey,
    recentBlockhash: blockhash,
    instructions,
  }).compileToV0Message();

  const tx = new VersionedTransaction(msg);
  tx.sign([payer]);
  return tx;
}

/** Build a tip-only transaction for Jito */
async function buildTipTx(
  connection: Connection,
  payer: Keypair
): Promise<VersionedTransaction> {
  const tipIx = SystemProgram.transfer({
    fromPubkey: payer.publicKey,
    toPubkey: randomTipAccount(),
    lamports: Number(config.jitoTipLamports),
  });
  return buildVersionedTx(connection, payer, [tipIx]);
}

async function sendBundleWithRetry(
  txs: VersionedTransaction[],
  maxRetries = 3
): Promise<string> {
  const serialized = txs.map((tx) =>
    Buffer.from(tx.serialize()).toString("base64")
  );

  const body = JSON.stringify({
    jsonrpc: "2.0",
    id: 1,
    method: "sendBundle",
    params: [serialized, { encoding: "base64" }],
  });

  const url = `${config.jitoBlockEngineUrl}/api/v1/bundles`;
  let lastError: Error | null = null;
  let delay = 500;

  for (let attempt = 1; attempt <= maxRetries; attempt++) {
    try {
      const res = await fetch(url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body,
      });

      if (!res.ok) {
        throw new Error(`Jito HTTP ${res.status}: ${await res.text()}`);
      }

      const json = (await res.json()) as { result?: string; error?: { message: string } };

      if (json.error) {
        throw new Error(`Jito RPC error: ${json.error.message}`);
      }

      if (!json.result) {
        throw new Error("Jito returned empty bundle ID");
      }

      return json.result;
    } catch (err) {
      lastError = err instanceof Error ? err : new Error(String(err));
      console.warn(`[jito] Attempt ${attempt}/${maxRetries} failed: ${lastError.message}`);

      if (attempt < maxRetries) {
        await new Promise((r) => setTimeout(r, delay));
        delay *= 2;
      }
    }
  }

  throw lastError ?? new Error("Bundle submission failed");
}

export interface BundleResult {
  bundleId: string;
  txCount: number;
}

/**
 * Submit pool-creation instructions as a Jito bundle.
 *
 * Bundle layout:
 *   TX 0 — initialize_pool + add_liquidity (all pool setup in one tx)
 *   TX 1 — Jito tip transfer
 */
export async function submitPoolBundle(
  poolInstructions: TransactionInstruction[],
  connection: Connection
): Promise<BundleResult> {
  const payer = config.wallet;

  const poolTx = await buildVersionedTx(connection, payer, poolInstructions);
  const tipTx = await buildTipTx(connection, payer);

  console.log("[jito] Submitting bundle with 2 transactions…");
  const bundleId = await sendBundleWithRetry([poolTx, tipTx]);

  console.log(`[jito] Bundle accepted: ${bundleId}`);
  return { bundleId, txCount: 2 };
}
