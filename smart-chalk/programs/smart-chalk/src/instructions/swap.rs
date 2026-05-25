use crate::{
    errors::SmartChalkError,
    math::compute_swap_output,
    state::PoolState,
};
use anchor_lang::prelude::*;
use anchor_spl::token::{self, Token, TokenAccount, Transfer};

#[derive(Accounts)]
pub struct Swap<'info> {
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

    /// User's token A account (input when a_to_b=true, output when a_to_b=false)
    #[account(
        mut,
        token::mint = pool_state.token_a_mint,
        token::authority = user,
    )]
    pub user_token_a: Account<'info, TokenAccount>,

    /// User's token B account (output when a_to_b=true, input when a_to_b=false)
    #[account(
        mut,
        token::mint = pool_state.token_b_mint,
        token::authority = user,
    )]
    pub user_token_b: Account<'info, TokenAccount>,

    pub token_program: Program<'info, Token>,
}

pub fn handler(
    ctx: Context<Swap>,
    amount_in: u64,
    min_amount_out: u64,
    a_to_b: bool,
) -> Result<()> {
    require!(amount_in > 0, SmartChalkError::ZeroAmount);

    let reserve_a = ctx.accounts.pool_state.reserve_a;
    let reserve_b = ctx.accounts.pool_state.reserve_b;
    let fee_rate_bps = ctx.accounts.pool_state.fee_rate_bps;
    let authority_bump = ctx.accounts.pool_state.authority_bump;
    let pool_key = ctx.accounts.pool_state.key();

    require!(reserve_a > 0 && reserve_b > 0, SmartChalkError::InsufficientLiquidity);

    let (reserve_in, reserve_out) = if a_to_b {
        (reserve_a, reserve_b)
    } else {
        (reserve_b, reserve_a)
    };

    let amount_out = compute_swap_output(reserve_in, reserve_out, amount_in, fee_rate_bps)?;
    require!(amount_out >= min_amount_out, SmartChalkError::SlippageExceeded);

    let signer_seeds: &[&[&[u8]]] = &[&[b"authority", pool_key.as_ref(), &[authority_bump]]];

    if a_to_b {
        token::transfer(
            CpiContext::new(
                ctx.accounts.token_program.to_account_info(),
                Transfer {
                    from: ctx.accounts.user_token_a.to_account_info(),
                    to: ctx.accounts.token_a_vault.to_account_info(),
                    authority: ctx.accounts.user.to_account_info(),
                },
            ),
            amount_in,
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
            amount_out,
        )?;
    } else {
        token::transfer(
            CpiContext::new(
                ctx.accounts.token_program.to_account_info(),
                Transfer {
                    from: ctx.accounts.user_token_b.to_account_info(),
                    to: ctx.accounts.token_b_vault.to_account_info(),
                    authority: ctx.accounts.user.to_account_info(),
                },
            ),
            amount_in,
        )?;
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
            amount_out,
        )?;
    }

    let pool = &mut ctx.accounts.pool_state;
    if a_to_b {
        pool.reserve_a = pool
            .reserve_a
            .checked_add(amount_in)
            .ok_or(SmartChalkError::MathOverflow)?;
        pool.reserve_b = pool
            .reserve_b
            .checked_sub(amount_out)
            .ok_or(SmartChalkError::MathOverflow)?;
    } else {
        pool.reserve_b = pool
            .reserve_b
            .checked_add(amount_in)
            .ok_or(SmartChalkError::MathOverflow)?;
        pool.reserve_a = pool
            .reserve_a
            .checked_sub(amount_out)
            .ok_or(SmartChalkError::MathOverflow)?;
    }

    Ok(())
}
