use anchor_lang::prelude::*;

#[event]
pub struct BatchOpened {
    pub batch_no: u64,
    pub opens_at: i64,
    pub closes_at: i64,
}
#[event]
pub struct BatchSealed {
    pub batch_no: u64,
    pub order_count: u32,
}
#[event]
pub struct BatchPriced {
    pub batch_no: u64,
    pub posted_at: i64,
    pub market_open: bool,
}
#[event]
pub struct BatchRejected {
    pub batch_no: u64,
    pub reason: u8,
}
#[event]
pub struct BatchSettled {
    pub batch_no: u64,
    pub rings: u32,
}
#[event]
pub struct OrderPlaced {
    pub order: Pubkey,
    pub owner: Pubkey,
    pub batch_no: u64,
    pub sell_mint: Pubkey,
    pub sell_amount: u64,
    pub commitment: [u8; 32],
    pub expires_at: i64,
}
#[event]
pub struct OrderCancelled {
    pub order: Pubkey,
    pub owner: Pubkey,
    pub batch_no: u64,
    /// 0 cancelled by owner, 1 expired, 2 batch rejected or settled.
    pub reason: u8,
}
#[event]
pub struct RingSettled {
    pub batch_no: u64,
    pub ring_index: u32,
    pub orders: Vec<Pubkey>,
    pub gives: Vec<u64>,
    pub receives: Vec<u64>,
}
#[event]
pub struct OrderRouted {
    pub order: Pubkey,
    pub batch_no: u64,
    pub sold: u64,
    pub received: u64,
}
