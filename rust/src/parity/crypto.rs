use std::num::NonZeroU32;

use super::{Case, run};
use crate::crypto::{
    Gcm, KeyPair, cbc_decrypt, cbc_encrypt, ctr_xor, hkdf_sha256_into, hmac_sha256, hmac_sha512, md5, pbkdf2_sha256,
    sha256, sha512, shared_secret, verify,
};

fn check(case: &Case) -> Result<(), String> {
    let bytes = |key| case.bytes(key);
    match case.op() {
        "sha256" => case.expect_bytes("digest", &sha256(&[&bytes("data")])),
        "sha512" => case.expect_bytes("digest", &sha512(&[&bytes("data")])),
        "md5" => case.expect_bytes("digest", &md5(&bytes("data"))),
        "hmac_sha256" => case.expect_bytes("mac", &hmac_sha256(&bytes("key"), &[&bytes("data")])),
        "hmac_sha512" => case.expect_bytes("mac", &hmac_sha512(&bytes("key"), &[&bytes("data")])),
        "hkdf_sha256" => {
            let mut out = vec![0; case.input("length").as_u64().unwrap_or(0) as usize];
            hkdf_sha256_into(&bytes("key"), &bytes("salt"), &bytes("info"), &mut out);
            case.expect_bytes("okm", &out)
        }
        "aes_gcm_encrypt" => {
            let sealed = Gcm::new(&case.array("key")?).seal(case.array("iv")?, &bytes("aad"), &bytes("plaintext"));
            case.settle(sealed, |data| case.expect_bytes("ciphertext", &data))
        }
        "aes_gcm_decrypt" => {
            let opened = Gcm::new(&case.array("key")?).open(case.array("iv")?, &bytes("aad"), &bytes("ciphertext"));
            case.settle(opened, |data| case.expect_bytes("plaintext", &data))
        }
        "aes_cbc_encrypt" => {
            case.expect_bytes("ciphertext", &cbc_encrypt(&case.array("key")?, &case.array("iv")?, &bytes("plaintext")))
        }
        "aes_cbc_decrypt" => {
            let opened = cbc_decrypt(&case.array("key")?, &case.array("iv")?, bytes("ciphertext"));
            case.settle(opened, |data| case.expect_bytes("plaintext", &data))
        }
        "aes_ctr" => {
            let mut data = bytes("data");
            ctr_xor(&case.array("key")?, &case.array("iv")?, &mut data);
            case.expect_bytes("output", &data)
        }
        "x25519_public" => case.expect_bytes("public", KeyPair::from_private(case.array("private")?).public()),
        "x25519" => case.settle(shared_secret(&case.array("private")?, &case.array("public")?), |secret| {
            case.expect_bytes("shared", &secret[..])
        }),
        "xeddsa_sign" => {
            let key = KeyPair::from_private(case.array("private")?);
            case.expect_bytes("signature", &key.sign_with(&[&bytes("message")], &case.array("random")?))
        }
        "xeddsa_verify" => {
            let valid = verify(&case.array("public")?, &[&bytes("message")], &case.array("signature")?);
            case.settle(valid.then_some(()).ok_or("invalid"), |()| Ok(()))
        }
        "pbkdf2_sha256" => {
            let rounds = NonZeroU32::new(case.input("iterations").as_u64().unwrap_or(0) as u32).ok_or("no rounds")?;
            let (password, salt) = (bytes("password"), bytes("salt"));
            match case.input("length").as_u64() {
                Some(32) => case.expect_bytes("key", &pbkdf2_sha256::<32>(&password, &salt, rounds)),
                Some(48) => case.expect_bytes("key", &pbkdf2_sha256::<48>(&password, &salt, rounds)),
                other => Err(format!("length {other:?}")),
            }
        }
        other => Err(format!("unknown operation {other}")),
    }
}

#[test]
fn crypto() {
    run("crypto", check);
}
