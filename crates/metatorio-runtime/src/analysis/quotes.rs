//! Freeze the base optimum and the physical candidate order together. Asking
//! for another window must never run a solver or select different duals.
use super::{AnalysisQuery, AnalysisReport, AnalysisResult, AnalysisSnapshot, Columns, pricing};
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
            && s.project_doc.planning.preserve_existing_mechanics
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
            Some(&mut values),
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
        let mut report = self.analyze(false, &AnalysisQuery::RecipeLoss, |i, _| progress(i, 2))?;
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
        let access = match &self {
            Self::Factory(s) => {
                let access = s.resolve_accessibility();
                let game = factory_game(s, &access);
                let ctx = Context::new(&s.store, &game);
                let options =
                    solve::factory_options(&game, &s.project_doc, &s.factory_doc, &access);
                let set = solve::enumerate_factory_candidates(
                    s,
                    &ctx,
                    &access,
                    &options,
                    &mut enumeration,
                    |_, _| {},
                )?;
                report.planning_notices = set.machine_search.notices();
                report.planning_notices.extend(s.beacon_notices());
                access
            }
            Self::Universe(s) => {
                let access = s.resolve_accessibility();
                let (_, notices) = solve::universe_candidates(
                    &s.store,
                    &s.project_doc,
                    &s.universe_doc,
                    &access,
                    &mut enumeration,
                )?;
                report.planning_notices = notices;
                report.planning_notices.extend(s.beacon_notices());
                access
            }
        };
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

fn factory_game(s: &solve::SolveSnapshot, access: &Accessibility) -> metatorio_core::GameState {
    let mut game = solve::make_game_state_with_accessibility(&s.store, &s.project_doc, access);
    let env = &s.factory_doc.settings;
    solve::apply_environment_to_game_state(
        &s.store,
        &mut game,
        env.planet.as_deref(),
        env.surface.as_deref(),
    );
    game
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
        let total = match &self.snapshot {
            AnalysisSnapshot::Factory(s) => {
                let game = factory_game(s, &self.access);
                let mut doc = s.factory_doc.clone();
                doc.mechanics.clear();
                doc.strict_source = true;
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
                        doc.mechanics = rows.into();
                        let targets = solve::inputs::targets(&doc.targets);
                        let (problem, _) = solve::build_factory_problem(
                            &s.store,
                            &s.project_doc,
                            &doc,
                            &game,
                            targets,
                        )?;
                        pricing::append_quotes(
                            prices,
                            &[],
                            &problem,
                            &Columns::factory(&doc),
                            Some(&self.index),
                        )?;
                        validate(prices)
                    },
                )?
            }
            AnalysisSnapshot::Universe(s) => {
                let mut doc = s.universe_doc.clone();
                doc.mechanics.clear();
                doc.strict_source = true;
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
                        doc.mechanics = rows.into();
                        let (problem, ids, _) = crate::universe::build_universe_problem(
                            &s.store,
                            &s.project_doc,
                            &doc,
                            &self.access,
                        )
                        .map_err(RuntimeError::InvalidValue)?;
                        pricing::append_quotes(
                            prices,
                            &[],
                            &problem,
                            &Columns::universe(&doc.enabled_by_id()?, &ids),
                            Some(&self.index),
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
