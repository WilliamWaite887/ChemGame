//! The deterministic result of one HPLC pass, shared by the panel and the host.
use super::HplcReport;
use crate::chem_data::ChemDb;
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

/// The yield falls as the share of other reagents in the sample increases.
fn kept(sample: &Solution, reagent: ReagentId, recovers: bool) -> Units {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unavailable {
    MissingReagent,
    AlreadyPure,
    TooSmall,
}

pub(crate) struct Pass {
    pub(crate) report: HplcReport,
    pub(crate) product: Solution,
}

pub(crate) fn pass(
    db: &ChemDb,
    sample: &Solution,
    reagent: ReagentId,
) -> Result<Pass, Unavailable> {
    let input_amount = sample.volume_of(reagent);
    if !input_amount.is_positive() {
        return Err(Unavailable::MissingReagent);
    }
    let inverse_product = db
        .reagents
        .get(reagent)
        .recovers_to
        .as_deref()
        .and_then(|key| db.reagents.id_of(key));
    let input_purity = sample.purity_of(reagent);
    if inverse_product.is_none() && sample.len() == 1 && input_purity >= 1.0 {
        return Err(Unavailable::AlreadyPure);
    }
    // Fixed-point rounding can otherwise let a tiny sample keep its full volume.
    let product_amount =
        kept(sample, reagent, inverse_product.is_some()).min(input_amount - Units::from_raw(1));
    if !product_amount.is_positive() {
        return Err(Unavailable::TooSmall);
    }

    let (product_id, purity, ph) = match inverse_product {
        Some(id) => (id, input_purity.max(0.70), db.reagents.get(id).ph),
        None => (
            reagent,
            (input_purity + (1.0 - input_purity) * 0.75).min(1.0),
            sample.reagent_ph(reagent),
        ),
    };
    let mut product = Solution::new(sample.max_volume());
    product.temperature = sample.temperature;
    // The pass retains less than the amount that already fits in this vessel.
    let _ = product.add_profiled(product_id, product_amount, purity, ph);
    let report = HplcReport {
        source: reagent,
        product: product_id,
        input_amount,
        product_amount,
        waste_amount: sample.total_volume() - product_amount,
        input_purity,
        product_purity: product.purity_of(product_id),
        recovered_inverse: inverse_product.is_some(),
    };
    Ok(Pass { report, product })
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
