use crate::{
    dbq::{int, one_bound},
    http::{get_str, Q},
    state::AppState,
};
use bigdecimal::{BigDecimal, Signed, ToPrimitive, Zero};
use std::str::FromStr;

/// Range query parameters shared across Rails `CsvExportable::*` exporters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CsvRange {
    pub start_date: Option<i64>,
    pub end_date: Option<i64>,
    pub start_number: Option<i64>,
    pub end_number: Option<i64>,
}

impl CsvRange {
    pub fn from_query(q: &Q) -> Self {
        Self {
            start_date: parse_opt_i64(q, "start_date"),
            end_date: parse_opt_i64(q, "end_date"),
            start_number: parse_opt_i64(q, "start_number"),
            end_number: parse_opt_i64(q, "end_number"),
        }
    }
}

/// Parse an optional integer/BigDecimal query parameter (e.g., `"1700000000000"` or `"1700000000000.0"`).
pub fn parse_opt_i64(q: &Q, key: &str) -> Option<i64> {
    let raw = q.get(key)?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(n) = raw.parse::<i64>() {
        return Some(n);
    }
    BigDecimal::from_str(raw).ok()?.to_i64()
}

/// Rails `ExportContractTransactionsJob#extract_dates` / `ExportDaoDepositorsJob#extract_dates`:
/// `start_number` / `end_number` override `start_date` / `end_date` by looking up `blocks.timestamp`.
pub async fn extract_dao_dates(s: &AppState, range: &CsvRange) -> (Option<i64>, Option<i64>) {
    let mut start_date = range.start_date;
    let mut end_date = range.end_date;
    if let Some(sn) = range.start_number {
        start_date = one_bound(
            s,
            "SELECT timestamp FROM blocks WHERE number = $1 LIMIT 1",
            &[int(sn)],
        )
        .await
        .and_then(|r| get_str(&r, "timestamp").parse::<i64>().ok());
    }
    if let Some(en) = range.end_number {
        end_date = one_bound(
            s,
            "SELECT timestamp FROM blocks WHERE number = $1 LIMIT 1",
            &[int(en)],
        )
        .await
        .and_then(|r| get_str(&r, "timestamp").parse::<i64>().ok());
    }
    (start_date, end_date)
}

pub fn parse_big_decimal(v: &str) -> BigDecimal {
    BigDecimal::from_str(v.trim()).unwrap_or_else(|_| BigDecimal::from(0))
}

fn plain_rails_decimal(bd: &BigDecimal) -> String {
    let s = bd.normalized().to_plain_string();
    if s.contains('.') {
        s
    } else {
        format!("{s}.0")
    }
}

fn format_fixed(bd: &BigDecimal, places: usize) -> String {
    let rounded = bd.round(places as i64);
    let s = rounded.to_plain_string();
    let (neg, unsigned) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.as_str()),
    };
    let (int_part, frac_part) = match unsigned.split_once('.') {
        Some((i, f)) => (i, f),
        None => (unsigned, ""),
    };
    let body = if places == 0 {
        int_part.to_string()
    } else if frac_part.len() >= places {
        format!("{int_part}.{}", &frac_part[..places])
    } else {
        format!(
            "{int_part}.{frac_part}{}",
            "0".repeat(places - frac_part.len())
        )
    };
    if neg && body.bytes().any(|b| b != b'0' && b != b'.') {
        format!("-{body}")
    } else {
        body
    }
}

/// Exact equivalent of Rails `CkbUtils.shannon_to_byte(BigDecimal(v)).to_s("F")`.
pub fn shannon_bd_to_ckb(shannon: &BigDecimal) -> String {
    let divisor = BigDecimal::from(100_000_000i64);
    plain_rails_decimal(&(shannon / divisor))
}

pub fn shannon_to_ckb(v: &str) -> String {
    shannon_bd_to_ckb(&parse_big_decimal(v))
}

