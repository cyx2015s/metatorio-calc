//! Fluid identity follows the finite temperature declared by a prototype or a user.
//! No epsilon comparisons, unit quantization or synthetic grades are involved.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    cmp::Ordering,
    fmt,
    hash::{Hash, Hasher},
    str::FromStr,
};

/// Finite degrees Celsius. Both signs of zero identify the same fluid.
#[derive(Debug, Clone, Copy, Default, PartialEq, schemars::JsonSchema)]
#[schemars(transparent)]
#[repr(transparent)]
pub struct Temperature(f64);

impl Temperature {
    pub fn new(degrees: f64) -> Option<Self> {
        degrees
            .is_finite()
            .then_some(Self(if degrees == 0.0 { 0.0 } else { degrees }))
    }

    pub fn degrees(self) -> f64 {
        self.0
    }

    /// Closed interval, including a singleton. An empty intersection is not a grade.
    pub fn range([lower, upper]: [f64; 2]) -> Option<[Self; 2]> {
        (lower <= upper).then_some([Self::new(lower)?, Self::new(upper)?])
    }

    pub fn point(self) -> [Self; 2] {
        [self; 2]
    }
}

// The wire value is a JSON number in both directions, never a tuple or object.
#[cfg(feature = "specta")]
impl specta::Type for Temperature {
    fn definition(types: &mut specta::Types) -> specta::datatype::DataType {
        // A bare f64 also allows null in JSON (NaN/infinity). This type
        // excludes those values both on input and output.
        serde_json::Number::definition(types)
    }
}

impl From<i32> for Temperature {
    fn from(degrees: i32) -> Self {
        Self(f64::from(degrees))
    }
}

impl From<Temperature> for f64 {
    fn from(temperature: Temperature) -> Self {
        temperature.degrees()
    }
}

impl FromStr for Temperature {
    type Err = String;
    fn from_str(token: &str) -> Result<Self, String> {
        Self::new(metatorio_json::parse_number(token)?).ok_or_else(|| "温度必须为有限值".into())
    }
}

impl fmt::Display for Temperature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Eq for Temperature {}

impl Ord for Temperature {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl PartialOrd for Temperature {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Hash for Temperature {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

impl Serialize for Temperature {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Preserve the representation of old integral grades exactly.
        let integer = self.0 as i32;
        if self.0 == f64::from(integer) {
            serializer.serialize_i32(integer)
        } else {
            serializer.serialize_f64(self.0)
        }
    }
}

impl<'de> Deserialize<'de> for Temperature {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(f64::deserialize(deserializer)?)
            .ok_or_else(|| serde::de::Error::custom("温度必须为有限值"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, HashSet};

    #[test]
    fn finite_identity_orders_hashes_and_round_trips_without_merging_grades() {
        let temperatures = [
            -0.75,
            -0.0,
            0.0,
            f64::from_bits(1),
            0.1,
            0.10000000000000002,
            15.,
            15.25,
            2_147_483_648.,
        ]
        .map(|t| Temperature::new(t).unwrap());
        let sorted: BTreeSet<_> = temperatures.into_iter().collect();
        let hashed: HashSet<_> = temperatures.into_iter().collect();
        assert_eq!(sorted.len(), temperatures.len() - 1);
        assert_eq!(hashed.len(), sorted.len());
        assert_eq!(temperatures[1].degrees().to_bits(), 0.0_f64.to_bits());
        assert_eq!(temperatures[1].to_string(), "0");
        for t in temperatures {
            assert_eq!(t.to_string().parse(), Ok(t));
            let json = serde_json::to_string(&t).unwrap();
            assert_eq!(serde_json::from_str::<Temperature>(&json).unwrap(), t);
            assert_eq!(Temperature::range([t.degrees(); 2]), Some(t.point()));
        }
        assert_eq!(serde_json::to_string(&Temperature::from(15)).unwrap(), "15");
        assert_eq!(
            serde_json::to_string(&Temperature::from(i32::MIN)).unwrap(),
            i32::MIN.to_string()
        );
        let schema = serde_json::to_value(schemars::schema_for!(Temperature)).unwrap();
        assert_eq!(schema["type"], "number");
    }

    #[test]
    fn invalid_values_and_empty_intervals_are_rejected() {
        for t in [f64::NAN, f64::NEG_INFINITY, f64::INFINITY] {
            assert_eq!(Temperature::new(t), None);
            assert_eq!(Temperature::range([t, t]), None);
        }
        assert_eq!(Temperature::range([15.5, 15.499999999999998]), None);
        for value in ["null", "{}", "[]", "false", "\"0.5\"", "1e400"] {
            assert!(
                serde_json::from_str::<Temperature>(value).is_err(),
                "{value}"
            );
        }
        for value in ["NaN", "inf", "-inf", "1e400", "-1e-400"] {
            assert!(value.parse::<Temperature>().is_err(), "{value}");
        }
        assert_eq!("0e-400".parse(), Ok(Temperature::from(0)));
        assert_eq!("-0.125".parse::<Temperature>().unwrap().degrees(), -0.125);
    }
}
