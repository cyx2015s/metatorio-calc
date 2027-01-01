//! Freeze the base optimum and the physical candidate order together. Asking
//! for another window must never run a solver or select different duals.

use super::{
    AnalysisQuery, AnalysisReport, AnalysisResult, FactoryInputs, PlanEntry, evaluate_with, pricing,
};
use metatorio_core::{LocalActivity, RecipeMechanic};
use metatorio_factorio_candidates::MeasuredGrades;
use metatorio_factorio_candidates::{Enumeration, RecipeIndex, RecipeValues};
use metatorio_factorio_model::{MechanicId, ProductionEntry, RuntimeError, check_solve_cancelled};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct QuoteWindow {
    pub offset: usize,
    pub limit: usize,
    pub total: usize,
}

/// No physical rows per candidate are retained. The snapshot supplies the
/// exact prototypes, budgets, price basis and edit versions for all reads.
pub struct QuoteBook {
    report: AnalysisReport,
    index: RecipeIndex,
}

impl QuoteBook {
    pub fn candidates(
        inputs: &FactoryInputs<'_>,
        revision: u64,
        progress: impl FnMut(usize, usize),
    ) -> Result<Self, RuntimeError> {
        let rows = RecipeIndex::for_candidates(true);
        let mut enumeration = Enumeration::for_prices(rows);
        let mut values = RecipeValues::default();
        let report = evaluate_with(
            inputs,
            revision,
            true,
            &AnalysisQuery::RecipeLoss,
            progress,
            &mut enumeration,
            pricing::Rows::Indexed(&mut values),
        )?;
        Ok(QuoteBook {
            report,
            index: enumeration.into_prices(values)?,
        })
    }

    pub fn additional(
        inputs: &FactoryInputs<'_>,
        revision: u64,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<Self, RuntimeError> {
        let mut report = evaluate_with(
            inputs,
            revision,
            false,
            &AnalysisQuery::RecipeLoss,
            |i, _| progress(i, 2),
            &mut Enumeration::Physical,
            pricing::Rows::WithOffers,
        )?;
        check_solve_cancelled()?;
        progress(2, 2);
        let AnalysisResult::RecipeLoss(prices) = &mut report.result else {
            unreachable!()
        };
        prices.quotes = true;
        let mut rows = RecipeIndex::new(true);
        for row in std::mem::take(&mut prices.recipes) {
            rows.exclude(
                row.location,
                metatorio_core::LocalActivity::recipe(RecipeMechanic {
                    machine: row.machine,
                    recipe: row.recipe,
                    module_config: row.modules,
                    fuel: row.fuel,
                }),
                false,
            );
        }
        let mut enumeration = Enumeration::Index(Box::new(rows));
        {
            let (_, notices) = inputs.enumerate(
                MeasuredGrades::saved(&inputs.frame().budgets),
                &mut enumeration,
            )?;
            report.planning_notices.extend(notices);
            report
                .planning_notices
                .extend(crate::planning::module_notices(inputs));
        }
        check_solve_cancelled()?;
        let Enumeration::Index(index) = enumeration else {
            unreachable!()
        };
        Ok(QuoteBook {
            report,
            index: index.finish()?,
        })
    }

    /// For clients choosing the size of one message. The hint budgets
    /// module vectors only. It never changes the requested physical set.
    pub fn suggested_rows(&self, module_bytes: usize) -> usize {
        (module_bytes / self.index.largest_loadout_bytes().max(1)).max(1)
    }

    /// A host may refuse an oversized response after any valuation batch.
    /// An error discards that whole page and leaves the frozen index usable.
    pub fn try_page(
        &self,

        inputs: &FactoryInputs<'_>,
        offset: usize,
        limit: usize,
        recipe: Option<&str>,
        mut admit: impl FnMut(&[super::RecipePrice]) -> Result<(), RuntimeError>,
    ) -> Result<AnalysisReport, RuntimeError> {
        check_solve_cancelled()?;
        let AnalysisResult::RecipeLoss(base) = &self.report.result else {
            unreachable!()
        };
        let values = pricing::QuoteValues::page(base, &self.index);
        let mut report = self.report.clone();
        let AnalysisResult::RecipeLoss(prices) = &mut report.result else {
            unreachable!()
        };
        let mut checked = 0;
        let mut validate = |prices: &super::PriceReport| {
            admit(&prices.recipes[checked..])?;
            checked = prices.recipes.len();
            Ok(())
        };
        // The immutable book has already validated targets, budgets and
        // sources when solving the base LP. Validate each new configuration
        // with the very same expansion as a solve, using its physical rank.
        let total = {
            self.batches(
                recipe,
                offset,
                limit,
                |id, site, mechanic| ProductionEntry {
                    id,
                    enabled: true,
                    mechanic: super::PlanColumn::placed(mechanic, site.cloned()),
                },
                |rows| {
                    // Preserve the duplicate-ID check that normally
                    // accompanies the universe's LP-to-origin mapping.
                    metatorio_factorio_model::frame::enabled_by_id(&rows)?;
                    crate::compile::visit_columns(
                        inputs,
                        &rows,
                        &Enumeration::Physical,
                        |id, row, flow, cost| {
                            values.append(&mut prices.recipes, id, row.candidate(), flow, cost)
                        },
                    )?;
                    validate(prices)
                },
            )?
        };
        check_solve_cancelled()?;
        if prices.recipes.len() != total.saturating_sub(offset).min(limit) {
            return Err(RuntimeError::InvalidOperation(
                "候选配方的展开数量与报价索引不一致，已停止返回结果",
            ));
        }
        prices.quote_window = Some(QuoteWindow {
            offset,
            limit,
            total,
        });
        Ok(report)
    }

    fn batches<Row>(
        &self,
        recipe: Option<&str>,
        offset: usize,
        limit: usize,
        entry: impl Fn(MechanicId, Option<&metatorio_core::Location>, LocalActivity) -> Row,
        mut price: impl FnMut(Vec<Row>) -> Result<(), RuntimeError>,
    ) -> Result<usize, RuntimeError> {
        // Batch size bounds intermediate expansions only. It does not affect
        // the row order, number of quotes, solve or any inclusion test.
        let batch = 512.min(self.suggested_rows(8 * 1024 * 1024));
        let mut rows = Vec::new();
        let total = self.index.visit(recipe, offset, limit, |id, site, m| {
            rows.push(entry(id, site, m));
            if rows.len() == batch {
                price(std::mem::take(&mut rows))?;
            }
            Ok(())
        })?;
        if !rows.is_empty() {
            price(rows)?;
        }
        Ok(total)
    }
}
