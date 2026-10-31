//! Measured transfers shared by open apparatus and enclosed mixing equipment.
use crate::{Solution, Units};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeteredFlow {
    pub rate: f32,
    pub target: Option<Units>,
    pub delivered: Units,
    pub running: bool,
}

impl Default for MeteredFlow {
    fn default() -> Self {
        Self {
            rate: 2.0,
            target: None,
            delivered: Units::ZERO,
            running: false,
        }
    }
}

impl MeteredFlow {
    /// The caller supplies the fixed chemistry quantum. Overflow stays in the source.
    pub fn step(&mut self, source: &mut Solution, destination: &mut Solution, dt: f32) -> Units {
        if !self.running
            || !dt.is_finite()
            || dt <= 0.0
            || !self.rate.is_finite()
            || self.rate <= 0.0
        {
            return Units::ZERO;
        }
        let mut amount = Units::from_f64(self.rate as f64 * dt as f64);
        if let Some(target) = self.target {
            amount = amount.min((target - self.delivered).clamp_non_negative());
        }
        let actual = source.transfer_to(destination, amount);
        self.delivered += actual;
        if source.is_empty()
            || !destination.available_volume().is_positive()
            || self.target.is_some_and(|t| self.delivered >= t)
        {
            self.running = false;
        }
        actual
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kelvin, ReagentId};
    #[test]
    fn cutoff_capacity_and_temperature_follow_actual_liquid() {
        let mut source = Solution::new(Units::whole(100));
        let _ = source.add_profiled(ReagentId(0), Units::whole(30), 0.8, 4.0);
        source.temperature = Kelvin(400.0);
        let mut destination = Solution::new(Units::whole(50));
        let _ = destination.add_profiled(ReagentId(1), Units::whole(10), 1.0, 8.0);
        let mut flow = MeteredFlow {
            rate: 4.0,
            target: Some(Units::from_f64(1.25)),
            running: true,
            ..Default::default()
        };
        for _ in 0..20 {
            flow.step(&mut source, &mut destination, 0.1);
        }
        assert_eq!(flow.delivered, Units::from_f64(1.25));
        assert_eq!(
            source.total_volume() + destination.total_volume(),
            Units::whole(40)
        );
        assert!((destination.temperature.0 - (293.15 * 10.0 + 400.0 * 1.25) / 11.25).abs() < 0.01);
        assert_eq!(destination.purity_of(ReagentId(0)), 0.8);
        flow.target = None;
        flow.running = true;
        for _ in 0..200 {
            flow.step(&mut source, &mut destination, 0.1);
        }
        assert!(source.is_empty());
        assert_eq!(destination.total_volume(), Units::whole(40));
    }
}
