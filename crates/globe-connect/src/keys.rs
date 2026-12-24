//! The two key pairs of a device, and the check of a signature.

use crate::bytes::{decode, encode, random};
use curve25519_dalek::{MontgomeryPoint, edwards::CompressedEdwardsY, traits::IsIdentity};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use std::io;

/// What makes this installation of Globe a device. It has no `Debug`, so that
/// no private key can end up in a log.
#[derive(Clone)]
pub struct Keys {
    sign: SigningKey,
    channel_secret: [u8; 32],
    id: String,
    channel: String,
}

impl Keys {
    /// New ones, for each time a device joins.
    pub fn new() -> io::Result<Self> {
        Ok(Self::from_secrets(random()?, random()?))
    }

    pub(crate) fn from_secrets(sign: [u8; 32], channel_secret: [u8; 32]) -> Self {
        let sign = SigningKey::from_bytes(&sign);
        Self {
            id: encode(sign.verifying_key().as_bytes()),
            channel: encode(MontgomeryPoint::mul_base_clamped(channel_secret).as_bytes()),
            sign,
            channel_secret,
        }
    }

    /// The public half of the key that signs. It names the device.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The public half of the key that opens channels.
    pub fn channel(&self) -> &str {
        &self.channel
    }

    /// For the one file that keeps them.
    pub(crate) fn secrets(&self) -> (&[u8; 32], &[u8; 32]) {
        (self.sign.as_bytes(), &self.channel_secret)
    }

    pub(crate) fn channel_secret(&self) -> &[u8; 32] {
        &self.channel_secret
    }

    /// `label` names the use, so that no signature can stand for another.
    pub(crate) fn sign(&self, label: &str, text: &str) -> String {
        encode(
            &self
                .sign
                .sign(&[label, text].concat().into_bytes())
                .to_bytes(),
        )
    }
}

/// Whether these bytes are a point of the group that keys and signatures come
/// from, in its one spelling, and not its zero.
///
/// Libraries differ about other points. A listed device could sign an entry with
/// one that the phones take and a computer does not. The computer would then
/// refuse every later entry too, the removal of that device included.
pub(crate) fn is_proper_point(bytes: [u8; 32]) -> bool {
    let point = CompressedEdwardsY(bytes).decompress();
    point.is_some_and(|point| {
        point.compress().0 == bytes && !point.is_identity() && point.is_torsion_free()
    })
}

/// Whether the device `id` signed this. Its key was looked at when it was added.
pub(crate) fn is_signed(id: &str, label: &str, text: &str, signature: &str) -> bool {
    let (Some(key), Some(signature)) = (decode(id), decode::<64>(signature)) else {
        return false;
    };
    let signature = Signature::from_bytes(&signature);
    let message = [label, text].concat();
    is_proper_point(*signature.r_bytes())
        && VerifyingKey::from_bytes(&key)
            .is_ok_and(|key| key.verify_strict(message.as_bytes(), &signature).is_ok())
}
