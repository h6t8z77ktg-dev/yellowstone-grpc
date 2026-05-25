import { Connection } from "@solana/web3.js";
import { config } from "./config";
import { TokenMonitor, NewTokenEvent } from "./monitor";
import { buildPoolInstructions } from "./pool";
import { submitPoolBundle } from "./jito";

async function main(): Promise<void> {
  console.log("=== Smart Chalk Bot ===");
  console.log(`Program ID : ${config.programId.toBase58()}`);
  console.log(`Wallet     : ${config.wallet.publicKey.toBase58()}`);
  console.log(`Base mint  : ${config.baseTokenMint.toBase58()}`);
  console.log(`Fee rate   : ${config.poolFeeRateBps} bps`);
  console.log(`Jito tip   : ${config.jitoTipLamports} lamports`);
  if (config.watchDeployerAddress) {
    console.log(`Deployer filter: ${config.watchDeployerAddress.toBase58()}`);
  }
  console.log("──────────────────────");

  const connection = new Connection(config.rpcUrl, config.commitment);

  // Deduplicate: skip if we already started building for this mint in this session
  const seen = new Set<string>();

  const monitor = new TokenMonitor();

  monitor.on("error", (err) => {
    console.error("[main] Monitor error:", err.message);
    // In production you'd reconnect here with backoff
  });

  monitor.on("newToken", async (event: NewTokenEvent) => {
    const mintStr = event.mintAddress.toBase58();

    if (seen.has(mintStr)) {
      console.log(`[main] Already handling ${mintStr}, skipping duplicate`);
      return;
    }
    seen.add(mintStr);

    console.log(`\n[main] Handling new token: ${mintStr}`);

    try {
      const ixs = await buildPoolInstructions(event, connection);

      // Pack all instructions into a single transaction for the pool TX
      const allPoolIxs = [
        ixs.createAtaA,
        ixs.createAtaB,
        ixs.createLpAta,
        ixs.initPool,
        ixs.addLiquidity,
      ];

      const result = await submitPoolBundle(allPoolIxs, connection);

      console.log(
        `[main] Pool created for ${mintStr}\n` +
          `       Pool state : ${ixs.addresses.poolState.toBase58()}\n` +
          `       LP mint    : ${ixs.addresses.lpMint.toBase58()}\n` +
          `       Bundle ID  : ${result.bundleId}`
      );
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      console.error(`[main] Failed to create pool for ${mintStr}: ${msg}`);
      // Remove from seen so it can be retried if the monitor sees it again
      seen.delete(mintStr);
    }
  });

  await monitor.start();
  console.log("[main] Bot running — waiting for new token mints…");

  // Keep the process alive
  await new Promise(() => {});
}

main().catch((err) => {
  console.error("Fatal:", err);
  process.exit(1);
});
