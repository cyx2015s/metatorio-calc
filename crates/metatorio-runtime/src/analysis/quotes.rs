//! Freeze the base optimum and the physical candidate order together. Asking
//! for another window must never run a solver or select different duals.
use super::{
    AnalysisQuery, AnalysisReport, AnalysisResult, AnalysisSnapshot,
    metrics::{MeasuredGrades, Origin},
    pricing,
};
use crate::{
    MechanicEntry, MechanicId, Runtime, RuntimeError, UniverseMechanicEntry,
    auto_plan::{Enumeration, RecipeIndex, RecipeValues},
    solve::{self, check_solve_cancelled},
};
use metatorio_core::{
    Accessibility, Context, LocalLocatedMechanic, LocatedMechanic, Mechanic, RecipeMechanic,
};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct QuoteWindow {
    pub offset: usize,
    pub limit: usize,
    pub total: usize,
}

/// No physical rows per candidate are retained. The snapshot supplies the
/// exact prototypes, budgets, price basis and edit versions for all reads.
pub struct RecipeQuotes {
    pub(crate) version: Option<solve::InputVersion>,
    snapshot: AnalysisSnapshot,
    access: Accessibility,
    report: AnalysisReport,
    index: RecipeIndex,
}

impl AnalysisSnapshot {
    fn exclude_disabled(&self, rows: &mut RecipeIndex) {
        if let Self::Factory(s) = self
            && s.selected.planning.preserve_existing_mechanics
        {
            for row in &s.factory_doc.mechanics {
                if !row.enabled
                    && let Mechanic::Recipe(r) = &row.mechanic
                {
                    rows.exclude(None, r.clone(), true);
                }
            }
        }
    }

    /// Solve the complete candidate LP once, with strict sources, selected
    /// surfaces, retained choices, conversion rows and all saved budgets.
    /// Variables and constraints describe the actual LP. The window count
    /// describes the physical recipe list, including equivalent alternatives.
    pub fn candidate_recipe_prices(
        self,
        progress: impl FnMut(usize, usize),
    ) -> Result<RecipeQuotes, RuntimeError> {
        let mut rows = RecipeIndex::for_candidates(matches!(self, Self::Universe(_)));
        self.exclude_disabled(&mut rows);
        let mut enumeration = Enumeration::for_prices(rows);
        let mut values = RecipeValues::default();
        let (report, access) = self.analyze_with(
            true,
            &AnalysisQuery::RecipeLoss,
            progress,
            &mut enumeration,
            pricing::Rows::Indexed(&mut values),
        )?;
        Ok(RecipeQuotes {
            version: None,
            snapshot: self,
            access,
            report,
            index: enumeration.into_prices(values)?,
        })
    }

    pub fn recipe_quotes(
        self,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<RecipeQuotes, RuntimeError> {
        let (mut report, access) = self.analyze_with(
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
        let mut rows = RecipeIndex::new(matches!(self, Self::Universe(_)));
        for row in std::mem::take(&mut prices.recipes) {
            rows.exclude(
                row.location,
                RecipeMechanic {
                    machine: row.machine,
                    recipe: row.recipe,
                    module_config: row.modules,
                    fuel: row.fuel,
                },
                false,
            );
        }
        self.exclude_disabled(&mut rows);
        let mut enumeration = Enumeration::Index(Box::new(rows));
        match &self {
            Self::Factory(s) => {
                let game = s.game_state(&access);
                let ctx = Context::new(&s.store, &game);
                let options = solve::factory_options(&game, &s.selected, &s.factory_doc, &access);
                let set = solve::enumerate_factory_candidates(
                    s,
                    &ctx,
                    &access,
                    &options,
                    MeasuredGrades::saved(&s.factory_doc.budgets),
                    &mut enumeration,
                    |_, _| {},
                )?;
                report.planning_notices.extend(set.machine_search.notices());
                report.planning_notices.extend(s.module_notices(&access));
            }
            Self::Universe(s) => {
                let (_, notices) = solve::enumerate_universe_rows(
                    &s.universe_inputs(&access),
                    MeasuredGrades::saved(&s.universe_doc.budgets),
                    &mut enumeration,
                )?;
                report.planning_notices.extend(notices);
                report.planning_notices.extend(s.module_notices(&access));
            }
        }
        check_solve_cancelled()?;
        let Enumeration::Index(index) = enumeration else {
            unreachable!()
        };
        Ok(RecipeQuotes {
            version: None,
            snapshot: self,
            access,
            report,
            index: index.finish()?,
        })
    }
}

impl RecipeQuotes {
    pub fn current(&self, runtime: &Runtime) -> bool {
        self.snapshot.current_at(runtime, self.version)
    }

    /// Pin this book's numerical inputs now. Finish any cold comparison
    /// after releasing the runtime lock.
    pub fn page_check<'a>(&'a self, runtime: &Runtime) -> impl FnOnce() -> bool + use<'a> {
        self.snapshot.check_at(runtime, self.version, false)
    }

    /// For clients choosing the size of one message. The hint budgets
    /// module vectors only. It never changes the requested physical set.
    pub fn suggested_rows(&self, module_bytes: usize) -> usize {
        (module_bytes / self.index.largest_loadout_bytes().max(1)).max(1)
    }

    /// Offset is relative to the filtered list. Each returned ID remains
    /// relative to the original candidate model, including manual exclusions.
    pub fn page(
        &self,
        offset: usize,
        limit: usize,
        recipe: Option<&str>,
    ) -> Result<AnalysisReport, RuntimeError> {
        self.try_page(offset, limit, recipe, |_| Ok(()))
    }

    /// A host may refuse an oversized response after any valuation batch.
    /// An error discards that whole page and leaves the frozen index usable.
    pub fn try_page(
        &self,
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
        let total = match &self.snapshot {
            AnalysisSnapshot::Factory(s) => {
                let game = s.game_state(&self.access);
                let ctx = Context::new(&s.store, &game);
                self.batches(
                    recipe,
                    offset,
                    limit,
                    |id, _, mechanic| MechanicEntry {
                        id,
                        mechanic,
                        enabled: true,
                    },
                    |rows| {
                        solve::visit_factory_columns(
                            &ctx,
                            &s.selected.settings.orbital_transport_costs,
                            &rows,
                            &Enumeration::Physical,
                            |id, row, flow, cost| {
                                values.append(
                                    &mut prices.recipes,
                                    id,
                                    Origin::Factory(row),
                                    flow,
                                    cost,
                                )
                            },
                        )?;
                        validate(prices)
                    },
                )?
            }
            AnalysisSnapshot::Universe(s) => {
                let inputs = s.universe_inputs(&self.access);
                self.batches(
                    recipe,
                    offset,
                    limit,
                    |id, site, mechanic| UniverseMechanicEntry {
                        id,
                        enabled: true,
                        mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                            location: site.expect("a universe family has a location").clone(),
                            mechanic,
                        }),
                    },
                    |rows| {
                        // Preserve the duplicate-ID check that normally
                        // accompanies the universe's LP-to-origin mapping.
                        solve::inputs::universe_by_id(&rows)?;
                        crate::universe::visit_universe_columns(
                            &inputs,
                            &rows,
                            &Enumeration::Physical,
                            |id, row, flow, cost| {
                                values.append(
                                    &mut prices.recipes,
                                    id,
                                    Origin::Universe(row),
                                    flow,
                                    cost,
                                )
                            },
                        )?;
                        validate(prices)
                    },
                )?
            }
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
        entry: impl Fn(MechanicId, Option<&metatorio_core::Location>, Mechanic) -> Row,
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
