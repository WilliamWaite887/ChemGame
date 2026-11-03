//! How much of the chosen chemical an HPLC run keeps.
use chem_sim::{ReagentId, Solution, Units};
use serde::Deserialize;
use std::sync::LazyLock;

pub const TUNING_RON: &str = include_str!("../../assets/data/lab.hplc.ron");

#[derive(Deserialize)]
struct Tuning {
    kept: f64,
    recovered_kept: f64,
    crowding: f64,
}

static TUNING: LazyLock<Tuning> =
    LazyLock::new(|| ron::from_str(TUNING_RON).expect("valid HPLC tuning"));

/// The amount of `reagent` a purification of `sample` keeps. The dirtier the
/// sample, the more of the chosen chemical leaves with the rejects, so a
/// clumsy batch costs volume a clean one does not.
pub fn kept(sample: &Solution, reagent: ReagentId, recovers: bool) -> Units {
    let band = sample.volume_of(reagent).as_f64();
    let total = sample.total_volume().as_f64();
    if band <= 0.0 || total <= 0.0 {
        return Units::ZERO;
    }
    let others = 1.0 - band / total;
    let base = if recovers {
        TUNING.recovered_kept
    } else {
        TUNING.kept
    };
    let fraction = base * (1.0 - TUNING.crowding * others).clamp(0.0, 1.0);
    Units::from_f64(band * fraction)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dirty_sample_keeps_less_of_the_chosen_chemical() {
        let (wanted, junk) = (ReagentId(0), ReagentId(1));
        let mut clean = Solution::unbounded();
        let _ = clean.add(wanted, Units::whole(20));
        assert_eq!(kept(&clean, wanted, false), Units::whole(18));
        assert_eq!(kept(&clean, wanted, true), Units::whole(12));

        let mut dirty = clean.clone();
        let _ = dirty.add(junk, Units::whole(20));
        // Half junk: 90% x (1 - 0.5 x 0.5) of the 20u.
        assert_eq!(kept(&dirty, wanted, false), Units::from_raw(1350));
        assert_eq!(kept(&dirty, junk, false), Units::from_raw(1350));
        assert_eq!(kept(&dirty, ReagentId(2), false), Units::ZERO);
    }
}
