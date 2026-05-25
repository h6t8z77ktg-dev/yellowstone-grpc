import {
  Connection,
  PublicKey,
  SystemProgram,
  SYSVAR_RENT_PUBKEY,
  TransactionInstruction,
} from "@solana/web3.js";
import {
  createAssociatedTokenAccountIdempotentInstruction,
  getAssociatedTokenAddressSync,
  TOKEN_PROGRAM_ID,
} from "@solana/spl-token";
import crypto from "crypto";
import { config } from "./config";
import { NewTokenEvent } from "./monitor";

// ─── Discriminator helpers ────────────────────────────────────────────────────

function ixDiscriminator(name: string): Buffer {
  return Buffer.from(
    crypto.createHash("sha256").update(`global:${name}`).digest()
  ).slice(0, 8);
}

function encodeU64(value: bigint): Buffer {
  const buf = Buffer.alloc(8);
  buf.writeBigUInt64LE(value);
  return buf;
}

function encodeBool(value: boolean): Buffer {
  return Buffer.from([value ? 1 : 0]);
}

// Pre-compute discriminators once
const DISC = {
  initializePool: ixDiscriminator("initialize_pool"),
  addLiquidity: ixDiscriminator("add_liquidity"),
  removeLiquidity: ixDiscriminator("remove_liquidity"),
  swap: ixDiscriminator("swap"),
};

// ─── PDA derivation ──────────────────────────────────────────────────────────

export interface PoolAddresses {
  /** The two mints sorted ascending by pubkey bytes */
  mintA: PublicKey;
  mintB: PublicKey;
  poolState: PublicKey;
  poolAuthority: PublicKey;
  lpMint: PublicKey;
  tokenAVault: PublicKey;
  tokenBVault: PublicKey;
}

/**
 * Derive all pool PDAs for a given mint pair.
 * Mints are automatically sorted so the PDA is always deterministic.
 */
export function derivePoolAddresses(
  mintX: PublicKey,
  mintY: PublicKey
): PoolAddresses {
  const programId = config.programId;

  // Sort mints to ensure deterministic ordering
  const [mintA, mintB] = [mintX, mintY].sort((a, b) =>
    Buffer.compare(a.toBuffer(), b.toBuffer())
  );

  const [poolState] = PublicKey.findProgramAddressSync(
    [Buffer.from("pool"), mintA.toBuffer(), mintB.toBuffer()],
    programId
  );
  const [poolAuthority] = PublicKey.findProgramAddressSync(
    [Buffer.from("authority"), poolState.toBuffer()],
    programId
  );
  const [lpMint] = PublicKey.findProgramAddressSync(
    [Buffer.from("lp_mint"), poolState.toBuffer()],
    programId
  );
  const [tokenAVault] = PublicKey.findProgramAddressSync(
    [Buffer.from("vault_a"), poolState.toBuffer()],
    programId
  );
  const [tokenBVault] = PublicKey.findProgramAddressSync(
    [Buffer.from("vault_b"), poolState.toBuffer()],
    programId
  );

  return { mintA, mintB, poolState, poolAuthority, lpMint, tokenAVault, tokenBVault };
}

// ─── Instruction builders ─────────────────────────────────────────────────────

export function buildInitializePoolIx(addrs: PoolAddresses): TransactionInstruction {
  const data = Buffer.concat([DISC.initializePool, encodeU64(config.poolFeeRateBps)]);

  return new TransactionInstruction({
    programId: config.programId,
    keys: [
      { pubkey: config.wallet.publicKey, isSigner: true, isWritable: true },
      { pubkey: addrs.mintA, isSigner: false, isWritable: false },
      { pubkey: addrs.mintB, isSigner: false, isWritable: false },
      { pubkey: addrs.poolState, isSigner: false, isWritable: true },
      { pubkey: addrs.poolAuthority, isSigner: false, isWritable: false },
      { pubkey: addrs.lpMint, isSigner: false, isWritable: true },
      { pubkey: addrs.tokenAVault, isSigner: false, isWritable: true },
      { pubkey: addrs.tokenBVault, isSigner: false, isWritable: true },
      { pubkey: SystemProgram.programId, isSigner: false, isWritable: false },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
      { pubkey: SYSVAR_RENT_PUBKEY, isSigner: false, isWritable: false },
    ],
    data,
  });
}

