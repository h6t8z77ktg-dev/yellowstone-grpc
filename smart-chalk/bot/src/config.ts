import dotenv from "dotenv";
import fs from "fs";
import path from "path";
import { Keypair, PublicKey } from "@solana/web3.js";

dotenv.config();

function required(key: string): string {
  const val = process.env[key];
  if (!val) throw new Error(`Missing required env var: ${key}`);
  return val;
}

function optional(key: string, defaultVal: string): string {
  return process.env[key] ?? defaultVal;
}

function loadKeypair(keypairPath: string): Keypair {
  const resolved = path.resolve(keypairPath);
  const raw = JSON.parse(fs.readFileSync(resolved, "utf-8")) as number[];
  return Keypair.fromSecretKey(new Uint8Array(raw));
}

export const config = {
  // ─── gRPC ───────────────────────────────────────────────────────────────────
  grpcEndpoint: required("GRPC_ENDPOINT"),
  grpcToken: process.env.GRPC_TOKEN || undefined,

  // ─── Wallet ─────────────────────────────────────────────────────────────────
  wallet: loadKeypair(required("WALLET_KEYPAIR_PATH")),

  // ─── Token Detection ────────────────────────────────────────────────────────
  watchDeployerAddress: process.env.WATCH_DEPLOYER_ADDRESS
    ? new PublicKey(process.env.WATCH_DEPLOYER_ADDRESS)
    : null,

  // ─── Pool Config ────────────────────────────────────────────────────────────
  programId: new PublicKey(required("SMART_CHALK_PROGRAM_ID")),
  baseTokenMint: new PublicKey(
    optional("BASE_TOKEN_MINT", "So11111111111111111111111111111111111111112")
  ),
  initialTokenAAmount: BigInt(optional("INITIAL_TOKEN_A_AMOUNT", "1000000000")),
  initialTokenBAmount: BigInt(optional("INITIAL_TOKEN_B_AMOUNT", "1000000000")),
  poolFeeRateBps: BigInt(optional("POOL_FEE_RATE_BPS", "30")),

  // ─── Jito ───────────────────────────────────────────────────────────────────
  jitoBlockEngineUrl: optional(
    "JITO_BLOCK_ENGINE_URL",
    "https://mainnet.block-engine.jito.wtf"
  ),
  jitoTipLamports: BigInt(optional("JITO_TIP_LAMPORTS", "100000")),

  // ─── RPC ────────────────────────────────────────────────────────────────────
  rpcUrl: optional("RPC_URL", "https://api.mainnet-beta.solana.com"),
  commitment: optional("COMMITMENT", "confirmed") as
    | "confirmed"
    | "finalized"
    | "processed",
};
