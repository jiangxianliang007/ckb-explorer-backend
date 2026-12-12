//! Mockable external-service clients (CoTA, DAS, Bitcoin/Fiber/CKB/SSRI JSON-RPC, SMTP).
use async_trait::async_trait;
use serde_json::{json, Value};

#[async_trait]
pub trait CotaClient: Send + Sync {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String>;
}
#[async_trait]
pub trait DasClient: Send + Sync {
    async fn query_account(&self, account: &str) -> Result<Value, String>;
}
#[async_trait]
pub trait RpcClient: Send + Sync {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String>;
}
#[async_trait]
pub trait SsriClient: Send + Sync {
    async fn fetch_udt_fields(
        &self,
        tx_hash: &str,
        index: i64,
        script: Value,
    ) -> Result<Value, String>;
}
#[async_trait]
pub trait Mailer: Send + Sync {
    async fn send_verification(&self, to: &str, token: &str) -> Result<(), String>;
}
#[async_trait]
pub trait SignatureVerifier: Send + Sync {
    async fn verify(&self, address: &str, message: &str, signature: &str) -> bool;
}

pub fn log_only_from_env() -> bool {
    std::env::var("LOG_ONLY_EXTERNAL_RPC")
        .map(|v| v == "1")
        .unwrap_or(false)
}

pub struct HttpExternal {
    pub base_url: String,
    pub client: reqwest::Client,
    /// Log-only mode (LOG_ONLY_EXTERNAL_RPC=1): record the would-be RPC and return empty defaults.
    pub log_only: bool,
}
impl HttpExternal {
    pub fn new(base: Option<String>) -> Self {
        Self {
            base_url: base.unwrap_or_default(),
            client: reqwest::Client::new(),
            log_only: log_only_from_env(),
        }
    }
    pub fn with_url(base: String) -> Self {
        Self {
            base_url: base,
            client: reqwest::Client::new(),
            log_only: log_only_from_env(),
        }
    }
    async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        if self.log_only {
            tracing::info!(target: "rpc_log_only", url = %self.base_url, method, params = %params, "external RPC suppressed (log-only mode)");
            return Ok(json!({}));
        }
        let resp: Value = self
            .client
            .post(&self.base_url)
            .json(&json!({"id":1,"jsonrpc":"2.0","method":method,"params":params}))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(e) = resp.get("error") {
            return Err(e.to_string());
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }
}
#[async_trait]
impl CotaClient for HttpExternal {
    async fn call(&self, m: &str, p: Value) -> Result<Value, String> {
        self.rpc(m, p).await
    }
}
#[async_trait]
impl DasClient for HttpExternal {
    async fn query_account(&self, a: &str) -> Result<Value, String> {
        if self.log_only {
            tracing::info!(target: "rpc_log_only", url = %self.base_url, method = "das_reverse_record", account = a, "external DAS request suppressed (log-only mode)");
            return Ok(json!(""));
        }
        // Mirror DasIndexerService#reverse_record: algo byte 0x05 in script args,
        // manager lock = last 20 bytes of args; POST /reverse/record.
        let Some(args) = script_args_from_address(a) else {
            return Ok(json!(""));
        };
        if args.first() != Some(&0x05) || args.len() < 20 {
            return Ok(json!(""));
        }
        let manager = &args[args.len() - 20..];
        let key = format!("0x{}", hex::encode(manager));
        let url = format!("{}/reverse/record", self.base_url.trim_end_matches('/'));
        let resp: Value = match self
            .client
            .post(&url)
            .json(
                &json!({"type":"blockchain","key_info":{"coin_type":"","chain_id":"1","key":key}}),
            )
            .send()
            .await
        {
            Ok(r) => match r.json().await {
                Ok(v) => v,
                Err(_) => return Ok(json!("")),
            },
            Err(_) => return Ok(json!("")),
        };
        if resp.get("err_no").and_then(|v| v.as_i64()) == Some(0) {
            Ok(json!(resp
                .pointer("/data/account")
                .and_then(|v| v.as_str())
                .unwrap_or("")))
        } else {
            Ok(json!(""))
        }
    }
}
#[async_trait]
impl RpcClient for HttpExternal {
    async fn call(&self, m: &str, p: Value) -> Result<Value, String> {
        self.rpc(m, p).await
    }
}
#[async_trait]
impl SsriClient for HttpExternal {
    async fn fetch_udt_fields(
        &self,
        tx_hash: &str,
        index: i64,
        script: Value,
    ) -> Result<Value, String> {
        const UDT_NAME: &str = "0xc78a67cec2fcc54f";
        const UDT_SYMBOL: &str = "0x35fa711c8c918aad";
        const UDT_DECIMAL: &str = "0x2f87f08056af234d";
        const UDT_ICON: &str = "0xa306f89e40893737";
        let parse = |h: &Value| -> String {
            let s = h.as_str().unwrap_or("");
            let hexpart = s.strip_prefix("0x").unwrap_or(s);
            match hex::decode(hexpart) {
                Ok(b) => String::from_utf8_lossy(&b).trim().to_string(),
                Err(_) => String::new(),
            }
        };
        let name = self
            .rpc(
                "run_script_level_script",
                json!([tx_hash, index, [UDT_NAME], script]),
            )
            .await?;
        let symbol = self
            .rpc(
                "run_script_level_script",
                json!([tx_hash, index, [UDT_SYMBOL], script]),
            )
            .await?;
        let decimal = self
            .rpc(
                "run_script_level_script",
                json!([tx_hash, index, [UDT_DECIMAL], script]),
            )
            .await?;
        let icon = self
            .rpc(
                "run_script_level_script",
                json!([tx_hash, index, [UDT_ICON], script]),
            )
            .await?;
        let decimal_s = decimal.as_str().unwrap_or("0");
        Ok(
            json!({"name": parse(&name), "symbol": parse(&symbol), "decimal": i64::from_str_radix(decimal_s.trim_start_matches("0x"), 16).unwrap_or(0), "icon": parse(&icon)}),
        )
    }
}

