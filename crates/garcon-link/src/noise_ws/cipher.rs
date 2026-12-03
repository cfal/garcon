use std::mem::{ManuallyDrop, size_of};
use std::sync::atomic::{Ordering, compiler_fence};

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, Tag, UnboundKey};
use zeroize::Zeroize;

use super::TypeError;
use super::errors::{NoiseError, NoiseErrorCode};
use super::options::{MAX_FRAME_BYTES, MAX_RECORDS_PER_DIRECTION, is_safe_integer};

const KEY_BYTES: usize = 32;
const TAG_BYTES: usize = 16;

/// Noise AESGCM: 32 zero bits followed by a big-endian 64-bit counter.
pub struct NoiseCipher {
    key: Option<ExpandedKey>,
    counter: u64,
    limit: u64,
}

/// The expanded AES-256-GCM key, expanded once per cipher state. ring's
/// stitched AES and GHASH run several times faster than separate passes on a
/// megabyte transfer. ring does not wipe a key, so dropping one overwrites it.
struct ExpandedKey(ManuallyDrop<LessSafeKey>);

impl Drop for ExpandedKey {
    fn drop(&mut self) {
        let bytes = (&mut *self.0 as *mut LessSafeKey).cast::<u8>();
        for offset in 0..size_of::<LessSafeKey>() {
            // SAFETY: the bytes belong to this value, which owns no heap memory
            // or other resources and is never read, moved, or dropped after the
            // wipe: `ManuallyDrop` skips its destructor.
            unsafe { bytes.add(offset).write_volatile(0) };
        }
        compiler_fence(Ordering::SeqCst);
    }
}

impl NoiseCipher {
    pub fn new(key: &[u8]) -> Result<Self, TypeError> {
        Self::with_limit(key, MAX_RECORDS_PER_DIRECTION as u64)
    }

    /// Checks before every encryption and decryption, and terminates at `limit`
    /// records. There is no nonce reset, ciphertext retry, or rekey.
    pub fn with_limit(key: &[u8], limit: u64) -> Result<Self, TypeError> {
        let invalid = || TypeError::new("Invalid Noise cipher configuration");
        if key.len() != KEY_BYTES
            || !is_safe_integer(limit)
            || limit < 1
            || limit > MAX_RECORDS_PER_DIRECTION as u64
        {
            return Err(invalid());
        }
        let key = UnboundKey::new(&AES_256_GCM, key).map_err(|_| invalid())?;
        Ok(Self {
            key: Some(ExpandedKey(ManuallyDrop::new(LessSafeKey::new(key)))),
            counter: 0,
            limit,
        })
    }

    pub fn remaining(&self) -> u64 {
        match self.key {
            Some(_) => self.limit - self.counter,
            None => 0,
        }
    }

    /// Any failure destroys this state; the returned bytes end with the tag.
    pub fn encrypt(
        &mut self,
        plaintext: &[u8],
        additional_data: &[u8],
    ) -> Result<Vec<u8>, NoiseError> {
        let (key, nonce) = match self.live() {
            Ok(live) => live,
            Err(error) => {
                self.destroy();
                return Err(error);
            }
        };
        if plaintext.len() > MAX_FRAME_BYTES - TAG_BYTES {
            self.destroy();
            return Err(NoiseErrorCode::MessageTooLarge.into());
        }
        let mut encrypted = Vec::with_capacity(plaintext.len() + TAG_BYTES);
        encrypted.extend_from_slice(plaintext);
        match key.seal_in_place_separate_tag(nonce, Aad::from(additional_data), &mut encrypted) {
            Ok(tag) => {
                encrypted.extend_from_slice(tag.as_ref());
                self.counter += 1;
                Ok(encrypted)
            }
            Err(_) => {
                encrypted.zeroize();
                self.destroy();
                Err(NoiseErrorCode::AuthenticationFailed.into())
            }
        }
    }

    /// A failed tag destroys this state. Decrypted bytes are never returned
    /// before the tag is validated.
    pub fn decrypt(
        &mut self,
        ciphertext: &[u8],
        additional_data: &[u8],
    ) -> Result<Vec<u8>, NoiseError> {
        let (key, nonce) = match self.live() {
            Ok(live) => live,
            Err(error) => {
                self.destroy();
                return Err(error);
            }
        };
        if ciphertext.len() < TAG_BYTES || ciphertext.len() > MAX_FRAME_BYTES {
            self.destroy();
            return Err(NoiseErrorCode::ProtocolError.into());
        }
        // The length is at least the tag's, so the split point is inside.
        let (body, tag) = ciphertext.split_at(ciphertext.len() - TAG_BYTES);
        let mut plaintext = body.to_vec();
        let decrypted = Tag::try_from(tag).and_then(|tag| {
            key.open_in_place_separate_tag(
                nonce,
                Aad::from(additional_data),
                tag,
                &mut plaintext,
                0..,
            )
            .map(|_| ())
        });
        match decrypted {
            Ok(()) => {
                self.counter += 1;
                Ok(plaintext)
            }
            Err(_) => {
                plaintext.zeroize();
                self.destroy();
                Err(NoiseErrorCode::AuthenticationFailed.into())
            }
        }
    }

    pub fn destroy(&mut self) {
        self.key = None;
    }

    fn live(&self) -> Result<(&LessSafeKey, Nonce), NoiseError> {
        let Some(key) = self.key.as_ref() else {
            return Err(NoiseErrorCode::Closed.into());
        };
        if self.counter >= self.limit {
            return Err(NoiseErrorCode::RecordLimit.into());
        }
        let mut nonce = [0; NONCE_LEN];
        nonce[4..].copy_from_slice(&self.counter.to_be_bytes());
        Ok((&*key.0, Nonce::assume_unique_for_key(nonce)))
    }
}
