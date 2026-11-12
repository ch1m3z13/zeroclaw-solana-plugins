//! Exact, positive token amounts for hosted payments. No floating-point conversion.

use std::fmt;

pub const USDC_DECIMALS: u8 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmountError {
    InvalidDecimal,
    ExcessPrecision,
    Overflow,
    Zero,
}

impl fmt::Display for AmountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidDecimal => "amount must be an unsigned decimal string",
            Self::ExcessPrecision => "amount exceeds the token's decimal precision",
            Self::Overflow => "amount exceeds u64 base units",
            Self::Zero => "amount must be greater than zero",
        })
    }
}

impl std::error::Error for AmountError {}

/// A nonzero u64 base-unit amount paired with its explicit token precision.
///
/// Fields are private so callers cannot bypass validation. This is intentionally
/// separate from the legacy floating-point `PayRequest` API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExactAmount {
    base_units: u64,
    decimals: u8,
}

impl ExactAmount {
    /// Parse `digits` or `digits.digits`, without signs, whitespace, exponents,
    /// rounding, or separators. Excess fractional digits (even zeros) are rejected.
    pub fn parse(input: &str, decimals: u8) -> Result<Self, AmountError> {
        let (whole, fraction) = input.split_once('.').unwrap_or((input, ""));
        if whole.is_empty()
            || !whole.bytes().all(|b| b.is_ascii_digit())
            || !fraction.bytes().all(|b| b.is_ascii_digit())
            || (input.contains('.') && fraction.is_empty())
        {
            return Err(AmountError::InvalidDecimal);
        }
        if fraction.len() > usize::from(decimals) {
            return Err(AmountError::ExcessPrecision);
        }

        // Accumulate digits instead of computing 10^decimals: even a token with
        // precision >19 can represent a small base-unit amount within u64.
        let mut base_units = 0u64;
        for digit in whole.bytes().chain(fraction.bytes()) {
            base_units = base_units
                .checked_mul(10)
                .and_then(|n| n.checked_add(u64::from(digit - b'0')))
                .ok_or(AmountError::Overflow)?;
        }
        for _ in fraction.len()..usize::from(decimals) {
            base_units = base_units.checked_mul(10).ok_or(AmountError::Overflow)?;
        }
        Self::from_base_units(base_units, decimals)
    }

    pub fn from_base_units(base_units: u64, decimals: u8) -> Result<Self, AmountError> {
        if base_units == 0 {
            return Err(AmountError::Zero);
        }
        Ok(Self {
            base_units,
            decimals,
        })
    }

    pub fn base_units(self) -> u64 {
        self.base_units
    }

    pub fn decimals(self) -> u8 {
        self.decimals
    }

    /// Canonical Solana Pay decimal: no exponent or redundant leading/trailing
    /// zeros, and no decimal point for integral values.
    pub fn to_decimal_string(self) -> String {
        let mut digits = self.base_units.to_string();
        let decimals = usize::from(self.decimals);
        if decimals == 0 {
            return digits;
        }
        if digits.len() <= decimals {
            digits = format!("{}{}", "0".repeat(decimals + 1 - digits.len()), digits);
        }
        digits.insert(digits.len() - decimals, '.');
        digits
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

impl fmt::Display for ExactAmount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_decimal_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_usdc_exactly_and_formats_canonically() {
        for (input, units, canonical) in [
            ("1", 1_000_000, "1"),
            ("0.000001", 1, "0.000001"),
            ("00012.340000", 12_340_000, "12.34"),
            ("0.1", 100_000, "0.1"),
            ("18446744073709.551615", u64::MAX, "18446744073709.551615"),
        ] {
            let amount = ExactAmount::parse(input, USDC_DECIMALS).unwrap();
            assert_eq!(amount.base_units(), units);
            assert_eq!(amount.decimals(), 6);
            assert_eq!(amount.to_decimal_string(), canonical);
            assert_eq!(amount.to_string(), canonical);
        }
    }

    #[test]
    fn rejects_invalid_decimal_syntax() {
        for input in [
            "", " ", " 1", "1 ", "+1", "-1", "1e6", "NaN", "inf", ".1", "1.", "1.2.3", "1,000",
            "１",
        ] {
            assert_eq!(
                ExactAmount::parse(input, 6),
                Err(AmountError::InvalidDecimal),
                "{input:?}"
            );
        }
    }

    #[test]
    fn rejects_zero_excess_precision_and_overflow() {
        for input in ["0", "000", "0.000000"] {
            assert_eq!(ExactAmount::parse(input, 6), Err(AmountError::Zero));
        }
        for input in ["0.0000001", "1.0000000"] {
            assert_eq!(
                ExactAmount::parse(input, 6),
                Err(AmountError::ExcessPrecision)
            );
        }
        for input in [
            "18446744073709.551616",
            "18446744073710",
            "999999999999999999999999999999",
        ] {
            assert_eq!(ExactAmount::parse(input, 6), Err(AmountError::Overflow));
        }
        assert_eq!(ExactAmount::from_base_units(0, 6), Err(AmountError::Zero));
    }

    #[test]
    fn supports_explicit_precision_without_scale_overflow() {
        assert_eq!(
            ExactAmount::parse("18446744073709551615", 0)
                .unwrap()
                .base_units(),
            u64::MAX
        );
        assert_eq!(
            ExactAmount::parse("1.0", 0),
            Err(AmountError::ExcessPrecision)
        );
        for decimals in [0, 6, 9, 19, 20, 255] {
            for units in [1, 10, 100_000, u64::MAX] {
                let amount = ExactAmount::from_base_units(units, decimals).unwrap();
                assert_eq!(
                    ExactAmount::parse(&amount.to_decimal_string(), decimals),
                    Ok(amount)
                );
            }
        }
    }
}