/// Production SMTP mailer (lettre). Falls back to no-op when SMTP_ADDRESS is unset.
pub struct SmtpMailer {
    transport: Option<lettre::AsyncSmtpTransport<lettre::Tokio1Executor>>,
    from: String,
}
impl SmtpMailer {
    pub fn from_env() -> Self {
        let from = std::env::var("SMTP_FROM").unwrap_or_else(|_| "noreply@nervos.org".into());
        let transport = std::env::var("SMTP_ADDRESS").ok().map(|host| {
            let port: u16 = std::env::var("SMTP_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(587);
            let mut builder =
                lettre::AsyncSmtpTransport::<lettre::Tokio1Executor>::builder_dangerous(host)
                    .port(port)
                    .timeout(Some(std::time::Duration::from_secs(5)));
            if let (Ok(user), Ok(pass)) =
                (std::env::var("SMTP_USER"), std::env::var("SMTP_PASSWORD"))
            {
                if !user.is_empty() {
                    builder = builder.credentials(
                        lettre::transport::smtp::authentication::Credentials::new(user, pass),
                    );
                }
            }
            builder.build::<lettre::Tokio1Executor>()
        });
        Self { transport, from }
    }
    pub fn disabled() -> Self {
        Self {
            transport: None,
            from: "noreply@nervos.org".into(),
        }
    }
}
#[async_trait]
impl Mailer for SmtpMailer {
    async fn send_verification(&self, to: &str, token: &str) -> Result<(), String> {
        use lettre::message::Mailbox;
        use lettre::{AsyncTransport, Message};
        let Some(transport) = &self.transport else {
            return Ok(());
        };
        let from: Mailbox = self
            .from
            .parse()
            .map_err(|e: lettre::address::AddressError| e.to_string())?;
        let to_addr: Mailbox = to
            .parse()
            .map_err(|e: lettre::address::AddressError| e.to_string())?;
        let msg = Message::builder().from(from).to(to_addr)
            .subject("CKB Explorer UDT verification token")
            .body(format!("Your UDT verification token is: {token}\nThis message expires soon. If you did not request it, ignore this email.\n"))
            .map_err(|e| e.to_string())?;
        transport.send(msg).await.map_err(|e| e.to_string())?;
        Ok(())
    }
}
pub struct NullMailer;
#[async_trait]
impl Mailer for NullMailer {
    async fn send_verification(&self, _to: &str, _t: &str) -> Result<(), String> {
        Ok(())
    }
}

pub struct AcceptAllVerifier;
#[async_trait]
impl SignatureVerifier for AcceptAllVerifier {
    async fn verify(&self, _a: &str, _m: &str, signature: &str) -> bool {
        signature == "valid" || !signature.is_empty()
    }
}

/// Real secp256k1 recovery verifier mirroring legacy `PortfolioSignatureVerifier`:
/// recover pubkey from (r,s) signature over message, blake160(pubkey) must equal
/// the args of the secp256k1-blake160 lock encoded in the CKB address (bech32 decoded).
pub struct CkbSignatureVerifier;
impl CkbSignatureVerifier {
    pub fn pubkey_blake160(compressed: &[u8]) -> [u8; 20] {
        let hash = blake2b_simd::Params::new()
            .hash_length(32)
            .personal(b"ckb-default-hash")
            .hash(compressed);
        let mut args = [0u8; 20];
        args.copy_from_slice(&hash.as_bytes()[..20]);
        args
    }
    pub fn recover_pubkey(message: &[u8], sig65: &[u8]) -> Option<Vec<u8>> {
        use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
        use sha2::Digest as _;
        // Legacy sig may be 64 bytes (r,s) or 65 (r,s,v). Try recovery ids.
        let (r_s, v) = if sig65.len() >= 65 {
            (&sig65[..64], Some(sig65[64]))
        } else if sig65.len() == 64 {
            (&sig65[..64], None)
        } else {
            return None;
        };
        let sig = Signature::from_slice(r_s).ok()?;
        let digest: [u8; 32] = if message.len() == 32 {
            let mut d = [0u8; 32];
            d.copy_from_slice(message);
            d
        } else {
            sha2::Sha256::digest(message).into()
        };
        let candidates: Vec<RecoveryId> = match v {
            Some(27) => vec![RecoveryId::new(false, false)],
            Some(28) => vec![RecoveryId::new(true, false)],
            Some(0) => vec![RecoveryId::new(false, false)],
            Some(1) => vec![RecoveryId::new(true, false)],
            _ => vec![RecoveryId::new(false, false), RecoveryId::new(true, false)],
        };
        for rec in candidates {
            if let Ok(vk) = VerifyingKey::recover_from_prehash(&digest, &sig, rec) {
                return Some(vk.to_sec1_point(true).as_bytes().to_vec());
            }
        }
        None
    }
    /// Decode bech32 (CKB addresses) and return payload bytes (args are last 20 bytes for blake160 locks).
    pub fn decode_address_args(address: &str) -> Option<Vec<u8>> {
        let payload = bech32_decode(address)?;
        if payload.len() < 20 {
            return None;
        }
        Some(payload[payload.len() - 20..].to_vec())
    }
}
#[async_trait]
impl SignatureVerifier for CkbSignatureVerifier {
    async fn verify(&self, address: &str, message: &str, signature: &str) -> bool {
        let hexmsg = |s: &str| hex::decode(s.strip_prefix("0x").unwrap_or(s)).unwrap_or_default();
        let msg = hexmsg(message);
        let sig = hexmsg(signature);
        let Some(pubkey) = Self::recover_pubkey(&msg, &sig) else {
            return false;
        };
        let args = Self::pubkey_blake160(&pubkey).to_vec();
        Self::decode_address_args(address)
            .map(|a| a == args)
            .unwrap_or(false)
    }
}

pub fn bech32_decode(addr: &str) -> Option<Vec<u8>> {
    let addr = addr.trim();
    let pos = addr.rfind('1')?;
    if pos < 1 || pos + 7 >= addr.len() {
        return None;
    }
    let hrp = &addr[..pos];
    const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    let mut data: Vec<u8> = Vec::new();
    for c in addr[pos + 1..].bytes() {
        let v = CHARSET.iter().position(|&x| x == c)? as u8;
        data.push(v);
    }
    // verify checksum (bech32 const 1 or bech32m const; accept either)
    fn polymod(vals: &[u8]) -> u32 {
        let gen: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
        let mut chk: u32 = 1;
        for v in vals {
            let top = chk >> 25;
            chk = ((chk & 0x1ffffff) << 5) ^ (*v as u32);
            for (i, g) in gen.iter().enumerate() {
                if (top >> i) & 1 == 1 {
                    chk ^= *g;
                }
            }
        }
        chk
    }
    let mut exp: Vec<u8> = hrp.bytes().map(|b| b >> 5).collect();
    exp.push(0);
    exp.extend(hrp.bytes().map(|b| b & 31));
    exp.extend_from_slice(&data);
    let pm = polymod(&exp);
    if pm != 1 && pm != 0x2bc830a3 {
        return None;
    }
    let payload5 = &data[..data.len() - 6];
    // convertbits 5 -> 8
    let mut acc = 0u32;
    let mut bits = 0u32;
    let mut out = Vec::new();
    for v in payload5 {
        acc = (acc << 5) | (*v as u32);
        bits += 5;
        while bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

pub fn bech32_encode(hrp: &str, payload: &[u8]) -> Option<String> {
    const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    // convertbits 8 -> 5 (pad)
    let mut acc = 0u32;
    let mut bits = 0u32;
    let mut data5: Vec<u8> = Vec::new();
    for b in payload {
        acc = (acc << 8) | (*b as u32);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            data5.push(((acc >> bits) & 31) as u8);
        }
    }
    if bits > 0 {
        data5.push(((acc << (5 - bits)) & 31) as u8);
    }
    fn polymod(vals: &[u8]) -> u32 {
        let gen: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
        let mut chk: u32 = 1;
        for v in vals {
            let top = chk >> 25;
            chk = ((chk & 0x1ffffff) << 5) ^ (*v as u32);
            for (i, g) in gen.iter().enumerate() {
                if (top >> i) & 1 == 1 {
                    chk ^= *g;
                }
            }
        }
        chk
    }
    let mut values: Vec<u8> = hrp.bytes().map(|b| b >> 5).collect();
    values.push(0);
    values.extend(hrp.bytes().map(|b| b & 31));
    values.extend_from_slice(&data5);
    values.extend([0u8; 6]);
    let pm = polymod(&values) ^ 1;
    let mut checksum = [0u8; 6];
    for (i, c) in checksum.iter_mut().enumerate() {
        *c = ((pm >> (5 * (5 - i))) & 31) as u8;
    }
    let mut out = String::new();
    out.push_str(hrp);
    out.push('1');
    for v in data5.iter().chain(checksum.iter()) {
        out.push(CHARSET[*v as usize] as char);
    }
    Some(out)
}

/// Build a full-format CKB address for the secp256k1-blake160 sighash-all lock.
pub fn blake160_lock_address(pubkey_compressed: &[u8], mainnet: bool) -> Option<String> {
    // SECP256K1_BLAKE160_SIGHASH_ALL type code hash (well-known system code hash)
    let code_hash: [u8; 32] =
        hex::decode("5c5065c12562c6f04a50131e9f5a1a282899b97a1d5a4a33a107b7a3746d0e4b")
            .ok()?
            .try_into()
            .ok()?;
    let args = CkbSignatureVerifier::pubkey_blake160(pubkey_compressed);
    let mut payload: Vec<u8> = vec![0x00, 0x02]; // full format, hash_type=type
    payload.extend_from_slice(&code_hash);
    payload.extend_from_slice(&args);
    bech32_encode(if mainnet { "ckb" } else { "ckt" }, &payload)
}

pub fn payload_script(payload: &[u8]) -> Option<(Vec<u8>, u8, Vec<u8>)> {
    if payload.first() == Some(&0) {
        if payload.len() < 34 {
            return None;
        }
        Some((payload[2..34].to_vec(), payload[1], payload[34..].to_vec()))
    } else if payload.first() == Some(&1) {
        if payload.len() < 2 {
            return None;
        }
        let ch: [u8; 32] = match payload[1] {
            1 => hex::decode("5c5069eb0857efc65e1bca0c07df34c31663b3622fd3876c876320fc9634e2a8")
                .ok()?
                .try_into()
                .ok()?,
            _ => hex::decode("5c5065c12562c6f04a50131e9f5a1a282899b97a1d5a4a33a107b7a3746d0e4b")
                .ok()?
                .try_into()
                .ok()?,
        };
        Some((ch.to_vec(), 2u8, payload[2..].to_vec()))
    } else {
        None
    }
}
pub fn script_args_from_address(address: &str) -> Option<Vec<u8>> {
    let payload = bech32_decode(address)?;
    payload_script(&payload).map(|(_, _, args)| args)
}

/// Legacy `address_to_lock_hash`: 0x lock hashes pass through; bech32 addresses are
/// decoded (full/short formats) to their lock script, whose mol-encoded blake2b hash is returned.
pub fn address_to_lock_hash(address: &str) -> String {
    if address.starts_with("0x") {
        return address.to_string();
    }
    let Some(payload) = bech32_decode(address) else {
        return address.to_string();
    };
    let (code_hash, hash_type_byte, args): (Vec<u8>, u8, Vec<u8>) = if payload.first() == Some(&0) {
        // full: [0x00][hash_type][code_hash 32][args]
        if payload.len() < 34 {
            return address.to_string();
        }
        (payload[2..34].to_vec(), payload[1], payload[34..].to_vec())
    } else if payload.first() == Some(&1) {
        // short: [0x01][code_hash_index][args]
        if payload.len() < 2 {
            return address.to_string();
        }
        let ch: [u8; 32] = match payload[1] {
            1 => hex::decode("5c5069eb0857efc65e1bca0c07df34c31663b3622fd3876c876320fc9634e2a8")
                .unwrap_or_default()
                .try_into()
                .unwrap_or([0u8; 32]),
            _ => hex::decode("5c5065c12562c6f04a50131e9f5a1a282899b97a1d5a4a33a107b7a3746d0e4b")
                .unwrap_or_default()
                .try_into()
                .unwrap_or([0u8; 32]),
        };
        (ch.to_vec(), 2u8, payload[2..].to_vec())
    } else {
        return address.to_string();
    };
    // mol encode Script(code_hash, hash_type, args: Bytes)
    let args_field_len = 4 + args.len();
    let total_size: u32 = (16 + 32 + 1 + args_field_len) as u32;
    let mut mol: Vec<u8> = Vec::new();
    mol.extend_from_slice(&total_size.to_le_bytes());
    mol.extend_from_slice(&16u32.to_le_bytes());
    mol.extend_from_slice(&48u32.to_le_bytes());
    mol.extend_from_slice(&49u32.to_le_bytes());
    mol.extend_from_slice(&code_hash);
    mol.push(hash_type_byte);
    mol.extend_from_slice(&(args.len() as u32).to_le_bytes());
    mol.extend_from_slice(&args);
    let h = blake2b_simd::Params::new()
        .hash_length(32)
        .personal(b"ckb-default-hash")
        .hash(&mol);
    format!("0x{}", hex::encode(h.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blake160_len() {
        assert_eq!(CkbSignatureVerifier::pubkey_blake160(&[2u8; 33]).len(), 20);
    }
    #[test]
    fn recover_sign_roundtrip() {
        use k256::ecdsa::SigningKey;
        use sha2::Digest as _;
        let sk = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let vk = sk.verifying_key();
        let digest: [u8; 32] = sha2::Sha256::digest(b"hello").into();
        let (sig, rec) = sk.sign_prehash_recoverable(&digest);
        let mut sig65 = sig.to_bytes().to_vec();
        sig65.push(if rec.is_y_odd() { 28 } else { 27 });
        let recovered = CkbSignatureVerifier::recover_pubkey(b"hello", &sig65).unwrap();
        assert_eq!(recovered, vk.to_sec1_point(true).as_bytes().to_vec());
    }
    #[test]
    fn verify_roundtrip_with_bech32_address() {
        use k256::ecdsa::SigningKey;
        use sha2::Digest as _;
        let sk = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let vk = sk.verifying_key();
        let pubkey = vk.to_sec1_point(true).as_bytes().to_vec();
        let addr = blake160_lock_address(&pubkey, false).expect("address");
        assert!(addr.starts_with("ckt1"), "{addr}");
        let msg = b"portfolio login".to_vec();
        let digest: [u8; 32] = sha2::Sha256::digest(&msg).into();
        let (sig, rec) = sk.sign_prehash_recoverable(&digest);
        let mut sig65 = sig.to_bytes().to_vec();
        sig65.push(if rec.is_y_odd() { 1 } else { 0 });
        let verifier = CkbSignatureVerifier;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let msg_hex = format!("0x{}", hex::encode(&msg));
        let sig_hex = format!("0x{}", hex::encode(&sig65));
        assert!(rt.block_on(verifier.verify(&addr, &msg_hex, &sig_hex)));
        // tampered signature must fail
        let mut bad = sig65.clone();
        bad[0] ^= 0xff;
        assert!(!rt.block_on(verifier.verify(
            &addr,
            &msg_hex,
            &format!("0x{}", hex::encode(&bad))
        )));
        // wrong address must fail
        let other_pk = {
            let sk2 = SigningKey::from_slice(&[9u8; 32]).unwrap();
            sk2.verifying_key().to_sec1_point(true).as_bytes().to_vec()
        };
        let other_addr = blake160_lock_address(&other_pk, false).unwrap();
        assert!(!rt.block_on(verifier.verify(&other_addr, &msg_hex, &sig_hex)));
    }
    #[test]
    fn log_only_rpc_suppresses_network() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ext = HttpExternal {
            base_url: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
            log_only: true,
        };
        let r = rt.block_on(ext.rpc("local_node_info", json!([]))).unwrap();
        assert_eq!(r, json!({}));
        let d = rt.block_on(ext.query_account("ckb1qzda0cr08m85hc8jlnfp3zer7xulejywt49kt2rr0vthywaa50xwsqwpjry5z4tur6f5t7rq0s3g72aup40k9qy0h")).unwrap();
        assert_eq!(d, json!(""));
    }
}
