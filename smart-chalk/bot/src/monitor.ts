import Client, {
  CommitmentLevel,
  SubscribeRequest,
} from "@triton-one/yellowstone-grpc";
import { EventEmitter } from "events";
import { PublicKey } from "@solana/web3.js";
import { config } from "./config";

const TOKEN_PROGRAM = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";
const TOKEN_2022_PROGRAM = "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb";

// SPL Token instruction discriminators for InitializeMint variants
const INIT_MINT = 0;
const INIT_MINT_2 = 20; // no rent sysvar

export interface NewTokenEvent {
  mintAddress: PublicKey;
  decimals: number;
  mintAuthority: PublicKey;
  txSlot: bigint;
}

export declare interface TokenMonitor {
  on(event: "newToken", listener: (e: NewTokenEvent) => void): this;
  on(event: "error", listener: (err: Error) => void): this;
}

export class TokenMonitor extends EventEmitter {
  private client: Client;

  constructor() {
    super();
    this.client = new Client(config.grpcEndpoint, config.grpcToken, {
      grpcMaxDecodingMessageSize: 64 * 1024 * 1024,
    });
  }

  async start(): Promise<void> {
    await this.client.connect();
    const stream = await this.client.subscribe();

    stream.on("error", (err: Error) => {
      console.error("[monitor] gRPC stream error:", err.message);
      this.emit("error", err);
    });

    stream.on("end", () => {
      console.warn("[monitor] gRPC stream ended unexpectedly");
    });

    stream.on("data", (data: any) => {
      if (data.transaction) {
        this.parseTransaction(data.transaction);
      }
    });

    const request: SubscribeRequest = {
      accounts: {},
      slots: {},
      transactions: {
        // Subscribe to any tx that includes the token program
        tokenProgram: {
          vote: false,
          failed: false,
          accountInclude: [TOKEN_PROGRAM, TOKEN_2022_PROGRAM],
          accountExclude: [],
          accountRequired: [],
        },
      },
      transactionsStatus: {},
      entry: {},
      blocks: {},
      blocksMeta: {},
      commitment: CommitmentLevel.PROCESSED,
      accountsDataSlice: [],
      ping: undefined,
    };

    await new Promise<void>((resolve, reject) => {
      stream.write(request, (err: Error | null | undefined) => {
        if (err) {
          reject(err);
        } else {
          console.log("[monitor] Subscribed to token program transactions");
          resolve();
        }
      });
    });
  }

  private parseTransaction(txUpdate: any): void {
    try {
      const slot = BigInt(txUpdate.slot ?? 0);
      const txInfo = txUpdate.transaction;
      if (!txInfo?.transaction?.message) return;

      const message = txInfo.transaction.message;

      // Account keys come as raw byte arrays
      const accountKeys: PublicKey[] = (message.accountKeys ?? []).map(
        (k: Uint8Array) => new PublicKey(k)
      );

      for (const ix of message.instructions ?? []) {
        const programKey = accountKeys[ix.programIdIndex];
        if (!programKey) continue;

        const programStr = programKey.toBase58();
        if (programStr !== TOKEN_PROGRAM && programStr !== TOKEN_2022_PROGRAM) {
          continue;
        }

        const data: Uint8Array = ix.data;
        if (!data || data.length < 35) continue;

        const discriminator = data[0];
        if (discriminator !== INIT_MINT && discriminator !== INIT_MINT_2) {
          continue;
        }

        const accounts: number[] = ix.accounts ?? [];
        if (accounts.length < 1) continue;

        const mintKey = accountKeys[accounts[0]];
        if (!mintKey) continue;

        // InitializeMint data layout (after discriminator byte):
        //   decimals       : u8    (offset 1)
        //   mint_authority : [u8;32] (offset 2..34)
        //   freeze_auth_opt: u8    (offset 34, 0=None 1=Some)
        const decimals = data[1];
        const mintAuthority = new PublicKey(data.slice(2, 34));

        // Optional deployer filter
        if (config.watchDeployerAddress) {
          const numSigners = message.header?.numRequiredSignatures ?? 1;
          const signerKeys = accountKeys.slice(0, numSigners);
          const isFromDeployer = signerKeys.some((k) =>
            k.equals(config.watchDeployerAddress!)
          );
          if (!isFromDeployer) continue;
        }

        console.log(
          `[monitor] New mint at slot ${slot}: ${mintKey.toBase58()} (decimals=${decimals})`
        );

        this.emit("newToken", {
          mintAddress: mintKey,
          decimals,
          mintAuthority,
          txSlot: slot,
        } satisfies NewTokenEvent);
      }
    } catch (err) {
      // Non-fatal: log and continue
      console.error("[monitor] Parse error:", err);
    }
  }
}
