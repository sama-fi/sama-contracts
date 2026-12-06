use crate::errors::SamaError;
use crate::events::*;
use crate::state::*;
use anchor_lang::prelude::*;
use anchor_spl::token_2022::spl_token_2022;
use anchor_spl::token_interface::{transfer_checked, Mint, TokenAccount, TransferChecked};
use sama_core::{check_ring, commitment, required_receive, Leg, Limits, RingError};

/// What the matcher reveals for one leg. Each field is checked against the commitment the owner signed.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct LegReveal {
    pub buy_mint: Pubkey,
    pub min_receive: u64,
    pub salt: [u8; 32],
    /// How much of the order's sell mint is sold in this ring.
    pub give: u64,
}

/// Accounts per leg in `remaining_accounts`, in this order.
pub const PER_LEG: usize = 6;
// 0 order (mut), 1 sell asset, 2 sell mint, 3 owner's sell token account (mut, source),
// 4 destination token account (mut): the previous leg's owner, for this leg's sell mint, 5 token program.

#[event_cpi]
#[derive(Accounts)]
pub struct SettleRing<'info> {
    pub matcher: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump, has_one = matcher @ SamaError::Unauthorized)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [BATCH_SEED, batch.batch_no.to_le_bytes().as_ref()], bump = batch.bump)]
    pub batch: Account<'info, Batch>,
    #[account(seeds = [PRICE_SEED, batch.batch_no.to_le_bytes().as_ref()], bump = snapshot.bump)]
    pub snapshot: Account<'info, PriceSnapshot>,
    /// CHECK: the delegate PDA; signs the transfers.
    #[account(seeds = [AUTH_SEED], bump = config.auth_bump)]
    pub auth: UncheckedAccount<'info>,
}

fn ring_err(e: RingError) -> Error {
    match e {
        RingError::BadRing => error!(SamaError::BadRing),
        RingError::Overfill => error!(SamaError::Overfill),
        RingError::BelowMinimum => error!(SamaError::BelowMinimum),
        RingError::OrderTooLarge => error!(SamaError::OrderTooLarge),
        RingError::OutOfBand => error!(SamaError::PriceOutOfBand),
        RingError::BadPrice => error!(SamaError::BadPrices),
        RingError::Math => error!(SamaError::Math),
    }
}

fn is_token_program(k: &Pubkey) -> bool {
    *k == anchor_spl::token::ID || *k == spl_token_2022::ID
}

