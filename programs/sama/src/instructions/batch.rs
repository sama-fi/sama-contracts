use crate::errors::SamaError;
use crate::events::*;
use crate::state::*;
use anchor_lang::prelude::*;

#[event_cpi]
#[derive(Accounts)]
pub struct OpenBatch<'info> {
    #[account(mut)]
    pub keeper: Signer<'info>,
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump, has_one = keeper @ SamaError::Unauthorized)]
    pub config: Account<'info, Config>,
    #[account(init, payer = keeper, space = 8 + Batch::INIT_SPACE, seeds = [BATCH_SEED, config.next_batch_no.to_le_bytes().as_ref()], bump)]
    pub batch: Account<'info, Batch>,
    pub system_program: Program<'info, System>,
}

pub fn open_batch(ctx: Context<OpenBatch>) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let c = &mut ctx.accounts.config;
    require!(!c.paused, SamaError::Paused);
    // One batch at a time: the next opens only after the previous one's window has ended.
    require!(now >= c.last_closes_at, SamaError::BatchOverlap);
    let b = &mut ctx.accounts.batch;
    b.batch_no = c.next_batch_no;
    b.state = BatchState::Open;
    b.opens_at = now;
    b.closes_at = now.checked_add(c.batch_duration_s).ok_or(SamaError::Math)?;
    b.order_count = 0;
    b.ring_count = 0;
    b.bump = ctx.bumps.batch;
    c.last_closes_at = b.closes_at;
    c.next_batch_no = c.next_batch_no.checked_add(1).ok_or(SamaError::Math)?;
    emit_cpi!(BatchOpened { batch_no: b.batch_no, opens_at: b.opens_at, closes_at: b.closes_at });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct KeeperBatch<'info> {
    pub keeper: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump, has_one = keeper @ SamaError::Unauthorized)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [BATCH_SEED, batch.batch_no.to_le_bytes().as_ref()], bump = batch.bump)]
    pub batch: Account<'info, Batch>,
}

pub fn seal_batch(ctx: Context<KeeperBatch>) -> Result<()> {
    let b = &mut ctx.accounts.batch;
    require!(b.state == BatchState::Open, SamaError::BadBatchState);
    require!(Clock::get()?.unix_timestamp >= b.closes_at, SamaError::TooEarly);
    b.state = BatchState::Sealed;
    emit_cpi!(BatchSealed { batch_no: b.batch_no, order_count: b.order_count });
    Ok(())
}

/// Anything not yet settled can be rejected. A rejected batch lets every owner expire their order at once and revoke
/// the approval, without waiting for `expires_at` (FR-C9).
pub fn reject_batch(ctx: Context<KeeperBatch>, reason: u8) -> Result<()> {
    let b = &mut ctx.accounts.batch;
    require!(matches!(b.state, BatchState::Open | BatchState::Sealed | BatchState::Priced | BatchState::Settling), SamaError::BadBatchState);
    b.state = BatchState::Rejected;
    emit_cpi!(BatchRejected { batch_no: b.batch_no, reason });
    Ok(())
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct PriceInput {
    pub mint: Pubkey,
    pub price_e8: u64,
}

#[event_cpi]
#[derive(Accounts)]
pub struct PostPrices<'info> {
    #[account(mut)]
    pub keeper: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump, has_one = keeper @ SamaError::Unauthorized)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [BATCH_SEED, batch.batch_no.to_le_bytes().as_ref()], bump = batch.bump)]
    pub batch: Account<'info, Batch>,
    #[account(init, payer = keeper, space = 8 + PriceSnapshot::INIT_SPACE, seeds = [PRICE_SEED, batch.batch_no.to_le_bytes().as_ref()], bump)]
    pub snapshot: Account<'info, PriceSnapshot>,
    pub system_program: Program<'info, System>,
}

/// The program stores whatever the keeper posts. It does **not** cross-check the prices on chain (no oracle account is
/// read), so a leaked keeper key can post any price the guard band lets through. See README "Trust".
pub fn post_prices(ctx: Context<PostPrices>, prices: Vec<PriceInput>, market_open: bool) -> Result<()> {
    let b = &mut ctx.accounts.batch;
    require!(!ctx.accounts.config.paused, SamaError::Paused);
    require!(b.state == BatchState::Sealed, SamaError::BadBatchState);
    require!(!prices.is_empty() && prices.len() <= MAX_PRICES, SamaError::BadPrices);
    let mut entries = [PriceEntry::default(); MAX_PRICES];
    for (i, p) in prices.iter().enumerate() {
        require!(p.price_e8 > 0, SamaError::BadPrices);
        require!(!prices[..i].iter().any(|q| q.mint == p.mint), SamaError::BadPrices);
        entries[i] = PriceEntry { mint: p.mint, price_e8: p.price_e8 };
    }
    let now = Clock::get()?.unix_timestamp;
    let s = &mut ctx.accounts.snapshot;
    s.batch_no = b.batch_no;
    s.posted_at = now;
    s.market_open = market_open;
    s.count = prices.len() as u8;
    s.entries = entries;
    s.bump = ctx.bumps.snapshot;
    b.state = BatchState::Priced;
    emit_cpi!(BatchPriced { batch_no: b.batch_no, posted_at: now, market_open });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct FinalizeBatch<'info> {
    pub matcher: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump, has_one = matcher @ SamaError::Unauthorized)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [BATCH_SEED, batch.batch_no.to_le_bytes().as_ref()], bump = batch.bump)]
    pub batch: Account<'info, Batch>,
}

/// Ends the batch. Orders with something left unsold can then be expired by their owners, who also revoke the approval.
pub fn finalize_batch(ctx: Context<FinalizeBatch>) -> Result<()> {
    let b = &mut ctx.accounts.batch;
    require!(matches!(b.state, BatchState::Priced | BatchState::Settling), SamaError::BadBatchState);
    b.state = BatchState::Settled;
    emit_cpi!(BatchSettled { batch_no: b.batch_no, rings: b.ring_count });
    Ok(())
}
