use anchor_lang::prelude::*;

#[error_code]
pub enum SmartChalkError {
    #[msg("Slippage tolerance exceeded")]
    SlippageExceeded,
    #[msg("Insufficient liquidity in pool")]
    InsufficientLiquidity,
    #[msg("Arithmetic overflow")]
    MathOverflow,
    #[msg("Fee rate must be 0-1000 basis points")]
    InvalidFeeRate,
    #[msg("Amount must be greater than zero")]
    ZeroAmount,
    #[msg("Token mints must be different")]
    SameMint,
}
