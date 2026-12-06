use crate::errors::SamaError;
use crate::state::*;
use anchor_lang::prelude::*;
use anchor_spl::token_2022::spl_token_2022::{
    self,
    extension::{BaseStateWithExtensions, ExtensionType, StateWithExtensions},
    state::Mint as RawMint,
};
use anchor_spl::token_interface::Mint;

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct ConfigParams {
    pub keeper: Pubkey,
    pub matcher: Pubkey,
    pub batch_duration_s: i64,
    pub price_max_age_s: i64,
    pub max_expiry_s: i64,
    pub guard_bps: u16,
    pub guard_bps_closed: u16,
    pub max_order_usd_e8: u64,
}

impl ConfigParams {
    fn check(&self) -> Result<()> {
        // Guard bands are a share of 10_000 bps; a band of 100% would let any price through.
        require!(self.batch_duration_s > 0 && self.price_max_age_s > 0 && self.max_expiry_s >= self.batch_duration_s, SamaError::BadExpiry);
        require!(self.guard_bps <= 1_000 && self.guard_bps_closed <= 2_000 && self.max_order_usd_e8 > 0, SamaError::PriceOutOfBand);
        Ok(())
    }
}

#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    #[account(init, payer = admin, space = 8 + Config::INIT_SPACE, seeds = [CONFIG_SEED], bump)]
    pub config: Account<'info, Config>,
    /// CHECK: the delegate PDA. It holds no data and never signs except inside `settle_ring`.
    #[account(seeds = [AUTH_SEED], bump)]
    pub auth: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

pub fn initialize(ctx: Context<Initialize>, p: ConfigParams) -> Result<()> {
    p.check()?;
    let c = &mut ctx.accounts.config;
    c.admin = ctx.accounts.admin.key();
    c.keeper = p.keeper;
    c.matcher = p.matcher;
    c.paused = false;
    c.next_batch_no = 1;
    c.last_closes_at = 0;
    c.batch_duration_s = p.batch_duration_s;
    c.price_max_age_s = p.price_max_age_s;
    c.max_expiry_s = p.max_expiry_s;
    c.guard_bps = p.guard_bps;
    c.guard_bps_closed = p.guard_bps_closed;
    c.max_order_usd_e8 = p.max_order_usd_e8;
    c.bump = ctx.bumps.config;
    c.auth_bump = ctx.bumps.auth;
    Ok(())
}

#[derive(Accounts)]
pub struct AdminOnly<'info> {
    pub admin: Signer<'info>,
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump, has_one = admin @ SamaError::Unauthorized)]
    pub config: Account<'info, Config>,
}

pub fn update_config(ctx: Context<AdminOnly>, p: ConfigParams) -> Result<()> {
    p.check()?;
    let c = &mut ctx.accounts.config;
    c.keeper = p.keeper;
    c.matcher = p.matcher;
    c.batch_duration_s = p.batch_duration_s;
    c.price_max_age_s = p.price_max_age_s;
    c.max_expiry_s = p.max_expiry_s;
    c.guard_bps = p.guard_bps;
    c.guard_bps_closed = p.guard_bps_closed;
    c.max_order_usd_e8 = p.max_order_usd_e8;
    Ok(())
}

/// Global pause. New orders and new settlements stop; cancelling, expiring and revoking never do (FR-C9).
pub fn set_pause(ctx: Context<AdminOnly>, paused: bool) -> Result<()> {
    ctx.accounts.config.paused = paused;
    Ok(())
}

#[derive(Accounts)]
pub struct RegisterAsset<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump, has_one = admin @ SamaError::Unauthorized)]
    pub config: Account<'info, Config>,
    pub mint: InterfaceAccount<'info, Mint>,
    #[account(init, payer = admin, space = 8 + Asset::INIT_SPACE, seeds = [ASSET_SEED, mint.key().as_ref()], bump)]
    pub asset: Account<'info, Asset>,
    pub system_program: Program<'info, System>,
}

/// Token-2022 mints may carry extensions that move or freeze tokens behind the program's back. Only a short list of
/// inert, display-only extensions is accepted; everything else (transfer hook, transfer fee, permanent delegate,
/// pausable, scaled UI amount...) is refused until it has been verified on a clone [CEK].
fn check_mint_extensions(mint: &AccountInfo) -> Result<()> {
    if *mint.owner != spl_token_2022::ID {
        return Ok(());
    }
    let data = mint.try_borrow_data()?;
    let state = StateWithExtensions::<RawMint>::unpack(&data).map_err(|_| error!(SamaError::UnsupportedMint))?;
    let kinds = state.get_extension_types().map_err(|_| error!(SamaError::UnsupportedMint))?;
    for k in kinds {
        let inert = matches!(k, ExtensionType::MetadataPointer | ExtensionType::TokenMetadata | ExtensionType::GroupPointer | ExtensionType::GroupMemberPointer | ExtensionType::TokenGroup | ExtensionType::TokenGroupMember);
        require!(inert, SamaError::UnsupportedMint);
    }
    Ok(())
}

pub fn register_asset(ctx: Context<RegisterAsset>) -> Result<()> {
    check_mint_extensions(&ctx.accounts.mint.to_account_info())?;
    let a = &mut ctx.accounts.asset;
    a.mint = ctx.accounts.mint.key();
    a.decimals = ctx.accounts.mint.decimals;
    a.token_program = *ctx.accounts.mint.to_account_info().owner;
    a.paused = false;
    a.bump = ctx.bumps.asset;
    Ok(())
}

#[derive(Accounts)]
pub struct SetAssetPaused<'info> {
    pub admin: Signer<'info>,
    #[account(seeds = [CONFIG_SEED], bump = config.bump, has_one = admin @ SamaError::Unauthorized)]
    pub config: Account<'info, Config>,
    #[account(mut, seeds = [ASSET_SEED, asset.mint.as_ref()], bump = asset.bump)]
    pub asset: Account<'info, Asset>,
}

pub fn set_asset_paused(ctx: Context<SetAssetPaused>, paused: bool) -> Result<()> {
    ctx.accounts.asset.paused = paused;
    Ok(())
}
