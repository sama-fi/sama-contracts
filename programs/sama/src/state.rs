use anchor_lang::prelude::*;

pub const CONFIG_SEED: &[u8] = b"config";
pub const AUTH_SEED: &[u8] = b"auth";
pub const ASSET_SEED: &[u8] = b"asset";
pub const BATCH_SEED: &[u8] = b"batch";
pub const ORDER_SEED: &[u8] = b"order";
pub const USER_SEED: &[u8] = b"user";
pub const PRICE_SEED: &[u8] = b"price";

pub const MAX_PRICES: usize = 16;

#[account]
#[derive(InitSpace)]
pub struct Config {
    pub admin: Pubkey,
    /// Opens, seals, prices and rejects batches.
    pub keeper: Pubkey,
    /// Settles rings and records routed remainders. Kept separate from the keeper so one leaked key is not enough.
    pub matcher: Pubkey,
    pub paused: bool,
    pub next_batch_no: u64,
    pub last_closes_at: i64,
    pub batch_duration_s: i64,
    pub price_max_age_s: i64,
    pub max_expiry_s: i64,
    pub guard_bps: u16,
    pub guard_bps_closed: u16,
    pub max_order_usd_e8: u64,
    pub bump: u8,
    pub auth_bump: u8,
}

#[account]
#[derive(InitSpace)]
pub struct Asset {
    pub mint: Pubkey,
    pub decimals: u8,
    pub token_program: Pubkey,
    pub paused: bool,
    pub bump: u8,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub enum BatchState {
    Open,
    Sealed,
    Priced,
    Rejected,
    Settling,
    Settled,
}

#[account]
#[derive(InitSpace)]
pub struct Batch {
    pub batch_no: u64,
    pub state: BatchState,
    pub opens_at: i64,
    pub closes_at: i64,
    pub order_count: u32,
    pub ring_count: u32,
    pub bump: u8,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, InitSpace)]
pub struct PriceEntry {
    pub mint: Pubkey,
    /// USD per whole token, 8 decimals.
    pub price_e8: u64,
}

#[account]
#[derive(InitSpace)]
pub struct PriceSnapshot {
    pub batch_no: u64,
    pub posted_at: i64,
    pub market_open: bool,
    pub count: u8,
    pub entries: [PriceEntry; MAX_PRICES],
    pub bump: u8,
}

impl PriceSnapshot {
    pub fn price_of(&self, mint: &Pubkey) -> Option<u64> {
        self.entries.iter().take(self.count as usize).find(|e| &e.mint == mint).map(|e| e.price_e8)
    }
}

#[account]
#[derive(InitSpace)]
pub struct UserState {
    pub owner: Pubkey,
    pub orders_placed: u64,
    pub last_order_at: i64,
    pub bump: u8,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub enum OrderStatus {
    Open,
    /// Fully sold. The account stays until its owner closes it.
    Filled,
}

#[account]
#[derive(InitSpace)]
pub struct Order {
    pub owner: Pubkey,
    pub batch_no: u64,
    pub nonce: u64,
    pub sell_mint: Pubkey,
    pub sell_amount: u64,
    pub filled_sell: u64,
    pub received_total: u64,
    /// `sha256(owner || nonce_le || buy_mint || min_receive_le || salt)`; the details stay off chain until settlement.
    pub commitment: [u8; 32],
    pub created_at: i64,
    pub expires_at: i64,
    pub status: OrderStatus,
    pub bump: u8,
}
