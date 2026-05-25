use crate::{
    errors::SmartChalkError,
    math::checked_mul_div,
    state::PoolState,
};
use anchor_lang::prelude::*;
use anchor_spl::token::{self, Burn, Mint, Token, TokenAccount, Transfer};

#[derive(Accounts)]
pub struct RemoveLiquidity<'info> {
    #[account(mut)]
    pub user: Signer<'info>,

    #[account(
        mut,
        seeds = [b"pool", pool_state.token_a_mint.as_ref(), pool_state.token_b_mint.as_ref()],
        bump = pool_state.pool_bump,
    )]
    pub pool_state: Account<'info, PoolState>,

    /// CHECK: PDA verified via seeds
    #[account(
        seeds = [b"authority", pool_state.key().as_ref()],
        bump = pool_state.authority_bump,
    )]
    pub pool_authority: UncheckedAccount<'info>,

    #[account(
        mut,
        seeds = [b"vault_a", pool_state.key().as_ref()],
        bump = pool_state.vault_a_bump,
        token::mint = pool_state.token_a_mint,
        token::authority = pool_authority,
    )]
    pub token_a_vault: Account<'info, TokenAccount>,

    #[account(
        mut,
        seeds = [b"vault_b", pool_state.key().as_ref()],
        bump = pool_state.vault_b_bump,
        token::mint = pool_state.token_b_mint,
        token::authority = pool_authority,
    )]
    pub token_b_vault: Account<'info, TokenAccount>,

    #[account(
        mut,
        seeds = [b"lp_mint", pool_state.key().as_ref()],
        bump = pool_state.lp_mint_bump,
    )]
    pub lp_mint: Account<'info, Mint>,

    #[account(
        mut,
        token::mint = lp_mint,
        token::authority = user,
    )]
    pub user_lp_token: Account<'info, TokenAccount>,

    #[account(
        mut,
        token::mint = pool_state.token_a_mint,
        token::authority = user,
    )]
    pub user_token_a: Account<'info, TokenAccount>,

    #[account(
        mut,
        token::mint = pool_state.token_b_mint,
        token::authority = user,
    )]
    pub user_token_b: Account<'info, TokenAccount>,

    pub token_program: Program<'info, Token>,
}

pub fn handler(
    ctx: Context<RemoveLiquidity>,
    lp_amount: u64,
    min_a: u64,
    min_b: u64,
) -> Result<()> {
    require!(lp_amount > 0, SmartChalkError::ZeroAmount);

    let reserve_a = ctx.accounts.pool_state.reserve_a;
    let reserve_b = ctx.accounts.pool_state.reserve_b;
    let total_lp = ctx.accounts.pool_state.total_lp_supply;
    let authority_bump = ctx.accounts.pool_state.authority_bump;
    let pool_key = ctx.accounts.pool_state.key();

    require!(lp_amount <= total_lp, SmartChalkError::InsufficientLiquidity);

    let actual_a =
        checked_mul_div(lp_amount, reserve_a, total_lp).ok_or(SmartChalkError::MathOverflow)?;
    let actual_b =
        checked_mul_div(lp_amount, reserve_b, total_lp).ok_or(SmartChalkError::MathOverflow)?;

    require!(actual_a >= min_a, SmartChalkError::SlippageExceeded);
    require!(actual_b >= min_b, SmartChalkError::SlippageExceeded);

    token::burn(
        CpiContext::new(
            ctx.accounts.token_program.to_account_info(),
            Burn {
                mint: ctx.accounts.lp_mint.to_account_info(),
                from: ctx.accounts.user_lp_token.to_account_info(),
                authority: ctx.accounts.user.to_account_info(),
            },
        ),
        lp_amount,
    )?;

    let signer_seeds: &[&[&[u8]]] = &[&[b"authority", pool_key.as_ref(), &[authority_bump]]];

    token::transfer(
        CpiContext::new_with_signer(
            ctx.accounts.token_program.to_account_info(),
            Transfer {
                from: ctx.accounts.token_a_vault.to_account_info(),
                to: ctx.accounts.user_token_a.to_account_info(),
                authority: ctx.accounts.pool_authority.to_account_info(),
            },
            signer_seeds,
        ),
        actual_a,
    )?;

    token::transfer(
        CpiContext::new_with_signer(
            ctx.accounts.token_program.to_account_info(),
            Transfer {
                from: ctx.accounts.token_b_vault.to_account_info(),
                to: ctx.accounts.user_token_b.to_account_info(),
                authority: ctx.accounts.pool_authority.to_account_info(),
            },
            signer_seeds,
        ),
        actual_b,
    )?;

    let pool = &mut ctx.accounts.pool_state;
    pool.reserve_a = pool
        .reserve_a
        .checked_sub(actual_a)
        .ok_or(SmartChalkError::MathOverflow)?;
    pool.reserve_b = pool
        .reserve_b
        .checked_sub(actual_b)
        .ok_or(SmartChalkError::MathOverflow)?;
    pool.total_lp_supply = pool
        .total_lp_supply
        .checked_sub(lp_amount)
        .ok_or(SmartChalkError::MathOverflow)?;

    Ok(())
}
