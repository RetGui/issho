#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangeValue {
    pub value: f64,
    pub minimum: f64,
    pub maximum: f64,
    pub small_change: f64,
    pub large_change: f64,
    pub read_only: bool,
}

impl RangeValue {
    pub fn is_valid(&self) -> bool {
        self.minimum.is_finite()
            && self.maximum.is_finite()
            && (self.minimum..=self.maximum).contains(&self.value)
            && self.small_change.is_finite()
            && self.small_change >= 0.0
            && self.large_change.is_finite()
            && self.large_change >= 0.0
    }
}
