//! ts/chromeCookieWin.ts: Chrome's app-bound ("v20") cookie on Windows. One
//! elevated PowerShell pass (UAC, SYSTEM scheduled tasks, a VSS copy of the
//! cookie database) takes both DPAPI layers off the key (`out.bin`, and for
//! flag 3 the CNG-decrypted inner key `cng.bin`); the key is derived and the
//! v20 cookie decrypted here.
//!
//! As in the TypeScript, nothing reaches the helper yet: `slack auth cookie`
//! on Windows first looks for the profile's Slack session where
//! discoverChromeSessions looks, and that has no Chrome folder on Windows.
//! The decryption is proven against vectors made with Node's crypto (bun has
//! no ChaCha20-Poly1305: there flag 2 throws "Unknown cipher"); the helper
//! itself cannot be run by any test.

use crate::config::Config;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, CHACHA20_POLY1305};
use std::path::Path;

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


// ─────────────────────── the elevated helper (ts/chromeCookieWin.ts) ───────────────────────

/// Where the elevated helper works (a fixed path: its scripts name it).
const WORK_DIR: &str = r"C:\ProgramData\slack-hub-abe";

/// PS_INNER_DPAPI: the SYSTEM task's DPAPI unwrap.
const PS_INNER_DPAPI: &str = r#"try {
  Add-Type -AssemblyName System.Security
  $d = [IO.File]::ReadAllBytes('C:\ProgramData\slack-hub-abe\in.bin')
  $o = [Security.Cryptography.ProtectedData]::Unprotect($d, $null, 'CurrentUser')
  [IO.File]::WriteAllBytes('C:\ProgramData\slack-hub-abe\sys.bin', $o)
} catch { Set-Content 'C:\ProgramData\slack-hub-abe\dpapi.err' ($_.Exception.Message) }
"#;

/// PS_INNER_CNG: the SYSTEM task's NCryptDecrypt of flag 3's inner key.
const PS_INNER_CNG: &str = r#"try {
  Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
public static class NC {
  [DllImport("ncrypt.dll", CharSet=CharSet.Unicode)] public static extern int NCryptOpenStorageProvider(out IntPtr p, string n, uint f);
  [DllImport("ncrypt.dll", CharSet=CharSet.Unicode)] public static extern int NCryptOpenKey(IntPtr p, out IntPtr k, string n, uint s, uint f);
  [DllImport("ncrypt.dll")] public static extern int NCryptDecrypt(IntPtr k, byte[] i, int ci, IntPtr pad, byte[] o, int co, out int r, uint f);
  public static byte[] Dec(byte[] input){ IntPtr p,k; int s;
    s=NCryptOpenStorageProvider(out p,"Microsoft Software Key Storage Provider",0); if(s!=0) throw new Exception("prov "+s);
    s=NCryptOpenKey(p,out k,"Google Chromekey1",0,0); if(s!=0){ s=NCryptOpenKey(p,out k,"Google Chromekey1",0,0x20); if(s!=0) throw new Exception("key "+s);}
    int n; s=NCryptDecrypt(k,input,input.Length,IntPtr.Zero,null,0,out n,0x40); if(s!=0) throw new Exception("d1 "+s);
    byte[] o=new byte[n]; s=NCryptDecrypt(k,input,input.Length,IntPtr.Zero,o,n,out n,0x40); if(s!=0) throw new Exception("d2 "+s);
    byte[] r=new byte[n]; Array.Copy(o,r,n); return r; } }
'@
  [IO.File]::WriteAllBytes('C:\ProgramData\slack-hub-abe\cng.bin', [NC]::Dec([IO.File]::ReadAllBytes('C:\ProgramData\slack-hub-abe\eak.bin')))
} catch { Set-Content 'C:\ProgramData\slack-hub-abe\cng.err' ($_.Exception.Message) }
"#;

