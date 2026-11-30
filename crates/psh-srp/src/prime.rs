//! Safe primes for an instance's own SRP group.
//!
//! Clients accept a modulus `N` only if it has the group size, `N ≡ 3 (mod 8)`
//! (so 2 generates the whole group) and `2^((N-1)/2) ≡ -1 (mod N)`
//! (`proton-sdk/src/crypto/srp.rs`, `check_params`). A safe prime
//! `N = 2q + 1` with `q ≡ 1 (mod 4)` meets all three.
//!
//! The search runs on every core: each thread starts from a random `q`, steps
//! by 4 while sieving `q` and `N` against small primes, and runs Fermat then
//! Miller–Rabin tests on the survivors. For 2048 bits it takes from a few
//! seconds to a few minutes; it runs once per instance.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use num_bigint::BigUint;
use num_traits::{One, ToPrimitive, Zero};

use crate::SrpError;

/// Miller–Rabin rounds per number. With random bases the chance that a
/// composite passes is below 4^-40.
const ROUNDS: usize = 40;

/// Steps from one random start before drawing a new one.
const WINDOW: u32 = 1 << 16;

/// A safe prime `N` of exactly `bits` bits with `N ≡ 3 (mod 8)`.
pub fn generate_safe_prime(bits: usize) -> Result<BigUint, SrpError> {
    if bits < 16 {
        return Err(SrpError::Modulus("a safe prime needs at least 16 bits"));
    }
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let done = Arc::new(AtomicBool::new(false));
    let (found, receive) = mpsc::channel();
    let small = Arc::new(small_primes(bits));
    for _ in 0..threads {
        let done = done.clone();
        let found = found.clone();
        let small = small.clone();
        std::thread::spawn(move || {
            let result = search(bits, &small, &done);
            done.store(true, Ordering::Relaxed);
            // The receiver keeps only the first answer.
            let _ = found.send(result);
        });
    }
    drop(found);
    receive
        .recv()
        .map_err(|_| SrpError::Modulus("the prime search stopped"))?
}

fn search(bits: usize, small: &[u32], done: &AtomicBool) -> Result<BigUint, SrpError> {
    while !done.load(Ordering::Relaxed) {
        // q has bits - 1 bits, its top bit set, and q ≡ 1 (mod 4), so
        // N = 2q + 1 has exactly `bits` bits and N ≡ 3 (mod 8).
        let mut q = random_below_bits(bits - 1)?;
        q.set_bit((bits - 2) as u64, true);
        q.set_bit(1, false);
        q.set_bit(0, true);
        let mut residues: Vec<u32> = small
            .iter()
            .map(|&p| (&q % p).to_u32().unwrap_or(0))
            .collect();
        for step in 0..WINDOW {
            if step % 256 == 0 && done.load(Ordering::Relaxed) {
                break;
            }
            let survives = small.iter().zip(&residues).all(|(&p, &r)| {
                // q ≢ 0 and N = 2q + 1 ≢ 0 (mod p).
                r != 0 && !(2 * r as u64 + 1).is_multiple_of(p as u64)
            });
            if survives {
                let candidate = &q + BigUint::from(4 * step);
                if candidate.bits() as usize != bits - 1 {
                    break;
                }
                let n = (&candidate << 1u32) + 1u32;
                if fermat(&candidate)
                    && fermat(&n)
                    && miller_rabin(&candidate, ROUNDS)?
                    && miller_rabin(&n, ROUNDS)?
                {
                    return Ok(n);
                }
            }
            for (r, &p) in residues.iter_mut().zip(small) {
                *r = (*r + 4) % p;
            }
        }
    }
    Err(SrpError::Modulus("another thread found the prime"))
}

/// Odd primes below a bound that grows with the size, for the sieve.
/// Never larger than the numbers sieved, so a small prime is not ruled out
/// as its own factor.
fn small_primes(bits: usize) -> Vec<u32> {
    let limit: usize = if bits >= 512 {
        1 << 15
    } else {
        1 << (bits / 2).min(15)
    };
    let mut composite = vec![false; limit];
    let mut primes = Vec::new();
    for i in 3..limit {
        if composite[i] || i % 2 == 0 {
            continue;
        }
        primes.push(i as u32);
        let mut j = i * i;
        while j < limit {
            composite[j] = true;
            j += i;
        }
    }
    primes
}

fn fermat(n: &BigUint) -> bool {
    BigUint::from(2u32).modpow(&(n - 1u32), n).is_one()
}

fn miller_rabin(n: &BigUint, rounds: usize) -> Result<bool, SrpError> {
    let one = BigUint::one();
    let n_minus_1 = n - 1u32;
    let s = n_minus_1.trailing_zeros().unwrap_or(0);
    let d = &n_minus_1 >> s;
    let n_minus_3 = n - 3u32;
    'rounds: for _ in 0..rounds {
        // A random base in [2, n - 2].
        let a = random_below_bits(n.bits() as usize)? % &n_minus_3 + 2u32;
        let mut x = a.modpow(&d, n);
        if x == one || x == n_minus_1 {
            continue;
        }
        for _ in 1..s {
            x = x.modpow(&BigUint::from(2u32), n);
            if x == n_minus_1 {
                continue 'rounds;
            }
            if x.is_zero() || x == one {
                return Ok(false);
            }
        }
        return Ok(false);
    }
    Ok(true)
}

fn random_below_bits(bits: usize) -> Result<BigUint, SrpError> {
    let mut bytes = vec![0u8; bits.div_ceil(8)];
    getrandom::fill(&mut bytes).map_err(|_| SrpError::Rng)?;
    let extra = bytes.len() * 8 - bits;
    if let Some(top) = bytes.last_mut() {
        *top &= 0xff >> extra;
    }
    Ok(BigUint::from_bytes_le(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn miller_rabin_tells_primes_from_composites() {
        for prime in [5u32, 7, 13, 65_537, 2_147_483_647] {
            assert!(miller_rabin(&BigUint::from(prime), 20).unwrap(), "{prime}");
        }
        // 561 and 41041 are Carmichael numbers: Fermat alone passes them.
        for composite in [9u32, 561, 41_041, 65_535] {
            assert!(
                !miller_rabin(&BigUint::from(composite), 20).unwrap(),
                "{composite}"
            );
        }
    }

    #[test]
    fn generated_primes_satisfy_the_client_checks() {
        for bits in [64, 256] {
            let n = generate_safe_prime(bits).unwrap();
            assert_eq!(n.bits() as usize, bits);
            assert_eq!(&n % 8u32, BigUint::from(3u32));
            let q = (&n - 1u32) >> 1;
            assert!(miller_rabin(&q, 20).unwrap());
            assert!(miller_rabin(&n, 20).unwrap());
            let n_minus_1 = &n - 1u32;
            assert_eq!(BigUint::from(2u32).modpow(&q, &n), n_minus_1);
        }
    }
}
