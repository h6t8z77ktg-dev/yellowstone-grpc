use crate::{
    errors::SmartChalkError,
    math::{checked_mul_div, integer_sqrt},
    state::PoolState,
};
use anchor_lang::prelude::*;
use anchor_spl::token::{self, Mint, MintTo, Token, TokenAccount, Transfer};

#[derive(Accounts)]
pub struct AddLiquidity<'info> {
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

    #[account(
        mut,
        token::mint = lp_mint,
        token::authority = user,
    )]
    pub user_lp_token: Account<'info, TokenAccount>,

    pub system_program: Program<'info, System>,
    pub token_program: Program<'info, Token>,
    pub rent: Sysvar<'info, Rent>,
}

pub fn handler(ctx: Context<AddLiquidity>, max_a: u64, max_b: u64, min_lp: u64) -> Result<()> {
    require!(max_a > 0 && max_b > 0, SmartChalkError::ZeroAmount);

    let reserve_a = ctx.accounts.pool_state.reserve_a;
    let reserve_b = ctx.accounts.pool_state.reserve_b;
    let total_lp = ctx.accounts.pool_state.total_lp_supply;
    let authority_bump = ctx.accounts.pool_state.authority_bump;
    let pool_key = ctx.accounts.pool_state.key();

    let (actual_a, actual_b, lp_amount) = if total_lp == 0 {
        let product = (max_a as u128)
            .checked_mul(max_b as u128)
            .ok_or(SmartChalkError::MathOverflow)?;
        let lp = integer_sqrt(product);
        require!(lp > 0, SmartChalkError::InsufficientLiquidity);
        (max_a, max_b, lp as u64)
    } else {
        require!(reserve_a > 0 && reserve_b > 0, SmartChalkError::InsufficientLiquidity);

        let required_b = (max_a as u128)
            .checked_mul(reserve_b as u128)
            .ok_or(SmartChalkError::MathOverflow)?
            .checked_div(reserve_a as u128)
            .ok_or(SmartChalkError::MathOverflow)?;

        let (actual_a, actual_b) = if required_b <= max_b as u128 {
            (max_a, required_b as u64)
        } else {
            let required_a = (max_b as u128)
                .checked_mul(reserve_a as u128)
                .ok_or(SmartChalkError::MathOverflow)?
                .checked_div(reserve_b as u128)
                .ok_or(SmartChalkError::MathOverflow)?;
            (required_a as u64, max_b)
        };

        let lp = checked_mul_div(actual_a, total_lp, reserve_a)
            .ok_or(SmartChalkError::MathOverflow)?;

        (actual_a, actual_b, lp)
    };

    require!(lp_amount >= min_lp, SmartChalkError::SlippageExceeded);

    token::transfer(
        CpiContext::new(
            ctx.accounts.token_program.to_account_info(),
            Transfer {
                from: ctx.accounts.user_token_a.to_account_info(),
                to: ctx.accounts.token_a_vault.to_account_info(),
                authority: ctx.accounts.user.to_account_info(),
            },
        ),
        actual_a,
    )?;

    token::transfer(
        CpiContext::new(
            ctx.accounts.token_program.to_account_info(),
            Transfer {
                from: ctx.accounts.user_token_b.to_account_info(),
                to: ctx.accounts.token_b_vault.to_account_info(),
                authority: ctx.accounts.user.to_account_info(),
            },
        ),
        actual_b,
    )?;

    let signer_seeds: &[&[&[u8]]] = &[&[b"authority", pool_key.as_ref(), &[authority_bump]]];

    token::mint_to(
        CpiContext::new_with_signer(
            ctx.accounts.token_program.to_account_info(),
            MintTo {
                mint: ctx.accounts.lp_mint.to_account_info(),
                to: ctx.accounts.user_lp_token.to_account_info(),
                authority: ctx.accounts.pool_authority.to_account_info(),
            },
            signer_seeds,
        ),
        lp_amount,
    )?;

    let pool = &mut ctx.accounts.pool_state;
    pool.reserve_a = pool
        .reserve_a
        .checked_add(actual_a)
        .ok_or(SmartChalkError::MathOverflow)?;
    pool.reserve_b = pool
        .reserve_b
        .checked_add(actual_b)
        .ok_or(SmartChalkError::MathOverflow)?;
    pool.total_lp_supply = pool
        .total_lp_supply
        .checked_add(lp_amount)
        .ok_or(SmartChalkError::MathOverflow)?;

    Ok(())
}
