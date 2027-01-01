//! A quotation index is only valid for the capture that supplied its columns.
use super::{AnalysisReport, FactorySnapshot, RuntimeError};
use crate::Runtime;
use metatorio_factorio_engine::analysis::{QuoteBook, RecipePrice};

/// No physical rows per candidate are retained. The snapshot supplies the
/// exact prototypes, budgets, price basis and edit versions for all reads.
pub struct RecipeQuotes {
    snapshot: FactorySnapshot,

    book: QuoteBook,
}
impl FactorySnapshot {
    /// Solve the complete candidate LP once, with strict sources, selected
    /// surfaces, retained choices, conversion rows and all saved budgets.
    /// Variables and constraints describe the actual LP. The window count
    /// describes the physical recipe list, including equivalent alternatives.
    pub fn candidate_recipe_prices(
        self,
        progress: impl FnMut(usize, usize),
    ) -> Result<RecipeQuotes, RuntimeError> {
        let book = QuoteBook::candidates(&self.factory_inputs(), self.revision, progress)?;
        Ok(RecipeQuotes {
            snapshot: self,
            book,
        })
    }

    pub fn recipe_quotes(
        self,
        progress: impl FnMut(usize, usize),
    ) -> Result<RecipeQuotes, RuntimeError> {
        let book = QuoteBook::additional(&self.factory_inputs(), self.revision, progress)?;
        Ok(RecipeQuotes {
            snapshot: self,
            book,
        })
    }
}
impl RecipeQuotes {
    pub fn current(&self, runtime: &Runtime) -> bool {
        self.snapshot.current(runtime)
    }

    /// Pin this book's numerical inputs now. Finish any cold comparison
    /// after releasing the runtime lock.
    pub fn page_check<'a>(&'a self, runtime: &Runtime) -> impl FnOnce() -> bool + use<'a> {
        self.snapshot.report_check(runtime, false)
    }

    /// For clients choosing the size of one message. The hint budgets
    /// module vectors only. It never changes the requested physical set.
    pub fn suggested_rows(&self, module_bytes: usize) -> usize {
        self.book.suggested_rows(module_bytes)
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
        admit: impl FnMut(&[RecipePrice]) -> Result<(), RuntimeError>,
    ) -> Result<AnalysisReport, RuntimeError> {
        self.book.try_page(
            &self.snapshot.factory_inputs(),
            offset,
            limit,
            recipe,
            admit,
        )
    }
}