/// Exact equivalent of Rails `CsvExportable::BaseExporter#parse_udt_amount(amount, decimal)`.
pub fn parse_udt_amount(amount: &BigDecimal, decimal: i32) -> String {
    let dec = decimal.max(0);
    let scale_str = format!("1{}", "0".repeat(dec as usize));
    let divisor = BigDecimal::from_str(&scale_str).unwrap_or_else(|_| BigDecimal::from(1));
    let result = amount / divisor;

    if dec > 20 {
        let r20 = result.round(20);
        return format!("{}...", format_fixed(&r20, 2));
    }

    let threshold = BigDecimal::from_str("0.000001").unwrap();
    let plain = plain_rails_decimal(&result);
    if plain.len() >= 16 || result < threshold {
        return format_fixed(&result, dec as usize);
    }

    plain
}

/// Exact equivalent of Rails `CsvExportable::BaseExporter#transfer_method(amount_in, amount_out)`.
pub fn transfer_method(
    amount_in: Option<&BigDecimal>,
    amount_out: Option<&BigDecimal>,
) -> &'static str {
    let zero = BigDecimal::from(0);
    let in_val = amount_in.unwrap_or(&zero);
    let out_val = amount_out.unwrap_or(&zero);
    let change = out_val - in_val;
    if !change.is_zero() {
        return if change.is_negative() {
            "PAYMENT SENT"
        } else {
            "PAYMENT RECEIVED"
        };
    }
    if amount_in.is_some_and(|v| v.is_zero()) {
        if amount_out.is_none() {
            "PAYMENT BURN"
        } else {
            "PAYMENT SEND"
        }
    } else {
        "PAYMENT MINT"
    }
}

/// Exact equivalent of Rails `CsvExportable::BaseExporter#build_ckb_data`.
pub struct TransferRowData {
    pub token_in: String,
    pub token_out: String,
    pub balance_diff: String,
    pub method: &'static str,
}

pub fn build_ckb_data(
    capacity_in: Option<&BigDecimal>,
    capacity_out: Option<&BigDecimal>,
) -> TransferRowData {
    let zero = BigDecimal::from(0);
    let method = transfer_method(capacity_in, capacity_out);
    let diff = (capacity_out.unwrap_or(&zero) - capacity_in.unwrap_or(&zero)).abs();
    TransferRowData {
        token_in: capacity_in
            .map(shannon_bd_to_ckb)
            .unwrap_or_else(|| "/".into()),
        token_out: capacity_out
            .map(shannon_bd_to_ckb)
            .unwrap_or_else(|| "/".into()),
        balance_diff: shannon_bd_to_ckb(&diff),
        method,
    }
}

/// Exact equivalent of Rails `CsvExportable::BaseExporter#build_udt_data`.
pub fn build_udt_data(
    amount_in: Option<&BigDecimal>,
    amount_out: Option<&BigDecimal>,
    decimal: Option<i32>,
) -> TransferRowData {
    let zero = BigDecimal::from(0);
    let method = transfer_method(amount_in, amount_out);
    let diff = (amount_out.unwrap_or(&zero) - amount_in.unwrap_or(&zero)).abs();
    if let Some(dec) = decimal {
        TransferRowData {
            token_in: amount_in
                .map(|a| parse_udt_amount(a, dec))
                .unwrap_or_else(|| "/".into()),
            token_out: amount_out
                .map(|a| parse_udt_amount(a, dec))
                .unwrap_or_else(|| "/".into()),
            balance_diff: parse_udt_amount(&diff, dec),
            method,
        }
    } else {
        let fmt_raw = |bd: &BigDecimal| format!("{} (raw)", bd.normalized().to_plain_string());
        TransferRowData {
            token_in: amount_in.map(fmt_raw).unwrap_or_else(|| "/".into()),
            token_out: amount_out.map(fmt_raw).unwrap_or_else(|| "/".into()),
            balance_diff: fmt_raw(&diff),
            method,
        }
    }
}