export function buildAddLiquidityIx(
  addrs: PoolAddresses,
  userTokenA: PublicKey,
  userTokenB: PublicKey,
  userLpToken: PublicKey,
  maxA: bigint,
  maxB: bigint,
  minLp: bigint
): TransactionInstruction {
  const data = Buffer.concat([
    DISC.addLiquidity,
    encodeU64(maxA),
    encodeU64(maxB),
    encodeU64(minLp),
  ]);

  return new TransactionInstruction({
    programId: config.programId,
    keys: [
      { pubkey: config.wallet.publicKey, isSigner: true, isWritable: true },
      { pubkey: addrs.poolState, isSigner: false, isWritable: true },
      { pubkey: addrs.poolAuthority, isSigner: false, isWritable: false },
      { pubkey: addrs.tokenAVault, isSigner: false, isWritable: true },
      { pubkey: addrs.tokenBVault, isSigner: false, isWritable: true },
      { pubkey: addrs.lpMint, isSigner: false, isWritable: true },
      { pubkey: userTokenA, isSigner: false, isWritable: true },
      { pubkey: userTokenB, isSigner: false, isWritable: true },
      { pubkey: userLpToken, isSigner: false, isWritable: true },
      { pubkey: SystemProgram.programId, isSigner: false, isWritable: false },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
      { pubkey: SYSVAR_RENT_PUBKEY, isSigner: false, isWritable: false },
    ],
    data,
  });
}

// ─── High-level: build all instructions for a new token launch ────────────────

export interface PoolInstructions {
  /** Create pool state + vaults + LP mint */
  initPool: TransactionInstruction;
  /** Create user ATA for token A if it doesn't exist */
  createAtaA: TransactionInstruction;
  /** Create user ATA for token B if it doesn't exist */
  createAtaB: TransactionInstruction;
  /** Create user LP token ATA if it doesn't exist */
  createLpAta: TransactionInstruction;
  /** Deposit initial liquidity */
  addLiquidity: TransactionInstruction;
  /** All pool addresses for reference */
  addresses: PoolAddresses;
}

export async function buildPoolInstructions(
  event: NewTokenEvent,
  _connection: Connection
): Promise<PoolInstructions> {
  const newMint = event.mintAddress;
  const baseMint = config.baseTokenMint;

  const addrs = derivePoolAddresses(baseMint, newMint);
  const payer = config.wallet.publicKey;

  // Determine which sorted mint corresponds to which config amount
  const isBaseA = addrs.mintA.equals(baseMint);
  const maxA = isBaseA ? config.initialTokenAAmount : config.initialTokenBAmount;
  const maxB = isBaseA ? config.initialTokenBAmount : config.initialTokenAAmount;

  const userAtaA = getAssociatedTokenAddressSync(addrs.mintA, payer, false);
  const userAtaB = getAssociatedTokenAddressSync(addrs.mintB, payer, false);
  const userLpAta = getAssociatedTokenAddressSync(addrs.lpMint, payer, false, TOKEN_PROGRAM_ID);

  return {
    initPool: buildInitializePoolIx(addrs),
    createAtaA: createAssociatedTokenAccountIdempotentInstruction(
      payer,
      userAtaA,
      payer,
      addrs.mintA
    ),
    createAtaB: createAssociatedTokenAccountIdempotentInstruction(
      payer,
      userAtaB,
      payer,
      addrs.mintB
    ),
    createLpAta: createAssociatedTokenAccountIdempotentInstruction(
      payer,
      userLpAta,
      payer,
      addrs.lpMint
    ),
    addLiquidity: buildAddLiquidityIx(addrs, userAtaA, userAtaB, userLpAta, maxA, maxB, 0n),
    addresses: addrs,
  };
}
