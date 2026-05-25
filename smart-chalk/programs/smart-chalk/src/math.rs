use crate::errors::SmartChalkError;
use anchor_lang::prelude::*;

pub fn integer_sqrt(n: u128) -> u128 {
    if n == 0 {
        return 0;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

pub fn checked_mul_div(a: u64, b: u64, c: u64) -> Option<u64> {
    (a as u128)
        .checked_mul(b as u128)?
        .checked_div(c as u128)
        .map(|v| v as u64)
}

pub fn compute_swap_output(
    reserve_in: u64,
    reserve_out: u64,
    amount_in: u64,
    fee_bps: u64,
) -> Result<u64> {
    let k = (reserve_in as u128)
        .checked_mul(reserve_out as u128)
        .ok_or_else(|| error!(SmartChalkError::MathOverflow))?;

    let amount_in_with_fee = (amount_in as u128)
        .checked_mul(10000u128 - fee_bps as u128)
        .ok_or_else(|| error!(SmartChalkError::MathOverflow))?
        / 10000;

    let new_reserve_in = (reserve_in as u128)
        .checked_add(amount_in_with_fee)
        .ok_or_else(|| error!(SmartChalkError::MathOverflow))?;

    let new_reserve_out = k
        .checked_div(new_reserve_in)
        .ok_or_else(|| error!(SmartChalkError::MathOverflow))?;

    let amount_out = (reserve_out as u128)
        .checked_sub(new_reserve_out)
        .ok_or_else(|| error!(SmartChalkError::MathOverflow))?;

    Ok(amount_out as u64)
}
