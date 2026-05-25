use anchor_lang::prelude::*;

pub mod errors;
pub mod instructions;
pub mod math;
pub mod state;

use instructions::*;

// Replace with your deployed program ID: `solana-keygen grind --starts-with SmC:1`
declare_id!("SmCHkabFgr8sPvtLGFdMizKZ6jTBzEV3Q7BrsPtQWuu");

#[program]
pub mod smart_chalk {
    use super::*;

    /// Create a new liquidity pool for a token pair.
    /// Mints must be sorted ascending by pubkey (client responsibility).
    pub fn initialize_pool(ctx: Context<InitializePool>, fee_rate_bps: u64) -> Result<()> {
        instructions::initialize_pool::handler(ctx, fee_rate_bps)
    }

    /// Deposit tokens into an existing pool and receive LP tokens.
    pub fn add_liquidity(
        ctx: Context<AddLiquidity>,
        max_a: u64,
        max_b: u64,
        min_lp: u64,
    ) -> Result<()> {
        instructions::add_liquidity::handler(ctx, max_a, max_b, min_lp)
    }

    /// Burn LP tokens and withdraw proportional reserves.
    pub fn remove_liquidity(
        ctx: Context<RemoveLiquidity>,
        lp_amount: u64,
        min_a: u64,
        min_b: u64,
    ) -> Result<()> {
        instructions::remove_liquidity::handler(ctx, lp_amount, min_a, min_b)
    }

    /// Swap one token for the other using the constant-product formula.
    /// Set `a_to_b = true` to trade token A for token B, false for the reverse.
    pub fn swap(
        ctx: Context<Swap>,
        amount_in: u64,
        min_amount_out: u64,
        a_to_b: bool,
    ) -> Result<()> {
        instructions::swap::handler(ctx, amount_in, min_amount_out, a_to_b)
    }
}
