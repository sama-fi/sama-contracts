use crate::errors::SamaError;
use crate::events::*;
use crate::state::*;
use anchor_lang::prelude::*;
use anchor_spl::token_interface::{revoke, Mint, Revoke, TokenAccount, TokenInterface};

#[derive(Accounts)]
#[instruction(batch_no: u64, nonce: u64)]
pub struct PlaceOrder<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [BATCH_SEED, batch_no.to_le_bytes().as_ref()], bump = batch.bump)]
    pub batch: Account<'info, Batch>,
    #[account(init, payer = owner, space = 8 + Order::INIT_SPACE, seeds = [ORDER_SEED, owner.key().as_ref(), nonce.to_le_bytes().as_ref()], bump)]
    pub order: Account<'info, Order>,
    #[account(init_if_needed, payer = owner, space = 8 + UserState::INIT_SPACE, seeds = [USER_SEED, owner.key().as_ref()], bump)]
    pub user_state: Account<'info, UserState>,
    pub sell_mint: InterfaceAccount<'info, Mint>,
    #[account(seeds = [ASSET_SEED, sell_mint.key().as_ref()], bump = sell_asset.bump, constraint = sell_asset.mint == sell_mint.key() @ SamaError::AssetNotRegistered)]
    pub sell_asset: Account<'info, Asset>,
    #[account(
        constraint = sell_token_account.owner == owner.key() @ SamaError::BadTokenAccount,
        constraint = sell_token_account.mint == sell_mint.key() @ SamaError::BadTokenAccount,
    )]
    pub sell_token_account: InterfaceAccount<'info, TokenAccount>,
    /// CHECK: the delegate PDA; only its address is compared with the token account's delegate.
    #[account(seeds = [AUTH_SEED], bump = config.auth_bump)]
    pub auth: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

/// Seals an order. The owner approved `auth` for the amount in the same transaction; this checks that it is so.
/// `commitment` hides the buy mint, the minimum and the salt; only `sell_mint` and `sell_amount` are public (level 1).
pub fn place_order(ctx: Context<PlaceOrder>, batch_no: u64, nonce: u64, sell_amount: u64, commitment: [u8; 32], expires_at: i64) -> Result<()> {
    let a = &ctx.accounts;
    let now = Clock::get()?.unix_timestamp;
    require!(!a.config.paused && !a.sell_asset.paused, SamaError::Paused);
    require!(sell_amount > 0, SamaError::ZeroAmount);
    require!(a.batch.batch_no == batch_no && a.batch.state == BatchState::Open && now < a.batch.closes_at, SamaError::BatchNotOpen);
    // The expiry is required and bounded, so an approval cannot hang around forever (PRD 14.5).
    require!(expires_at > a.batch.closes_at && expires_at <= now.checked_add(a.config.max_expiry_s).ok_or(SamaError::Math)?, SamaError::BadExpiry);

    let t = &a.sell_token_account;
    require!(!t.is_frozen(), SamaError::BadTokenAccount);
    require!(Option::<Pubkey>::from(t.delegate) == Some(a.auth.key()), SamaError::NotApproved);
    require!(t.delegated_amount >= sell_amount && t.amount >= sell_amount, SamaError::NotApproved);

    let o = &mut ctx.accounts.order;
    o.owner = ctx.accounts.owner.key();
    o.batch_no = batch_no;
    o.nonce = nonce;
    o.sell_mint = ctx.accounts.sell_mint.key();
    o.sell_amount = sell_amount;
    o.filled_sell = 0;
    o.received_total = 0;
    o.commitment = commitment;
    o.created_at = now;
    o.expires_at = expires_at;
    o.status = OrderStatus::Open;
    o.bump = ctx.bumps.order;

    let u = &mut ctx.accounts.user_state;
    u.owner = ctx.accounts.owner.key();
    u.orders_placed = u.orders_placed.checked_add(1).ok_or(SamaError::Math)?;
    u.last_order_at = now;
    u.bump = ctx.bumps.user_state;

    let b = &mut ctx.accounts.batch;
    b.order_count = b.order_count.checked_add(1).ok_or(SamaError::Math)?;

    emit!(OrderPlaced { order: ctx.accounts.order.key(), owner: ctx.accounts.owner.key(), batch_no, sell_mint: ctx.accounts.sell_mint.key(), sell_amount, commitment, expires_at });
    Ok(())
}

#[derive(Accounts)]
pub struct CloseOrder<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,
    #[account(seeds = [BATCH_SEED, order.batch_no.to_le_bytes().as_ref()], bump = batch.bump)]
    pub batch: Account<'info, Batch>,
    #[account(mut, close = owner, has_one = owner @ SamaError::BadOrder, constraint = order.batch_no == batch.batch_no @ SamaError::BadOrder)]
    pub order: Account<'info, Order>,
    #[account(constraint = sell_mint.key() == order.sell_mint @ SamaError::BadTokenAccount)]
    pub sell_mint: InterfaceAccount<'info, Mint>,
    #[account(
        mut,
        constraint = sell_token_account.owner == owner.key() @ SamaError::BadTokenAccount,
        constraint = sell_token_account.mint == order.sell_mint @ SamaError::BadTokenAccount,
    )]
    pub sell_token_account: InterfaceAccount<'info, TokenAccount>,
    pub token_program: Interface<'info, TokenInterface>,
}

/// One approval per token account is shared by every order on it, and a new approval replaces the old amount. So the
/// approval is revoked only when it covers no more than this order's unsold part; otherwise other orders still rely on
/// it and it stays (they would fail safe at settlement if it ran short).
fn release(ctx: &Context<CloseOrder>) -> Result<()> {
    let o = &ctx.accounts.order;
    let t = &ctx.accounts.sell_token_account;
    let unsold = o.sell_amount.saturating_sub(o.filled_sell);
    if t.delegate.is_some() && t.delegated_amount <= unsold {
        revoke(CpiContext::new(ctx.accounts.token_program.to_account_info(), Revoke { source: t.to_account_info(), authority: ctx.accounts.owner.to_account_info() }))?;
    }
    Ok(())
}

/// Cancel while the batch is still open. Free, and never blocked by a pause.
pub fn cancel_order(ctx: Context<CloseOrder>) -> Result<()> {
    require!(ctx.accounts.batch.state == BatchState::Open, SamaError::BatchNotOpen);
    release(&ctx)?;
    emit!(OrderCancelled { order: ctx.accounts.order.key(), owner: ctx.accounts.owner.key(), batch_no: ctx.accounts.order.batch_no, reason: 0 });
    Ok(())
}

/// Close an order that is past `expires_at`, or whose batch ended without it (rejected or settled). Never blocked by a
/// pause. This is the user's way out when the keeper or matcher disappears.
pub fn expire_order(ctx: Context<CloseOrder>) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let b = &ctx.accounts.batch;
    let ended = matches!(b.state, BatchState::Rejected | BatchState::Settled);
    require!(ended || now >= ctx.accounts.order.expires_at, SamaError::NotClosable);
    release(&ctx)?;
    emit!(OrderCancelled { order: ctx.accounts.order.key(), owner: ctx.accounts.owner.key(), batch_no: ctx.accounts.order.batch_no, reason: if ended { 2 } else { 1 } });
    Ok(())
}
