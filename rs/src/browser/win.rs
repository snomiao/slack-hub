//! The in-process half of ts/chromeCookieWin.ts: Chrome's app-bound ("v20")
//! cookie key, once an elevated helper has taken both DPAPI layers off it
//! (`out.bin`, and for flag 3 the CNG-decrypted inner key `cng.bin`), and the
//! v20 cookie decrypted with it.
//!
//! The elevated helper itself (UAC, a SYSTEM scheduled task, VSS) cannot be
//! run or checked here, and the TypeScript never reaches it anyway (Chrome's
//! user data folder is "" on Windows), so `slack auth cookie` stays with the
//! JavaScript on Windows. These are proven against vectors made with Node's
//! crypto (bun has no ChaCha20-Poly1305: there flag 2 throws "Unknown
//! cipher").

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, CHACHA20_POLY1305};

const FLAG1_AES_KEY: &str = "b31c6e241ac846728da9c1fac4936651cffb944d143ab816276bcc6da0284787";
const FLAG2_CHACHA_KEY: &str = "e98f37d7f4e1fa433d19304dc2258042090e2d1d7eea7670d41f738d08729660";
const FLAG3_XOR_KEY: &str = "ccf8a1cec56605b8517552ba1a2d061c03a29e90274fb2fcf59ba4b75c392390";

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap_or(0)).collect()
}

/// An AEAD open (`setAuthTag(tag)`, `update`, `final`): the plaintext, or
/// `Err` with what the TypeScript's `final` throws about.
fn open(alg: &'static ring::aead::Algorithm, key: &[u8], iv: &[u8], ct: &[u8], tag: &[u8]) -> Result<Vec<u8>, String> {
    let key = LessSafeKey::new(UnboundKey::new(alg, key).map_err(|_| "Invalid key length".to_string())?);
    let nonce = Nonce::try_assume_unique_for_key(iv).map_err(|_| "Invalid initialization vector".to_string())?;
    let mut buf = [ct, tag].concat();
    let plain = key.open_in_place(nonce, Aad::empty(), &mut buf).map_err(|_| "Unsupported state or unable to authenticate data".to_string())?;
    Ok(plain.to_vec())
}

/// `buf.subarray(a, b)`, clamped.
fn sub(b: &[u8], from: usize, to: usize) -> &[u8] {
    &b[from.min(b.len())..to.min(b.len())]
}

/// deriveMasterKey: the 32-byte cookie key from the double-DPAPI blob.
pub fn derive_master_key(out: &[u8], cng: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let header = u32::from_le_bytes(out.get(..4).ok_or("out of range")?.try_into().map_err(|_| "out of range")?) as usize;
    let flag_off = 4 + header + 4;
    match out.get(flag_off) {
        Some(1) => open(&AES_256_GCM, &unhex(FLAG1_AES_KEY), sub(out, flag_off + 1, flag_off + 13), sub(out, flag_off + 13, flag_off + 45), sub(out, flag_off + 45, flag_off + 61)),
        Some(2) => open(&CHACHA20_POLY1305, &unhex(FLAG2_CHACHA_KEY), sub(out, flag_off + 1, flag_off + 13), sub(out, flag_off + 13, flag_off + 45), sub(out, flag_off + 45, flag_off + 61)),
        Some(3) => {
            let cng = cng.ok_or("flag 3 requires the CNG-decrypted key (cng.bin missing)")?;
            let xor = unhex(FLAG3_XOR_KEY);
            let key: Vec<u8> = cng.iter().zip(xor.iter().chain(std::iter::repeat(&0))).map(|(b, x)| b ^ x).collect();
            open(&AES_256_GCM, &key, sub(out, flag_off + 33, flag_off + 45), sub(out, flag_off + 45, flag_off + 77), sub(out, flag_off + 77, flag_off + 93))
        }
        flag => Err(format!("Unsupported app-bound key flag: {}", flag.map_or("undefined".to_string(), |f| f.to_string()))),
    }
}

/// decryptCookieV20: `v20 | iv(12) | ciphertext | tag(16)`, the plaintext
/// after its 32-byte prefix.
pub fn decrypt_cookie_v20(master: &[u8], enc: &[u8]) -> Result<String, String> {
    if enc.len() < 31 {
        return Err("Unsupported state or unable to authenticate data".into());
    }
    let plain = open(&AES_256_GCM, master, &enc[3..15], &enc[15..enc.len() - 16], &enc[enc.len() - 16..])?;
    Ok(String::from_utf8_lossy(sub(&plain, 32, plain.len())).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn master_key_flags() {
        let flag1 = unhex("040000006864722100000000010102030405060708090a0b0c3ccf38cca306a112445cd9fcd0f5fe9dea5975dd9362e9693a8d78e489a2c4aeb6699216586cd199900cb178c06bf6f0");
        assert_eq!(derive_master_key(&flag1, None), Ok(unhex(MASTER)));
        let flag2 = unhex("040000006864722100000000020102030405060708090a0b0c598818f0df624ff31021285d65f09194ab329cb837845a3945045efc8d262b21e71cb838b9380065a98a6fae6a7e7300");
        assert_eq!(derive_master_key(&flag2, None), Ok(unhex(MASTER)));
        let flag3 = unhex("0400000068647221000000000307070707070707070707070707070707070707070707070707070707070707070102030405060708090a0b0cc5795e6ff66680199e4ce23c131b5387ba564113bcb7e93a6bfbc393eea2bdde55e1794fdb78422d662974faabae9f72");
        let cng = unhex("ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100");
        assert_eq!(derive_master_key(&flag3, Some(&cng)), Ok(unhex(MASTER)));
        assert_eq!(derive_master_key(&flag3, None), Err("flag 3 requires the CNG-decrypted key (cng.bin missing)".into()));
        let mut bad = flag1.clone();
        bad[12] = 9;
        assert_eq!(derive_master_key(&bad, None), Err("Unsupported app-bound key flag: 9".into()));
        let mut tampered = flag1;
        tampered[30] ^= 1;
        assert!(derive_master_key(&tampered, None).is_err());
    }

    #[test]
    fn v20_cookie() {
        let enc = unhex("763230aabbccddeeff00112233445574ad115672fb7b6816931094c39ed7fc8bccc30be3e2b461c64adc5128c95d07f329aa480bbf8c87891ac835250db7714abcf9166f6a3fe70fac559158874e5c73");
        assert_eq!(decrypt_cookie_v20(&unhex(MASTER), &enc).as_deref(), Ok("xoxd-win%2Fcookie"));
        assert!(decrypt_cookie_v20(&unhex(MASTER), &enc[..enc.len() - 1]).is_err());
    }
}