/// buildHelperPs: the outer elevated PowerShell script, the paths given as
/// single-quoted literals.
fn build_helper_ps(user_data_dir: &str, profile_dir: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "''"));
    [r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Security
$work = 'C:\ProgramData\slack-hub-abe'
New-Item -ItemType Directory -Force -Path $work | Out-Null
Remove-Item "$work\sys.bin","$work\out.bin","$work\eak.bin","$work\cng.bin","$work\cng.err","$work\Cookies","$work\log.txt" -ErrorAction SilentlyContinue
Start-Transcript -Path "$work\log.txt" -Force | Out-Null
trap { Write-Host ("ERROR: " + $_.Exception.Message); try { Stop-Transcript | Out-Null } catch {}; exit 1 }

function Run-SystemTask($name, $sp) {
  # $sp is always under C:\ProgramData\slack-hub-abe (no spaces), so no inner quoting is needed.
  schtasks /Create /F /RU SYSTEM /SC ONCE /ST 00:00 /TN $name /TR "powershell -NonInteractive -ExecutionPolicy Bypass -File $sp" | Out-Null
  schtasks /Run /TN $name | Out-Null
}

$userData = "#, &q(user_data_dir), r#"
$profileDir = "#, &q(profile_dir), r#"

# 1) app_bound key (strip APPB)
$ls = Get-Content "$userData\Local State" -Raw | ConvertFrom-Json
$appb = [Convert]::FromBase64String($ls.os_crypt.app_bound_encrypted_key)
if ([Text.Encoding]::ASCII.GetString($appb[0..3]) -ne 'APPB') { throw 'app_bound key is not APPB (unexpected Chrome build)' }
[IO.File]::WriteAllBytes("$work\in.bin", $appb[4..($appb.Length-1)])

# 2) SYSTEM DPAPI (inner_dpapi.ps1 written separately)
Run-SystemTask 'slack_hub_abe_dpapi' "$work\inner_dpapi.ps1"
for ($i=0; $i -lt 100 -and -not (Test-Path "$work\sys.bin"); $i++) { Start-Sleep -Milliseconds 100 }
schtasks /Delete /F /TN 'slack_hub_abe_dpapi' | Out-Null
if (-not (Test-Path "$work\sys.bin")) { throw 'SYSTEM DPAPI produced no output' }

# 3) user DPAPI (this elevated shell is the user)
$out = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes("$work\sys.bin"), $null, 'CurrentUser')
[IO.File]::WriteAllBytes("$work\out.bin", $out)

# 4) flag 3 -> SYSTEM NCryptDecrypt of the inner key (inner_cng.ps1 written separately)
$headerLen = [BitConverter]::ToUInt32($out, 0)
$flagOff = 4 + $headerLen + 4
if ($out[$flagOff] -eq 3) {
  [IO.File]::WriteAllBytes("$work\eak.bin", $out[($flagOff+1)..($flagOff+32)])
  Run-SystemTask 'slack_hub_abe_cng' "$work\inner_cng.ps1"
  for ($i=0; $i -lt 150 -and -not (Test-Path "$work\cng.bin"); $i++) { Start-Sleep -Milliseconds 100 }
  schtasks /Delete /F /TN 'slack_hub_abe_cng' | Out-Null
  if (-not (Test-Path "$work\cng.bin")) { $e = if (Test-Path "$work\cng.err") { Get-Content "$work\cng.err" } else { '' }; throw "SYSTEM NCryptDecrypt failed $e" }
}

# 5) VSS snapshot copy of the (exclusively-locked) cookie DB
$rel = ($userData -replace '^[A-Za-z]:','') + "\$profileDir\Network\Cookies"
$shadowId = $null
try {
  $r = (Get-WmiObject -List Win32_ShadowCopy).Create('C:\', 'ClientAccessible')
  if ($r.ReturnValue -ne 0) { throw "VSS create $($r.ReturnValue)" }
  $shadowId = $r.ShadowID
  $dev = (Get-CimInstance Win32_ShadowCopy | Where-Object { $_.ID -eq $shadowId }).DeviceObject
  [System.IO.File]::Copy("$dev$rel", "$work\Cookies", $true)
} finally {
  if ($shadowId) { try { (Get-CimInstance Win32_ShadowCopy | Where-Object { $_.ID -eq $shadowId }).Delete() } catch {} }
}
if (-not (Test-Path "$work\Cookies")) { throw 'VSS cookie copy failed' }

Remove-Item "$work\in.bin","$work\sys.bin","$work\eak.bin","$work\inner_dpapi.ps1","$work\inner_cng.ps1" -ErrorAction SilentlyContinue
$u = $env:USERNAME
icacls "$work\out.bin" /grant "$($u):(R)" | Out-Null
icacls "$work\Cookies" /grant "$($u):(R)" | Out-Null
if (Test-Path "$work\cng.bin") { icacls "$work\cng.bin" /grant "$($u):(R)" | Out-Null }
Write-Host 'OK'
try { Stop-Transcript | Out-Null } catch {}
"#].concat()
}

/// chromeUserDataDir of ts/chromeCookieWin.ts: LOCALAPPDATA's (else
/// USERPROFILE's AppData\Local) Google\Chrome\User Data.
fn user_data_dir(cfg: &Config) -> String {
    let local = cfg.env.get("LOCALAPPDATA").map(str::to_string).unwrap_or_else(|| super::join(&[cfg.env.get("USERPROFILE").unwrap_or(""), "AppData", "Local"]));
    super::join(&[&local, "Google", "Chrome", "User Data"])
}

