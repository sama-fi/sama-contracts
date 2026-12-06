//! The arithmetic of SAMA, with no Solana types so it runs and is tested on any machine. The program calls these
//! functions; the Rust backend depends on this crate for the same commitment and ring checks, so the two can never
//! disagree about them (PRD section 9).
//!
//! Ring convention (PRD section 8): leg `i` buys what leg `i + 1` sells, and the last leg buys what the first sells.
//! Leg `i` therefore receives exactly `give` of leg `i + 1`: tokens are conserved by construction, and the checks
//! below only have to decide whether each person got a fair, allowed deal.

use sha2::{Digest, Sha256};

pub type Key = [u8; 32];

pub const MIN_RING: usize = 2;
pub const MAX_RING: usize = 4;
pub const BPS: u128 = 10_000;

/// `sha256(owner || nonce_le(u64) || buy_mint || min_receive_le(u64) || salt[32])`.
/// Pinned by `tests/vectors.json`, which `sdk-sama` and the backend also read.
pub fn commitment(owner: &Key, nonce: u64, buy_mint: &Key, min_receive: u64, salt: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(owner);
    h.update(nonce.to_le_bytes());
    h.update(buy_mint);
    h.update(min_receive.to_le_bytes());
    h.update(salt);
    h.finalize().into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingError {
    /// Wrong length, a leg that does not feed the next one, a repeated mint, or a zero fill.
    BadRing,
    /// `already_filled + give` passes the order's `sell_amount`.
    Overfill,
    /// A leg would receive less than its (proportional) minimum.
    BelowMinimum,
    /// One leg's value passes `max_order_usd_e8`.
    OrderTooLarge,
    /// A leg's received value is outside the guard band around what it gave.
    OutOfBand,
    /// A zero price.
    BadPrice,
    /// An intermediate value did not fit. Treated as a failure, never wrapped.
    Math,
}

#[derive(Clone, Copy, Debug)]
pub struct Leg {
    pub owner: Key,
    pub sell_mint: Key,
    pub buy_mint: Key,
    /// The order's full `sell_amount`.
    pub order_sell_amount: u64,
    pub already_filled: u64,
    /// What this leg sells in this ring.
    pub give: u64,
    /// The order's `min_receive` for a full fill (revealed, and already checked against the commitment).
    pub min_receive: u64,
    pub sell_decimals: u8,
    pub sell_price_e8: u64,
    pub buy_decimals: u8,
    pub buy_price_e8: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Allowed distance between value given and value received, in basis points of the value given.
    pub guard_bps: u16,
    pub max_order_usd_e8: u64,
}

/// `amount * price_e8 / 10^decimals`, in USD with 8 decimals, rounded down.
pub fn value_e8(amount: u64, decimals: u8, price_e8: u64) -> Result<u128, RingError> {
    let scale = 10u128.checked_pow(decimals as u32).ok_or(RingError::Math)?;
    (amount as u128).checked_mul(price_e8 as u128).map(|v| v / scale).ok_or(RingError::Math)
}

/// The smallest amount a leg may receive for selling `give` of an order that sells `sell_amount` and wants at least
/// `min_receive` in total. Rounded **up**: a partial fill can never get less per unit than the order asked for.
pub fn required_receive(min_receive: u64, give: u64, sell_amount: u64) -> Result<u64, RingError> {
    if sell_amount == 0 {
        return Err(RingError::BadRing);
    }
    let num = (min_receive as u128).checked_mul(give as u128).ok_or(RingError::Math)?;
    let q = num.div_ceil(sell_amount as u128);
    u64::try_from(q).map_err(|_| RingError::Math)
}

/// Checks one ring and returns what each leg receives (`out[i]` is `legs[i]`'s receive).
pub fn check_ring(legs: &[Leg], limits: &Limits) -> Result<Vec<u64>, RingError> {
    let n = legs.len();
    if !(MIN_RING..=MAX_RING).contains(&n) {
        return Err(RingError::BadRing);
    }
    for (i, leg) in legs.iter().enumerate() {
        let next = &legs[(i + 1) % n];
        if leg.sell_mint == leg.buy_mint || leg.buy_mint != next.sell_mint || leg.give == 0 {
            return Err(RingError::BadRing);
        }
        // A mint may appear once as a sell side, or the ring would be two rings glued together.
        if legs[..i].iter().any(|o| o.sell_mint == leg.sell_mint) {
            return Err(RingError::BadRing);
        }
        if leg.sell_price_e8 == 0 || leg.buy_price_e8 == 0 {
            return Err(RingError::BadPrice);
        }
    }

    let mut out = Vec::with_capacity(n);
    for (i, leg) in legs.iter().enumerate() {
        let filled = leg.already_filled.checked_add(leg.give).ok_or(RingError::Math)?;
        if filled > leg.order_sell_amount {
            return Err(RingError::Overfill);
        }
        let receive = legs[(i + 1) % n].give;
        if receive < required_receive(leg.min_receive, leg.give, leg.order_sell_amount)? {
            return Err(RingError::BelowMinimum);
        }

        let given = value_e8(leg.give, leg.sell_decimals, leg.sell_price_e8)?;
        if given > limits.max_order_usd_e8 as u128 {
            return Err(RingError::OrderTooLarge);
        }
        let got = value_e8(receive, leg.buy_decimals, leg.buy_price_e8)?;
        let gap = given.abs_diff(got);
        if gap.checked_mul(BPS).ok_or(RingError::Math)? > given.checked_mul(limits.guard_bps as u128).ok_or(RingError::Math)? {
            return Err(RingError::OutOfBand);
        }
        out.push(receive);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(b: u8) -> Key {
        [b; 32]
    }

    const LIMITS: Limits = Limits { guard_bps: 50, max_order_usd_e8: 1_000_000_00000000 };

    /// A sells 1 unit of mint 1 ($200) for mint 2 ($100): two of mint 2.
    fn pair() -> [Leg; 2] {
        let a = Leg { owner: k(10), sell_mint: k(1), buy_mint: k(2), order_sell_amount: 1_000_000, already_filled: 0, give: 1_000_000, min_receive: 1_990_000, sell_decimals: 6, sell_price_e8: 200_00000000, buy_decimals: 6, buy_price_e8: 100_00000000 };
        let b = Leg { owner: k(11), sell_mint: k(2), buy_mint: k(1), order_sell_amount: 2_000_000, already_filled: 0, give: 2_000_000, min_receive: 990_000, sell_decimals: 6, sell_price_e8: 100_00000000, buy_decimals: 6, buy_price_e8: 200_00000000 };
        [a, b]
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    fn b58(s: &str) -> [u8; 32] {
        const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
        let mut bytes = vec![0u8; 0];
        for c in s.bytes() {
            let mut carry = ALPHABET.iter().position(|&a| a == c).unwrap();
            for b in bytes.iter_mut() {
                carry += *b as usize * 58;
                *b = (carry & 0xff) as u8;
                carry >>= 8;
            }
            while carry > 0 {
                bytes.push((carry & 0xff) as u8);
                carry >>= 8;
            }
        }
        for c in s.bytes() {
            if c == b'1' { bytes.push(0) } else { break }
        }
        bytes.reverse();
        bytes.try_into().unwrap()
    }

    #[test]
    fn commitment_matches_the_shared_vectors() {
        let v: serde_json::Value = serde_json::from_str(include_str!("../../../tests/vectors.json")).unwrap();
        let list = v["commitment"].as_array().unwrap();
        assert!(list.len() >= 4);
        for c in list {
            let owner = b58(c["owner"].as_str().unwrap());
            let buy = b58(c["buy_mint"].as_str().unwrap());
            let nonce: u64 = c["nonce"].as_str().unwrap().parse().unwrap();
            let min: u64 = c["min_receive"].as_str().unwrap().parse().unwrap();
            let salt: [u8; 32] = hex(c["salt_hex"].as_str().unwrap()).try_into().unwrap();
            let want = hex(c["commitment_hex"].as_str().unwrap());
            assert_eq!(commitment(&owner, nonce, &buy, min, &salt).to_vec(), want, "{}", c["name"]);
        }
    }

    #[test]
    fn a_fair_pair_passes_and_conserves_tokens() {
        let legs = pair();
        let out = check_ring(&legs, &LIMITS).unwrap();
        assert_eq!(out, vec![2_000_000, 1_000_000]);
        assert_eq!(out[0], legs[1].give);
        assert_eq!(out[1], legs[0].give);
    }

    #[test]
    fn a_three_leg_ring_passes() {
        let mk = |o, s, b, give, min, sp, bp| Leg { owner: k(o), sell_mint: k(s), buy_mint: k(b), order_sell_amount: give, already_filled: 0, give, min_receive: min, sell_decimals: 6, sell_price_e8: sp, buy_decimals: 6, buy_price_e8: bp };
        // 1 -> 2 -> 3 -> 1 with every token worth $100, one unit each.
        let p = 100_00000000;
        let legs = [mk(10, 1, 2, 1_000_000, 1_000_000, p, p), mk(11, 2, 3, 1_000_000, 1_000_000, p, p), mk(12, 3, 1, 1_000_000, 1_000_000, p, p)];
        assert_eq!(check_ring(&legs, &LIMITS).unwrap(), vec![1_000_000; 3]);
    }

    #[test]
    fn shape_errors() {
        let ok = pair();
        assert_eq!(check_ring(&ok[..1], &LIMITS), Err(RingError::BadRing));
        let mut a = ok;
        a[1].sell_mint = k(9); // leg 0 buys mint 2, but leg 1 now sells mint 9
        assert_eq!(check_ring(&a, &LIMITS), Err(RingError::BadRing));
        let mut a = ok;
        a[0].buy_mint = k(1);
        assert_eq!(check_ring(&a, &LIMITS), Err(RingError::BadRing));
        let mut a = ok;
        a[0].give = 0;
        assert_eq!(check_ring(&a, &LIMITS), Err(RingError::BadRing));
        let five: Vec<Leg> = (0..5).map(|_| ok[0]).collect();
        assert_eq!(check_ring(&five, &LIMITS), Err(RingError::BadRing));
    }

    #[test]
    fn a_leg_below_its_minimum_fails() {
        let mut legs = pair();
        legs[0].min_receive = 2_000_001; // wants one atom more than the counterparty gives
        assert_eq!(check_ring(&legs, &LIMITS), Err(RingError::BelowMinimum));
    }

    #[test]
    fn partial_fills_round_the_minimum_up() {
        // Order sells 3, wants at least 10. Selling 1 must return at least ceil(10/3) = 4, not 3.
        assert_eq!(required_receive(10, 1, 3), Ok(4));
        assert_eq!(required_receive(10, 3, 3), Ok(10));
        assert_eq!(required_receive(0, 1, 3), Ok(0));
        assert_eq!(required_receive(1, 1, 0), Err(RingError::BadRing));
        assert_eq!(required_receive(u64::MAX, u64::MAX, 1), Err(RingError::Math));
    }

    #[test]
    fn overfill_is_refused_even_at_the_boundary() {
        let mut legs = pair();
        legs[0].already_filled = 1;
        assert_eq!(check_ring(&legs, &LIMITS), Err(RingError::Overfill));
        legs[0].already_filled = u64::MAX;
        assert_eq!(check_ring(&legs, &LIMITS), Err(RingError::Math));
        let mut legs = pair();
        legs[0].order_sell_amount = 1_000_000;
        legs[0].already_filled = 0;
        assert!(check_ring(&legs, &LIMITS).is_ok());
    }

    #[test]
    fn the_guard_band_catches_a_mispriced_ring() {
        // Leg 1 hands over 2.0 of mint 2 ($200) and leg 0 hands over 1.0 of mint 1 ($200): fair.
        // Mint 1 at $199.50: leg 0 gives $199.50 and gets $200, a 0.25% gap, inside the 0.5% band.
        let mut legs = pair();
        legs[0].sell_price_e8 = 199_50000000;
        legs[1].buy_price_e8 = 199_50000000;
        assert!(check_ring(&legs, &LIMITS).is_ok(), "0.25% is inside the band");
        legs[0].sell_price_e8 = 190_00000000;
        legs[1].buy_price_e8 = 190_00000000;
        assert_eq!(check_ring(&legs, &LIMITS), Err(RingError::OutOfBand));
    }

    #[test]
    fn limits_and_prices() {
        let legs = pair();
        let small = Limits { guard_bps: 50, max_order_usd_e8: 100_00000000 };
        assert_eq!(check_ring(&legs, &small), Err(RingError::OrderTooLarge));
        let mut z = legs;
        z[0].buy_price_e8 = 0;
        assert_eq!(check_ring(&z, &LIMITS), Err(RingError::BadPrice));
    }

    #[test]
    fn value_does_not_overflow_silently() {
        assert_eq!(value_e8(1_000_000, 6, 100_00000000), Ok(100_00000000));
        assert!(value_e8(u64::MAX, 0, u64::MAX).is_ok()); // fits in u128
        assert_eq!(value_e8(1, 40, 1), Err(RingError::Math)); // 10^40 does not fit
    }

    /// Whatever the inputs, a ring that passes always satisfies the minimum in cross-multiplied form and conserves tokens.
    #[test]
    fn accepted_rings_always_respect_every_minimum() {
        let mut s: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut accepted = 0;
        for _ in 0..20_000 {
            let n = 2 + (next() % 3) as usize;
            let prices: Vec<u64> = (0..n).map(|_| 1_00000000 + next() % 500_00000000).collect();
            let gives: Vec<u64> = (0..n).map(|_| 1 + next() % 5_000_000).collect();
            let legs: Vec<Leg> = (0..n)
                .map(|i| {
                    let sell = gives[i] + next() % 3;
                    Leg {
                        owner: k(i as u8),
                        sell_mint: k(i as u8 + 1),
                        buy_mint: k(((i + 1) % n) as u8 + 1),
                        order_sell_amount: sell,
                        already_filled: 0,
                        give: gives[i],
                        min_receive: next() % (gives[(i + 1) % n] + 2),
                        sell_decimals: 6,
                        sell_price_e8: prices[i],
                        buy_decimals: 6,
                        buy_price_e8: prices[(i + 1) % n],
                    }
                })
                .collect();
            let loose = Limits { guard_bps: 10_000, max_order_usd_e8: u64::MAX };
            if let Ok(out) = check_ring(&legs, &loose) {
                accepted += 1;
                for i in 0..n {
                    assert_eq!(out[i], gives[(i + 1) % n]);
                    assert!(out[i] as u128 * legs[i].order_sell_amount as u128 >= legs[i].min_receive as u128 * legs[i].give as u128);
                    assert!(legs[i].give <= legs[i].order_sell_amount);
                }
            }
        }
        assert!(accepted > 100, "the generator should accept some rings, got {accepted}");
    }
}
