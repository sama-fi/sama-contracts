//! SAMA on Solana: sealed batch orders, settled as atomic rings through one delegate PDA. See README for what the
//! program does and does not protect against. Arithmetic lives in `sama-core` so it is tested without a validator.

use anchor_lang::prelude::*;

pub mod errors;
pub mod events;
pub mod instructions;
pub mod state;

use instructions::*;

// Placeholder id. Generate a keypair, put its pubkey here and in Anchor.toml, and give the SDK the same address.
declare_id!("DS2jsGXHzJGdovHDCzMBjDeNY3UHBX9jA9icwxjiLTxm");

#[program]
pub mod sama {
    use super::*;

    pub fn initialize(ctx: Context<Initialize>, params: ConfigParams) -> Result<()> {
        admin::initialize(ctx, params)
    }
    pub fn update_config(ctx: Context<AdminOnly>, params: ConfigParams) -> Result<()> {
        admin::update_config(ctx, params)
    }
    pub fn set_pause(ctx: Context<AdminOnly>, paused: bool) -> Result<()> {
        admin::set_pause(ctx, paused)
    }
    pub fn register_asset(ctx: Context<RegisterAsset>) -> Result<()> {
        admin::register_asset(ctx)
    }
    pub fn set_asset_paused(ctx: Context<SetAssetPaused>, paused: bool) -> Result<()> {
        admin::set_asset_paused(ctx, paused)
    }

    pub fn open_batch(ctx: Context<OpenBatch>) -> Result<()> {
        batch::open_batch(ctx)
    }
    pub fn seal_batch(ctx: Context<KeeperBatch>) -> Result<()> {
        batch::seal_batch(ctx)
    }
    pub fn reject_batch(ctx: Context<KeeperBatch>, reason: u8) -> Result<()> {
        batch::reject_batch(ctx, reason)
    }
    pub fn post_prices(ctx: Context<PostPrices>, prices: Vec<PriceInput>, market_open: bool) -> Result<()> {
        batch::post_prices(ctx, prices, market_open)
    }
    pub fn finalize_batch(ctx: Context<FinalizeBatch>) -> Result<()> {
        batch::finalize_batch(ctx)
    }

    pub fn place_order(ctx: Context<PlaceOrder>, batch_no: u64, nonce: u64, sell_amount: u64, commitment: [u8; 32], expires_at: i64) -> Result<()> {
        order::place_order(ctx, batch_no, nonce, sell_amount, commitment, expires_at)
    }
    pub fn cancel_order(ctx: Context<CloseOrder>) -> Result<()> {
        order::cancel_order(ctx)
    }
    pub fn expire_order(ctx: Context<CloseOrder>) -> Result<()> {
        order::expire_order(ctx)
    }

    pub fn settle_ring<'info>(ctx: Context<'_, '_, 'info, 'info, SettleRing<'info>>, reveals: Vec<LegReveal>) -> Result<()> {
        settle::settle_ring(ctx, reveals)
    }
    pub fn mark_routed(ctx: Context<MarkRouted>, buy_mint: Pubkey, min_receive: u64, salt: [u8; 32], sold: u64, received: u64) -> Result<()> {
        settle::mark_routed(ctx, buy_mint, min_receive, salt, sold, received)
    }
}