/// extractSlackXoxdWindows: the `d` cookie of a Chrome profile, through one
/// elevated (UAC) PowerShell pass and the key and cookie decrypted here; or
/// why not, for the caller's manual-paste guidance.
pub fn extract_slack_xoxd(cfg: &Config, profile_dir: &str) -> Result<String, String> {
    if !cfg!(windows) {
        return Err("Windows-only".into());
    }
    let user_data = user_data_dir(cfg);
    if !super::exists(Path::new(&super::join(&[&user_data, "Local State"]))) {
        return Err(format!("Chrome Local State not found at {user_data}"));
    }
    let work = Path::new(WORK_DIR);
    let fs_err = |e: std::io::Error, syscall: &str, p: &Path| crate::profiles_write::fs_message(&e, syscall, Some(p));
    std::fs::create_dir_all(work).map_err(|e| fs_err(e, "mkdir", work))?;
    let script = work.join("extract.ps1");
    for (path, text) in [(script.clone(), build_helper_ps(&user_data, profile_dir)), (work.join("inner_dpapi.ps1"), PS_INNER_DPAPI.to_string()), (work.join("inner_cng.ps1"), PS_INNER_CNG.to_string())] {
        std::fs::write(&path, text).map_err(|e| fs_err(e, "open", &path))?;
    }
    // One elevated pass (UAC), run windowless and waited on.
    let launch = format!(
        "Start-Process powershell -Verb RunAs -Wait -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-WindowStyle','Hidden','-File','{}')",
        script.to_string_lossy().replace('\'', "''")
    );
    let mut command = std::process::Command::new("powershell");
    command.args(["-NoProfile", "-Command", &launch]).env_clear().envs(cfg.child_vars());
    hide_window(&mut command);
    if let Err(e) = command.output() {
        return Err(format!("Failed to launch elevated helper: spawnSync powershell {}", errno_name(&e)));
    }
    let result = finish(work);
    // Never leave decrypted key material or a cookie database copy on disk
    // (SLACK_KEEP_ABE keeps it for debugging).
    if cfg.env.get("SLACK_KEEP_ABE").is_none_or(str::is_empty) {
        let _ = std::fs::remove_dir_all(work);
    }
    result
}

/// What the helper left: the key unwrapped, the cookie decrypted with it.
fn finish(work: &Path) -> Result<String, String> {
    let (out_path, cookies) = (work.join("out.bin"), work.join("Cookies"));
    if !out_path.exists() || !cookies.exists() {
        let log = std::fs::read(work.join("log.txt")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let errors = log.split('\n').filter(|l| l.starts_with("ERROR")).collect::<Vec<_>>().join(" ");
        let errors = crate::js::trim(&errors);
        return Err(if errors.is_empty() {
            "Elevated extraction did not complete (UAC declined or Chrome build unsupported)".into()
        } else {
            format!("Elevated extraction did not complete ({errors})")
        });
    }
    let out = std::fs::read(&out_path).map_err(|e| crate::profiles_write::fs_message(&e, "open", Some(&out_path)))?;
    let cng = std::fs::read(work.join("cng.bin")).ok();
    let master = derive_master_key(&out, cng.as_deref())?;
    let sql = "SELECT encrypted_value v FROM cookies WHERE name = char(100) AND host_key LIKE char(37,115,108,97,99,107,37) LIMIT 1";
    let row = super::first_row(&cookies, sql, 1).map_err(|()| "unable to open database file".to_string())?;
    let Some(row) = row else { return Err("no Slack `d` cookie in that Chrome profile".into()) };
    let value = match &row[0] {
        super::Cell::Blob(b) => b.clone(),
        super::Cell::Text(t) => t.as_bytes().to_vec(),
        _ => Vec::new(),
    };
    let version = value.get(..3).unwrap_or(&value);
    if version != b"v20" {
        return Err(format!("unexpected cookie version {}", version.iter().map(|&b| char::from(b)).collect::<String>()));
    }
    let cookie = decrypt_cookie_v20(&master, &value)?;
    if !cookie.starts_with("xoxd-") {
        return Err("decrypted value is not an xoxd- cookie".into());
    }
    Ok(cookie)
}

/// libuv's name for a spawn error (ENOENT for a program not found).
fn errno_name(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::NotFound => "ENOENT",
        std::io::ErrorKind::PermissionDenied => "EACCES",
        _ => "UNKNOWN",
    }
}

/// `windowsHide: true`: CREATE_NO_WINDOW.
fn hide_window(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = command;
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
    fn helper_script_is_the_typescripts() {
        let ps = build_helper_ps(r"C:\Users\o'brien\AppData\Local\Google\Chrome\User Data", "Profile 1");
        assert!(ps.starts_with("\n$ErrorActionPreference = 'Stop'\n"));
        assert!(ps.contains("\n$userData = 'C:\\Users\\o''brien\\AppData\\Local\\Google\\Chrome\\User Data'\n$profileDir = 'Profile 1'\n\n# 1) app_bound key"));
        assert!(ps.ends_with("Write-Host 'OK'\ntry { Stop-Transcript | Out-Null } catch {}\n"));
        assert!(PS_INNER_CNG.contains("\"Google Chromekey1\""));
    }

    #[test]
    fn v20_cookie() {
        let enc = unhex("763230aabbccddeeff00112233445574ad115672fb7b6816931094c39ed7fc8bccc30be3e2b461c64adc5128c95d07f329aa480bbf8c87891ac835250db7714abcf9166f6a3fe70fac559158874e5c73");
        assert_eq!(decrypt_cookie_v20(&unhex(MASTER), &enc).as_deref(), Ok("xoxd-win%2Fcookie"));
        assert!(decrypt_cookie_v20(&unhex(MASTER), &enc[..enc.len() - 1]).is_err());
    }
}
