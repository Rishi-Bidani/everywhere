//! Hashes that stand in for file names.
//!
//! Names are merged when their hashes are equal, and folders count as unchanged when theirs are.
//! File names can come from anyone, so an unkeyed hash would let a crafted name take the place of
//! another. Each index has a random SipHash key, saved with it as folder hashes outlive the process.

use std::hash::Hasher;

use siphasher::sip::SipHasher13;
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

#[derive(Clone, Copy)]
pub struct HashKey([u8; 16]);

impl HashKey {
    pub const LEN: usize = 16;

    pub fn random() -> Self {
        let mut key = [0; Self::LEN];
        // SAFETY: the buffer is valid, and no algorithm handle is needed with this flag.
        let status = unsafe { BCryptGenRandom(None, &mut key, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        status.ok().expect("the system random number generator failed");
        Self(key)
    }

    pub fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    pub fn bytes(&self) -> &[u8; Self::LEN] {
        &self.0
    }

    /// Never returns zero, which marks an empty slot.
    pub fn name(&self, name: &[u8]) -> u64 {
        let mut hasher = self.hasher();
        hasher.write(name);
        hasher.finish() | 1
    }

    pub fn hasher(&self) -> SipHasher13 {
        SipHasher13::new_with_key(&self.0)
    }
}
