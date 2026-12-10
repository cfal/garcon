use aes_gcm::aead::consts::U12;
use aes_gcm::aead::{Aead, AeadInPlace, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use zeroize::Zeroize;

use super::TypeError;
use super::errors::{NoiseError, NoiseErrorCode};
use super::options::{MAX_FRAME_BYTES, MAX_RECORDS_PER_DIRECTION, is_safe_integer};

const TAG_BYTES: usize = 16;

/// Noise AESGCM: 32 zero bits followed by a big-endian 64-bit counter.
///
/// The expanded key schedule is built once per key. The `aes` and `polyval`
/// `zeroize` features this crate enables erase it when the state is destroyed
/// or dropped; polyval's aarch64 backend does not yet erase its hash key.
pub struct NoiseCipher {
    cipher: Option<Aes256Gcm>,
    counter: u64,
    limit: u64,
}

impl NoiseCipher {
    pub fn new(key: &[u8]) -> Result<Self, TypeError> {
        Self::with_limit(key, MAX_RECORDS_PER_DIRECTION as u64)
    }

    /// Checks before every encryption and decryption, and terminates at `limit`
    /// records. There is no nonce reset, ciphertext retry, or rekey.
    pub fn with_limit(key: &[u8], limit: u64) -> Result<Self, TypeError> {
        let invalid = || TypeError::new("Invalid Noise cipher configuration");
        if !is_safe_integer(limit) || limit < 1 || limit > MAX_RECORDS_PER_DIRECTION as u64 {
            return Err(invalid());
        }
        let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| invalid())?;
        Ok(Self {
            cipher: Some(cipher),
            counter: 0,
            limit,
        })
    }

    pub fn remaining(&self) -> u64 {
        match self.cipher {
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
        let (cipher, nonce) = match self.live() {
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
        let encrypted = cipher.encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: additional_data,
            },
        );
        match encrypted {
            Ok(bytes) => {
                self.counter += 1;
                Ok(bytes)
            }
            Err(_) => {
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
        let (cipher, nonce) = match self.live() {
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
        let decrypted = cipher.decrypt_in_place_detached(
            &nonce,
            additional_data,
            &mut plaintext,
            Tag::from_slice(tag),
        );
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
        self.cipher = None;
    }

    fn live(&self) -> Result<(&Aes256Gcm, Nonce<U12>), NoiseError> {
        let Some(cipher) = self.cipher.as_ref() else {
            return Err(NoiseErrorCode::Closed.into());
        };
        if self.counter >= self.limit {
            return Err(NoiseErrorCode::RecordLimit.into());
        }
        let mut nonce = Nonce::<U12>::default();
        nonce[4..].copy_from_slice(&self.counter.to_be_bytes());
        Ok((cipher, nonce))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];

    #[test]
    fn rejects_keys_that_are_not_32_bytes_and_out_of_range_limits() {
        for length in [0, 16, 31, 33, 64] {
            assert!(NoiseCipher::new(&vec![7; length]).is_err(), "{length}");
        }
        for limit in [0, MAX_RECORDS_PER_DIRECTION as u64 + 1] {
            assert!(NoiseCipher::with_limit(&KEY, limit).is_err(), "{limit}");
        }
        assert_eq!(NoiseCipher::with_limit(&KEY, 3).unwrap().remaining(), 3);
    }

    #[test]
    fn records_match_a_key_schedule_expanded_for_each_record() {
        let mut sender = NoiseCipher::new(&KEY).unwrap();
        let mut receiver = NoiseCipher::new(&KEY).unwrap();
        let sizes = [0, 1, 16, 32 * 1024, MAX_FRAME_BYTES - TAG_BYTES, 5];
        for (counter, size) in (0_u64..).zip(sizes) {
            let plaintext: Vec<u8> = (0..size).map(|index| (index * 31 + 7) as u8).collect();
            let aad = counter.to_le_bytes();
            let mut nonce = Nonce::<U12>::default();
            nonce[4..].copy_from_slice(&counter.to_be_bytes());
            let fresh = Aes256Gcm::new_from_slice(&KEY)
                .unwrap()
                .encrypt(
                    &nonce,
                    Payload {
                        msg: &plaintext,
                        aad: &aad,
                    },
                )
                .unwrap();
            assert_eq!(sender.encrypt(&plaintext, &aad).unwrap(), fresh);
            assert_eq!(receiver.decrypt(&fresh, &aad).unwrap(), plaintext);
        }
        assert_eq!(
            sender.remaining(),
            MAX_RECORDS_PER_DIRECTION as u64 - sizes.len() as u64
        );
    }

    #[test]
    fn destroy_discards_a_key_schedule_that_zeroizes_on_drop() {
        fn zeroizes_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        zeroizes_on_drop::<aes::Aes256>();
        let mut cipher = NoiseCipher::new(&KEY).unwrap();
        cipher.encrypt(b"live", &[]).unwrap();
        cipher.destroy();
        assert!(cipher.cipher.is_none());
        assert_eq!(cipher.remaining(), 0);
        assert_eq!(
            cipher.encrypt(b"after", &[]).unwrap_err().code,
            NoiseErrorCode::Closed
        );
    }
}
