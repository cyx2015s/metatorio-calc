use super::{Failure, Fields};

/// A numeric field must survive a trip through the editor's f64 and
/// string representations. Preserve the integer subtype where possible
/// because scripts can distinguish it from a floating point value.
#[derive(Clone, Copy)]
pub struct Number {
    value: f64,
    integer: bool,
}

impl Number {
    pub fn read(id: &str, source: &serde_json::Number) -> Result<Self, Failure> {
        let value = source
            .as_f64()
            .filter(|_| source.is_f64() || source.as_i64().is_some_and(exact))
            .ok_or_else(|| Failure::invalid(format!("参数 {id:?} 无法无损转换为 f64")))?;
        Ok(Self {
            value,
            integer: source.is_i64(),
        })
    }

    pub fn value(self) -> f64 {
        self.value
    }

    pub fn edit(
        &mut self,
        fields: &mut Fields,
        id: &str,
        label: &str,
        unit: &str,
    ) -> Result<(), Failure> {
        if let Some(raw) = fields.pending_value(id)
            && !raw.contains(['.', 'e', 'E'])
            && !raw.parse::<i64>().is_ok_and(exact)
        {
            return Err(Failure::new(
                "invalid-change",
                format!("参数 {id:?} 需要能精确表示的 i64 整数"),
            ));
        }
        fields.number(id, label, unit, &mut self.value)
    }

    pub fn into_json(self) -> serde_json::Value {
        let value = self.value;
        if self.integer
            && let Ok(i) = i64::try_from(value as i128)
            && (i as f64).to_bits() == value.to_bits()
        {
            return serde_json::Value::from(i);
        }
        serde_json::Value::from(value)
    }
}

fn exact(integer: i64) -> bool {
    // Casting back to i64 would saturate at MAX and hide a rounded 2^63.
    integer as f64 as i128 == i128::from(integer)
}