/// Settles 2 to 4 orders atomically. Order i buys what order i+1 sells (the last buys what the first sells), so the
/// transfers are exactly each leg's `give`, from its owner to the previous leg's owner. Everything is checked before
/// any token moves; one failure reverts the whole transaction.
pub fn settle_ring<'info>(ctx: Context<'_, '_, 'info, 'info, SettleRing<'info>>, reveals: Vec<LegReveal>) -> Result<()> {
    let n = reveals.len();
    require!((sama_core::MIN_RING..=sama_core::MAX_RING).contains(&n), SamaError::BadRing);
    require!(ctx.remaining_accounts.len() == n * PER_LEG, SamaError::BadAccounts);

    let cfg = &ctx.accounts.config;
    let batch = &ctx.accounts.batch;
    let snap = &ctx.accounts.snapshot;
    let clock = Clock::get()?;
    require!(!cfg.paused, SamaError::Paused);
    require!(matches!(batch.state, BatchState::Priced | BatchState::Settling), SamaError::BadBatchState);
    require!(snap.batch_no == batch.batch_no, SamaError::BadBatchState);
    require!(clock.unix_timestamp.saturating_sub(snap.posted_at) <= cfg.price_max_age_s, SamaError::PriceStale);

    let auth_key = ctx.accounts.auth.key();
    let mut orders: Vec<Account<Order>> = Vec::with_capacity(n);
    let mut legs: Vec<Leg> = Vec::with_capacity(n);
    let mut decimals: Vec<u8> = Vec::with_capacity(n);

    for (i, r) in reveals.iter().enumerate() {
        let acc = &ctx.remaining_accounts[i * PER_LEG..(i + 1) * PER_LEG];
        let order: Account<Order> = Account::try_from(&acc[0])?;
        let (expected, _) = Pubkey::find_program_address(&[ORDER_SEED, order.owner.as_ref(), order.nonce.to_le_bytes().as_ref()], ctx.program_id);
        require_keys_eq!(expected, order.key(), SamaError::BadOrder);
        require!(order.batch_no == batch.batch_no && order.status == OrderStatus::Open && clock.unix_timestamp < order.expires_at, SamaError::BadOrder);
        require!(!orders.iter().any(|o| o.key() == order.key()), SamaError::BadRing);

        // The sealed details must be exactly what the owner signed.
        let want = commitment(&order.owner.to_bytes(), order.nonce, &r.buy_mint.to_bytes(), r.min_receive, &r.salt);
        require!(want == order.commitment, SamaError::CommitmentMismatch);

        let asset: Account<Asset> = Account::try_from(&acc[1])?;
        let (asset_key, _) = Pubkey::find_program_address(&[ASSET_SEED, order.sell_mint.as_ref()], ctx.program_id);
        require_keys_eq!(asset.key(), asset_key, SamaError::AssetNotRegistered);
        require!(!asset.paused, SamaError::Paused);

        let mint: InterfaceAccount<Mint> = InterfaceAccount::try_from(&acc[2])?;
        require_keys_eq!(mint.key(), order.sell_mint, SamaError::BadTokenAccount);
        require!(mint.decimals == asset.decimals, SamaError::BadTokenAccount);
        let token_program = acc[5].key();
        require!(is_token_program(&token_program) && *acc[2].owner == token_program && *acc[3].owner == token_program && *acc[4].owner == token_program, SamaError::BadTokenAccount);

        let src: InterfaceAccount<TokenAccount> = InterfaceAccount::try_from(&acc[3])?;
        require!(src.owner == order.owner && src.mint == order.sell_mint && !src.is_frozen(), SamaError::BadTokenAccount);
        require!(Option::<Pubkey>::from(src.delegate) == Some(auth_key), SamaError::NotApproved);
        require!(src.delegated_amount >= r.give && src.amount >= r.give, SamaError::NotApproved);

        let sell_price = snap.price_of(&order.sell_mint).ok_or(SamaError::BadPrices)?;
        legs.push(Leg {
            owner: order.owner.to_bytes(),
            sell_mint: order.sell_mint.to_bytes(),
            buy_mint: r.buy_mint.to_bytes(),
            order_sell_amount: order.sell_amount,
            already_filled: order.filled_sell,
            give: r.give,
            min_receive: r.min_receive,
            sell_decimals: mint.decimals,
            sell_price_e8: sell_price,
            // Filled in below from the next leg, whose sell mint this leg buys.
            buy_decimals: 0,
            buy_price_e8: 0,
        });
        decimals.push(mint.decimals);
        orders.push(order);
    }

    // The buy side's decimals and price are the next leg's sell side: `check_ring` verifies the mints line up.
    for i in 0..n {
        let next = (i + 1) % n;
        legs[i].buy_decimals = decimals[next];
        legs[i].buy_price_e8 = snap.price_of(&orders[next].sell_mint).ok_or(SamaError::BadPrices)?;
    }

    let limits = Limits { guard_bps: if snap.market_open { cfg.guard_bps } else { cfg.guard_bps_closed }, max_order_usd_e8: cfg.max_order_usd_e8 };
    let receives = check_ring(&legs, &limits).map_err(ring_err)?;

    // Destination of leg i's tokens is leg (i-1)'s owner, who buys this leg's sell mint.
    for i in 0..n {
        let acc = &ctx.remaining_accounts[i * PER_LEG..(i + 1) * PER_LEG];
        let prev = &orders[(i + n - 1) % n];
        let dst: InterfaceAccount<TokenAccount> = InterfaceAccount::try_from(&acc[4])?;
        require!(dst.owner == prev.owner && dst.mint == orders[i].sell_mint && !dst.is_frozen(), SamaError::BadTokenAccount);
        require_keys_neq!(acc[3].key(), acc[4].key(), SamaError::BadTokenAccount);
    }

    let seeds: &[&[u8]] = &[AUTH_SEED, &[cfg.auth_bump]];
    for i in 0..n {
        let acc = &ctx.remaining_accounts[i * PER_LEG..(i + 1) * PER_LEG];
        transfer_checked(
            CpiContext::new_with_signer(acc[5].clone(), TransferChecked { from: acc[3].clone(), mint: acc[2].clone(), to: acc[4].clone(), authority: ctx.accounts.auth.to_account_info() }, &[seeds]),
            reveals[i].give,
            decimals[i],
        )?;
    }

    let mut keys = Vec::with_capacity(n);
    for (i, order) in orders.iter_mut().enumerate() {
        order.filled_sell = order.filled_sell.checked_add(reveals[i].give).ok_or(SamaError::Math)?;
        order.received_total = order.received_total.checked_add(receives[i]).ok_or(SamaError::Math)?;
        if order.filled_sell == order.sell_amount {
            order.status = OrderStatus::Filled;
        }
        order.exit(ctx.program_id)?;
        keys.push(order.key());
    }

    let b = &mut ctx.accounts.batch;
    b.state = BatchState::Settling;
    let ring_index = b.ring_count;
    b.ring_count = b.ring_count.checked_add(1).ok_or(SamaError::Math)?;
    emit_cpi!(RingSettled { batch_no: b.batch_no, ring_index, orders: keys, gives: reveals.iter().map(|r| r.give).collect(), receives });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct MarkRouted<'info> {
    pub matcher: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump, has_one = matcher @ SamaError::Unauthorized)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [BATCH_SEED, batch.batch_no.to_le_bytes().as_ref()], bump = batch.bump)]
    pub batch: Account<'info, Batch>,
    #[account(mut, constraint = order.batch_no == batch.batch_no @ SamaError::BadOrder)]
    pub order: Account<'info, Order>,
}

