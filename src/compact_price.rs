//! Opt-in UI price labels. Never used by numerical calculations.
use rusqlite::{Connection, functions::FunctionFlags, types::ValueRef};

pub(crate) fn register(db: &Connection) -> rusqlite::Result<()> {
    db.create_scalar_function(
        "spark_price",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let value = match ctx.get_raw(0) {
                ValueRef::Integer(n) => Some(n as f64),
                ValueRef::Real(n) => Some(n),
                ValueRef::Text(s) => std::str::from_utf8(s).ok().and_then(|s| s.parse().ok()),
                _ => None,
            };
            Ok(value.filter(|n| n.is_finite()).map_or_else(|| "—".into(), format))
        },
    )
}

fn format(n: f64) -> String {
    let prefix = if n < 0.0 { "$-" } else { "$" };
    let n = n.abs();
    if n == 0.0 {
        return "$0".into();
    }
    if n >= 10.0 {
        let fixed = format!("{n:.2}");
        let (whole, cents) = fixed.split_once('.').unwrap_or((&fixed, "00"));
        let mut result = String::from(prefix);
        for (i, c) in whole.chars().enumerate() {
            if i > 0 && (whole.len() - i) % 3 == 0 {
                result.push(',');
            }
            result.push(c);
        }
        result.push('.');
        result.push_str(cents);
        return result;
    }

    // Four significant digits; determine the exponent after rounding.
    let scientific = format!("{n:.3e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("finite decimal");
    let exponent: i32 = exponent.parse().expect("decimal exponent");
    if exponent >= -4 {
        let decimals = (3 - exponent).max(0) as usize;
        let fixed = format!("{n:.decimals$}");
        let label = if decimals > 0 {
            fixed.trim_end_matches('0').trim_end_matches('.')
        } else {
            &fixed
        };
        return format!("{prefix}{label}");
    }

    // $0.0₄3939 = $0.00003939. The subscript counts all leading
    // fractional zeros, not extra zeros. Multi-digit counts also work.
    let zeros: String = (-exponent - 1)
        .to_string()
        .bytes()
        .map(|d| char::from_u32(0x2080 + (d - b'0') as u32).unwrap())
        .collect();
    let digits = mantissa.trim_end_matches('0').trim_end_matches('.').replace('.', "");
    format!("{prefix}0.0{zeros}{digits}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_only_price_labels() {
        let db = Connection::open_in_memory().unwrap();
        register(&db).unwrap();
        for (n, expected) in [
            (3.939e-5, "$0.0₄3939"),
            (1.18e-6, "$0.0₅118"),
            (1e-12, "$0.0₁₁1"),
            (9.9999e-5, "$0.0001"),
            (0.0212522, "$0.02125"),
            (1.212, "$1.212"),
            (49_240.125, "$49,240.12"),
            (0.0, "$0"),
        ] {
            let label: String = db.query_row("SELECT spark_price(?1)", [n], |r| r.get(0)).unwrap();
            assert_eq!(label, expected);
        }
        let missing: String = db.query_row("SELECT spark_price(NULL)", [], |r| r.get(0)).unwrap();
        assert_eq!(missing, "—");
    }
}
