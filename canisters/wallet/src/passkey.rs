//! Passkeys (decision 0018). A passkey's principal is the self-authenticating
//! principal of its public key, DER-wrapped COSE as the IC names a WebAuthn
//! sender. The IC accepts only WebAuthn signatures for such a key, and checks
//! them itself; the wallet adds no cryptography.
//!
//! What the wallet cannot check: that a key lives in an authenticator, or
//! which origin it belongs to. The IC checks a WebAuthn signature's challenge
//! and the signature, not the origin or the relying party in it, and anyone
//! can wrap a key of their own as COSE. So a passkey key proves nothing about
//! where it was made; only who may make an approving member does.

use crate::{Passkey, WalletError};
use candid::Principal;

/// `SEQUENCE { OID 1.3.6.1.4.1.56387.1.1 }`: the algorithm of a DER-wrapped
/// COSE key, as `@icp-sdk/core` writes it (`DER_COSE_OID`).
const COSE_ALGORITHM: [u8; 14] = [
    0x30, 0x0c, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x83, 0xb8, 0x43, 0x01, 0x01,
];

/// The most bytes of a credential id the WebAuthn specification allows.
pub const MAX_CREDENTIAL_ID: usize = 1023;

/// The most bytes of a wrapped key: a P-256 key is about 77, an RSA-2048 key
/// about 290.
pub const MAX_PUBLIC_KEY: usize = 600;

/// The COSE key a DER-wrapped COSE key holds, if `der` is one.
fn cose_key(der: &[u8]) -> Option<&[u8]> {
    let (&tag, rest) = der.split_first()?;
    if tag != 0x30 {
        return None;
    }
    let (length, rest) = der_length(rest)?;
    if length != rest.len() {
        return None;
    }
    let rest = rest.strip_prefix(&COSE_ALGORITHM[..])?;
    let (&tag, rest) = rest.split_first()?;
    if tag != 0x03 {
        return None;
    }
    let (length, rest) = der_length(rest)?;
    if length != rest.len() {
        return None;
    }
    let (&unused_bits, key) = rest.split_first()?;
    (unused_bits == 0 && !key.is_empty()).then_some(key)
}

/// A DER length and what follows it.
fn der_length(bytes: &[u8]) -> Option<(usize, &[u8])> {
    let (&first, rest) = bytes.split_first()?;
    if first < 0x80 {
        return Some((usize::from(first), rest));
    }
    let count = usize::from(first & 0x7f);
    if count == 0 || count > 2 || rest.len() < count {
        return None;
    }
    let (length, rest) = rest.split_at(count);
    let length = length
        .iter()
        .fold(0usize, |sum, byte| (sum << 8) | usize::from(*byte));
    Some((length, rest))
}

/// Checks that `passkey` is a WebAuthn key of the size the IC takes, and that
/// `caller` is its principal: the caller signed with it.
pub fn check(passkey: &Passkey, caller: Principal) -> Result<(), WalletError> {
    check_key(passkey, caller, "the caller's")
}

/// Checks that `passkey` is a WebAuthn key of the size the IC takes, and that
/// `member` is its principal: what an owner or an approver it makes signs
/// with.
pub fn check_member(passkey: &Passkey, member: Principal) -> Result<(), WalletError> {
    check_key(passkey, member, "the new member's")?;
    if crate::storage::passkeys()
        .iter()
        .any(|kept| kept.credential_id == passkey.credential_id && kept.member != member)
    {
        return Err(WalletError::InvalidArgument(
            "another member has a passkey with that credential id".to_string(),
        ));
    }
    Ok(())
}

fn check_key(passkey: &Passkey, owner: Principal, whose: &str) -> Result<(), WalletError> {
    if passkey.credential_id.is_empty() || passkey.credential_id.len() > MAX_CREDENTIAL_ID {
        return Err(WalletError::InvalidArgument(format!(
            "a credential id is 1 to {MAX_CREDENTIAL_ID} bytes"
        )));
    }
    if passkey.public_key.len() > MAX_PUBLIC_KEY || cose_key(&passkey.public_key).is_none() {
        return Err(WalletError::InvalidArgument(
            "the passkey's public key is not a DER-wrapped COSE key".to_string(),
        ));
    }
    if Principal::self_authenticating(&passkey.public_key) != owner {
        return Err(WalletError::InvalidArgument(format!(
            "the passkey's public key is not {whose}"
        )));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_bytes::ByteBuf;

    /// A DER-wrapped COSE key, as `@icp-sdk/core`'s `wrapDER` writes one.
    pub fn wrapped(cose: &[u8]) -> Vec<u8> {
        let mut inner = COSE_ALGORITHM.to_vec();
        inner.push(0x03);
        inner.push(u8::try_from(cose.len() + 1).unwrap());
        inner.push(0x00);
        inner.extend_from_slice(cose);
        let mut der = vec![0x30, u8::try_from(inner.len()).unwrap()];
        der.extend(inner);
        der
    }

    pub fn passkey(seed: u8) -> Passkey {
        Passkey {
            credential_id: ByteBuf::from(vec![seed; 16]),
            public_key: ByteBuf::from(wrapped(&[seed; 77])),
        }
    }

    #[test]
    fn a_passkey_is_a_wrapped_cose_key_of_the_caller() {
        let key = passkey(7);
        let caller = Principal::self_authenticating(&key.public_key);
        assert_eq!(check(&key, caller), Ok(()));
        assert!(check(&key, Principal::self_authenticating([1; 32])).is_err());
    }

    #[test]
    fn another_kind_of_key_is_not_a_passkey() {
        // An Ed25519 key, as icp-cli's identities are: the IC checks a plain
        // signature for it, not a WebAuthn one.
        let mut ed25519 = vec![
            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
        ];
        ed25519.extend_from_slice(&[9; 32]);
        let key = Passkey {
            credential_id: ByteBuf::from(vec![1; 16]),
            public_key: ByteBuf::from(ed25519),
        };
        let caller = Principal::self_authenticating(&key.public_key);
        assert!(check(&key, caller).is_err());
        // A wrapped key whose lengths lie.
        let mut short = wrapped(&[1; 77]);
        short.pop();
        let key = Passkey {
            public_key: ByteBuf::from(short),
            ..passkey(1)
        };
        assert!(check(&key, Principal::self_authenticating(&key.public_key)).is_err());
        let key = Passkey {
            credential_id: ByteBuf::new(),
            ..passkey(1)
        };
        assert!(check(&key, Principal::self_authenticating(&key.public_key)).is_err());
    }

    #[test]
    fn a_long_key_takes_two_length_bytes() {
        let cose = vec![3; 300];
        let mut inner = COSE_ALGORITHM.to_vec();
        inner.extend([0x03, 0x82, 0x01, 0x2d, 0x00]);
        inner.extend(&cose);
        let mut der = vec![0x30, 0x82];
        der.extend(u16::try_from(inner.len()).unwrap().to_be_bytes());
        der.extend(inner);
        assert_eq!(cose_key(&der), Some(&cose[..]));
    }
}
