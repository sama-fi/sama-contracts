use crate::errors::SamaError;
use crate::state::*;
use anchor_lang::prelude::*;
use anchor_spl::token_2022::spl_token_2022::{
    self,
    extension::{
        default_account_state::DefaultAccountState, pausable::PausableConfig, transfer_hook::TransferHook, BaseStateWithExtensions, ExtensionType, StateWithExtensions,
    },
    state::{AccountState, Mint as RawMint},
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

/// How a Token-2022 extension is treated at `register_asset`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExtPolicy {
    /// Display only; cannot move, freeze or re-price tokens.
    Inert,
    /// Issuer-controlled but compatible with a plain `transfer_checked` (a pause or a seizure makes a settle fail
    /// atomically; it cannot make one succeed wrongly). Accepted so that the real xStocks and Ondo mints can be
    /// registered. The issuer's powers stay a user-facing risk and must be disclosed (PRD 14).
    IssuerControlled,
    /// Accepted only after an extra check on the extension's state (see `check_mint_extensions`).
    Conditional,
    /// Refused: it changes the amount a transfer moves or needs accounts the program does not pass.
    Refused,
}

pub fn ext_policy(k: ExtensionType) -> ExtPolicy {
    use ExtensionType::*;
    match k {
        MetadataPointer | TokenMetadata | GroupPointer | GroupMemberPointer | TokenGroup | TokenGroupMember => ExtPolicy::Inert,
        // Confidential balances do not block public transfers; scaled UI changes only the displayed amount, so the
        // keeper must post prices per RAW token (price x multiplier) for these mints.
        ScaledUiAmount | PermanentDelegate | ConfidentialTransferMint => ExtPolicy::IssuerControlled,
        Pausable | TransferHook | DefaultAccountState => ExtPolicy::Conditional,
        _ => ExtPolicy::Refused,
    }
}

/// Token-2022 mints may carry extensions that move or freeze tokens behind the program's back. Inert ones and
/// issuer-controlled ones that leave `transfer_checked` intact are accepted; conditional ones need a clean state
/// now (not paused, no active transfer hook program, new accounts not frozen); the rest (transfer fee, mint close,
/// non-transferable, confidential fees...) are refused until verified on a clone [CEK].
fn check_mint_extensions(mint: &AccountInfo) -> Result<()> {
    if *mint.owner != spl_token_2022::ID {
        return Ok(());
    }
    let data = mint.try_borrow_data()?;
    let state = StateWithExtensions::<RawMint>::unpack(&data).map_err(|_| error!(SamaError::UnsupportedMint))?;
    let kinds = state.get_extension_types().map_err(|_| error!(SamaError::UnsupportedMint))?;
    for k in kinds {
        match ext_policy(k) {
            ExtPolicy::Inert | ExtPolicy::IssuerControlled => {}
            ExtPolicy::Refused => return err!(SamaError::UnsupportedMint),
            ExtPolicy::Conditional => match k {
                ExtensionType::Pausable => {
                    let c = state.get_extension::<PausableConfig>().map_err(|_| error!(SamaError::UnsupportedMint))?;
                    require!(!bool::from(c.paused), SamaError::UnsupportedMint);
                }
                ExtensionType::TransferHook => {
                    let h = state.get_extension::<TransferHook>().map_err(|_| error!(SamaError::UnsupportedMint))?;
                    require!(Option::<Pubkey>::from(h.program_id).is_none(), SamaError::UnsupportedMint);
                }
                ExtensionType::DefaultAccountState => {
                    let d = state.get_extension::<DefaultAccountState>().map_err(|_| error!(SamaError::UnsupportedMint))?;
                    require!(d.state == AccountState::Initialized as u8, SamaError::UnsupportedMint);
                }
                _ => return err!(SamaError::UnsupportedMint),
            },
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use ExtensionType::*;

    #[test]
    fn the_real_xstocks_and_ondo_extension_sets_are_accepted_or_conditional() {
        for k in [MetadataPointer, TokenMetadata, ScaledUiAmount, PermanentDelegate, ConfidentialTransferMint] {
            assert!(matches!(ext_policy(k), ExtPolicy::Inert | ExtPolicy::IssuerControlled), "{k:?}");
        }
        for k in [Pausable, TransferHook, DefaultAccountState] {
            assert_eq!(ext_policy(k), ExtPolicy::Conditional, "{k:?}");
        }
    }

    #[test]
    fn extensions_that_change_the_moved_amount_stay_refused() {
        for k in [TransferFeeConfig, NonTransferable, MintCloseAuthority, InterestBearingConfig, ConfidentialTransferFeeConfig] {
            assert_eq!(ext_policy(k), ExtPolicy::Refused, "{k:?}");
        }
    }
}
