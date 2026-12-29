//! Resource quantities, such as `500m` or `16Gi`.

use std::cmp::Ordering;

use kube_quantity::ParsedQuantity;

const BINARY_UNITS: [&str; 6] = ["Ki", "Mi", "Gi", "Ti", "Pi", "Ei"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quantity {
    /// As received.
    pub text: Box<str>,
    amount: ParsedQuantity,
}

impl Quantity {
    pub fn parse(text: &str) -> Option<Self> {
        Some(Self {
            amount: ParsedQuantity::try_from(text).ok()?,
            text: text.into(),
        })
    }

    /// An amount in a binary unit, in the largest one that keeps it at 1 or
    /// more. `None` if that is how it was received, or for any other quantity.
    pub fn readable(&self) -> Option<String> {
        let (number, unit) = BINARY_UNITS.iter().enumerate().find_map(|(index, unit)| {
            let number: f64 = self.text.strip_suffix(unit)?.parse().ok()?;
            Some((number, index))
        })?;
        let (mut number, mut unit) = (number, unit);
        while number.abs() >= 1024. && unit + 1 < BINARY_UNITS.len() {
            number /= 1024.;
            unit += 1;
        }
        let number = format!("{number:.1}");
        let number = number.strip_suffix(".0").unwrap_or(&number);
        let text = format!("{number}{}", BINARY_UNITS[unit]);
        (text != *self.text).then_some(text)
    }

    pub fn compare(&self, other: &Self) -> Ordering {
        self.amount.cmp(&other.amount)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(texts: [&'static str; 3]) -> [&'static str; 3] {
        let mut texts = texts;
        texts.sort_by(|a, b| {
            let parse = |text| Quantity::parse(text).unwrap();
            parse(a).compare(&parse(b))
        });
        texts
    }

    #[test]
    fn quantities_order_by_amount() {
        assert_eq!(
            sorted(["32617988Ki", "64Gi", "16Gi"]),
            ["16Gi", "32617988Ki", "64Gi"]
        );
        assert_eq!(sorted(["16", "8", "3920m"]), ["3920m", "8", "16"]);
    }

    #[test]
    fn only_binary_units_are_made_readable() {
        let readable = |text| Quantity::parse(text).unwrap().readable();
        assert_eq!(readable("32617988Ki").as_deref(), Some("31.1Gi"));
        assert_eq!(readable("16777216Ki").as_deref(), Some("16Gi"));
        for text in ["16Gi", "512Ki", "8", "3920m", "110"] {
            assert_eq!(readable(text), None, "{text}");
        }
    }

    #[test]
    fn other_text_is_not_a_quantity() {
        assert_eq!(Quantity::parse("shown"), None);
        assert_eq!(Quantity::parse(""), None);
    }
}