/// Records what the matcher sold and received for an order's leftover outside the rings (a Jupiter swap), and checks the
/// proportional minimum the owner set. **The program cannot see that swap**: `received` is the matcher's claim until
/// `route_remainder` (a CPI route, P2) exists, so this is bookkeeping and a floor on what may be recorded, not proof.
pub fn mark_routed(ctx: Context<MarkRouted>, buy_mint: Pubkey, min_receive: u64, salt: [u8; 32], sold: u64, received: u64) -> Result<()> {
    require!(!ctx.accounts.config.paused, SamaError::Paused);
    let b = &mut ctx.accounts.batch;
    require!(matches!(b.state, BatchState::Priced | BatchState::Settling), SamaError::BadBatchState);
    let o = &mut ctx.accounts.order;
    require!(o.status == OrderStatus::Open && sold > 0, SamaError::BadOrder);
    let want = commitment(&o.owner.to_bytes(), o.nonce, &buy_mint.to_bytes(), min_receive, &salt);
    require!(want == o.commitment, SamaError::CommitmentMismatch);
    let filled = o.filled_sell.checked_add(sold).ok_or(SamaError::Math)?;
    require!(filled <= o.sell_amount, SamaError::Overfill);
    let floor = required_receive(min_receive, sold, o.sell_amount).map_err(ring_err)?;
    require!(received >= floor, SamaError::BelowMinimum);
    o.filled_sell = filled;
    o.received_total = o.received_total.checked_add(received).ok_or(SamaError::Math)?;
    if o.filled_sell == o.sell_amount {
        o.status = OrderStatus::Filled;
    }
    b.state = BatchState::Settling;
    emit_cpi!(OrderRouted { order: o.key(), batch_no: b.batch_no, sold, received });
    Ok(())
}
