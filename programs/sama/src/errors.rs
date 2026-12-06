use anchor_lang::prelude::*;

/// The first nine keep the codes of the draft IDL (6000-6008) so the SDK's error table stays valid.
#[error_code]
pub enum SamaError {
    #[msg("Batch is not open")]
    BatchNotOpen,
    #[msg("Reference price is too old")]
    PriceStale,
    #[msg("Price moved outside the allowed band")]
    PriceOutOfBand,
    #[msg("Sealed details do not match the commitment")]
    CommitmentMismatch,
    #[msg("Fill is below the minimum the order set")]
    BelowMinimum,
    #[msg("Order is above the per-order value limit")]
    OrderTooLarge,
    #[msg("Protocol or asset is paused")]
    Paused,
    #[msg("Ring shape is invalid")]
    BadRing,
    #[msg("Order is filled beyond its amount")]
    Overfill,
    #[msg("Only the configured authority can do this")]
    Unauthorized,
    #[msg("Batch is in the wrong state for this step")]
    BadBatchState,
    #[msg("Batch is not yet allowed to close")]
    TooEarly,
    #[msg("A new batch cannot open yet")]
    BatchOverlap,
    #[msg("Asset is not registered")]
    AssetNotRegistered,
    #[msg("Mint has an extension SAMA does not support")]
    UnsupportedMint,
    #[msg("Token account is not approved for the SAMA authority, or the approval is too small")]
    NotApproved,
    #[msg("Token account does not match the order")]
    BadTokenAccount,
    #[msg("Expiry is missing, in the past, or too far away")]
    BadExpiry,
    #[msg("Amount must be above zero")]
    ZeroAmount,
    #[msg("Order does not belong to this batch or is not open")]
    BadOrder,
    #[msg("Order cannot be closed yet")]
    NotClosable,
    #[msg("Too many price entries, a zero price, or a repeated mint")]
    BadPrices,
    #[msg("Wrong number of accounts for this ring")]
    BadAccounts,
    #[msg("Arithmetic overflow")]
    Math,
}