/// Exact equivalent of Rails `CkbUtils.parse_omiga_inscription_data(hex_data)[:mint_limit]`:
/// reverse raw bytes (little-endian unsigned integer) and emit decimal string.
pub fn parse_omiga_mint_limit(hex_data: &str) -> String {
    let raw = hex_data.trim().strip_prefix("0x").unwrap_or(hex_data.trim());
    let Ok(bytes) = hex::decode(raw) else {
        return "0".into();
    };
    if bytes.is_empty() {
        return "0".into();
    }
    // Arbitrary-precision little-endian byte array to decimal string.
    let mut digits: Vec<u8> = vec![0];
    for &b in bytes.iter().rev() {
        let mut carry = b as u32;
        for d in &mut digits {
            let v = (*d as u32) * 256 + carry;
            *d = (v % 10) as u8;
            carry = v / 10;
        }
        while carry > 0 {
            digits.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    while digits.len() > 1 && *digits.last().unwrap() == 0 {
        digits.pop();
    }
    digits
        .into_iter()
        .rev()
        .map(|d| (b'0' + d) as char)
        .collect()
}

pub fn date_utc_ms(ts_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ts_ms)
        .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

pub fn udt_token_label(published: bool, symbol: &str, type_hash: &str) -> String {
    if published {
        symbol.to_string()
    } else {
        let tail = if type_hash.len() >= 4 {
            &type_hash[type_hash.len() - 4..]
        } else {
            type_hash
        };
        format!("Unknown Token #{tail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shannon_to_ckb_matches_rails_bigdecimal() {
        assert_eq!(shannon_to_ckb("0"), "0.0");
        assert_eq!(shannon_to_ckb("100000000"), "1.0");
        assert_eq!(shannon_to_ckb("100000000.0"), "1.0");
        assert_eq!(shannon_to_ckb("63419583968"), "634.19583968");
        assert_eq!(shannon_to_ckb("1000"), "0.00001");
        assert_eq!(shannon_to_ckb("-50000000"), "-0.5");
    }

    #[test]
    fn parse_udt_amount_matches_rails_base_exporter() {
        assert_eq!(parse_udt_amount(&BigDecimal::from(100_000_000i64), 8), "1.0");
        assert_eq!(parse_udt_amount(&BigDecimal::from(1i64), 8), "0.00000001");
        assert_eq!(parse_udt_amount(&BigDecimal::from(0i64), 8), "0.00000000");
        assert_eq!(parse_udt_amount(&BigDecimal::from(0i64), 0), "0");
        assert_eq!(parse_udt_amount(&BigDecimal::from(12345i64), 2), "123.45");
        let huge = BigDecimal::from_str("123456789000000000000000").unwrap();
        assert_eq!(parse_udt_amount(&huge, 21), "123.46...");
    }

    #[test]
    fn transfer_method_matches_rails() {
        let z = BigDecimal::from(0);
        let ten = BigDecimal::from(10);
        let twenty = BigDecimal::from(20);
        assert_eq!(transfer_method(Some(&twenty), Some(&ten)), "PAYMENT SENT");
        assert_eq!(transfer_method(Some(&ten), Some(&twenty)), "PAYMENT RECEIVED");
        assert_eq!(transfer_method(None, Some(&ten)), "PAYMENT RECEIVED");
        assert_eq!(transfer_method(Some(&ten), None), "PAYMENT SENT");
        assert_eq!(transfer_method(Some(&z), None), "PAYMENT BURN");
        assert_eq!(transfer_method(Some(&z), Some(&z)), "PAYMENT SEND");
        assert_eq!(transfer_method(Some(&ten), Some(&ten)), "PAYMENT MINT");
        assert_eq!(transfer_method(None, Some(&z)), "PAYMENT MINT");
    }

    #[test]
    fn parse_omiga_mint_limit_decodes_le_uint() {
        assert_eq!(
            parse_omiga_mint_limit("0x00e40b54020000000000000000000000"),
            "10000000000"
        );
        assert_eq!(parse_omiga_mint_limit("0x01"), "1");
        assert_eq!(parse_omiga_mint_limit("0x"), "0");
    }

    #[test]
    fn csv_range_parses_int_and_decimal_strings() {
        let mut q = Q::new();
        q.insert("start_date".into(), "1700000000000".into());
        q.insert("end_date".into(), "1700086399999.0".into());
        q.insert("start_number".into(), "100".into());
        q.insert("end_number".into(), "".into());
        let r = CsvRange::from_query(&q);
        assert_eq!(r.start_date, Some(1700000000000));
        assert_eq!(r.end_date, Some(1700086399999));
        assert_eq!(r.start_number, Some(100));
        assert_eq!(r.end_number, None);
    }
}
