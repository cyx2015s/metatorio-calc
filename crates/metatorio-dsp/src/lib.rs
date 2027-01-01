//! Independent, data-driven Dyson Sphere Program game. The catalog is native
//! to this game and the solver sees only sparse linear activities.
pub mod catalog;
pub mod constraint;
#[cfg(feature = "installation")]
pub mod installation;

pub mod mechanism;
pub mod model;
pub mod order;
#[cfg(feature = "highs")]
pub mod pricing;
pub mod report;
#[cfg(any(
    feature = "browser",
    feature = "editors",
    feature = "network",
    feature = "marginals"
))]
pub mod tools;
pub mod vanilla;

use catalog::Catalog;
use ecs_app::App;
use mechanism::{Choices, Context, Families, Mechanisms};
use metatorio_games::{Editable, Empty, Game, Games, Service, Slots, Source, Writable};
use order::{Draft, Project};
use std::sync::Arc;

pub const GAME: &str = "dsp";

fn base_contracts(app: &mut App) {
    app.provide::<Game>(Game::writable::<Document>(
        "戴森球计划",
        "原版制造、矿区和供需规划",
    ));
    app.provide::<Service>(Service::new::<constraint::Constraints>(
        "生产约束",
        "按工程显式选择的冻结规则，核算跨机制共享用量",
    ));
    app.provide::<Service>(Service::new::<Mechanisms>(
        "生产机制",
        "每类独立生成候选并展开设备和端口",
    ));
}

/// All compiled contracts, without the stock providers.
pub fn contracts(app: &mut App) {
    base_contracts(app);
    #[cfg(feature = "highs")]
    pricing::contract(app);
}

/// The game and vanilla production mechanisms, without column pricing.
pub fn install_base(app: &mut App) {
    base_contracts(app);
    vanilla::install(app);
}

#[cfg(feature = "highs")]
pub fn install_pricing(app: &mut App) {
    pricing::contract(app);
    pricing::install(app);
}

/// SDK defaults. Distributions can choose [install_base] and add pricing explicitly.
pub fn install_core(app: &mut App) {
    install_base(app);
    #[cfg(feature = "highs")]
    install_pricing(app);
}

pub fn install(app: &mut App) {
    install_core(app);
    #[cfg(any(
        feature = "browser",
        feature = "editors",
        feature = "network",
        feature = "marginals"
    ))]
    tools::install(app);
}

#[derive(Clone)]
pub struct Document {
    games: Games,
    families: Arc<Families>,
    offers: Arc<[report::Offer]>,
    catalog: Arc<Catalog>,
    images: report::Images,
    project: Arc<Project>,
    grants: catalog::Grants,
    #[cfg(feature = "editors")]
    configured_estimates: Option<Arc<str>>,
    migrated_lines: bool,
    migrated_capacities: bool,
}

impl Document {
    pub fn project(&self) -> &Project {
        &self.project
    }
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }
    pub fn context(&self) -> Context<'_> {
        self.families
            .context(&self.catalog, &self.project, &self.grants)
    }
    pub fn candidates(&self, automatic: bool) -> Result<Choices, String> {
        let ctx = self.context();
        let mut choices = ctx.collect(automatic)?;
        constraint::apply(&self.games, ctx, &mut choices)?;
        Ok(choices)
    }
    pub fn mechanisms(&self) -> Vec<mechanism::FamilyInfo> {
        self.families.describe()
    }

    fn load(
        games: &Games,
        imports: &mut Slots<'_>,
        document: &str,
        read: impl FnOnce() -> Result<(Catalog, report::Images), String>,
    ) -> Result<Self, String> {
        let file: order::Order = metatorio_json::parse_record(document)
            .map_err(|e| format!("戴森球计划工程无效，{e}"))?;
        let migrated_capacities = file.legacy_capacities()?;
        let (catalog, images) = read()?;
        Self {
            games: games.clone(),
            grants: None,
            families: Arc::new(Families::load(games)?),
            offers: imports.take::<report::Offer>().into(),
            catalog: Arc::new(catalog),
            images,
            migrated_lines: file.lines.iter().any(|line| line.replay.is_none()),
            migrated_capacities,
            project: Arc::new(Project::new(file)?),
            #[cfg(feature = "editors")]
            configured_estimates: None,
        }
        .checked(None, migrated_capacities)
    }

    fn checked(
        mut self,
        previous: Option<&Project>,
        import_legacy_draws: bool,
    ) -> Result<Self, String> {
        // Rebuild the derived set for this exact catalog and working
        // snapshot before any family can inspect the proposal.
        self.grants = self.project.check(&self.catalog)?;
        let configured = self.candidates(false)?;
        Arc::make_mut(&mut self.project).bind(&configured, previous, import_legacy_draws)?;
        #[cfg(feature = "editors")]
        {
            // The replay records physical compatibility, not the provider's
            // explanation. Keep the current reasons without expanding again.
            let mut reasons: Vec<_> = configured
                .candidates
                .iter()
                .filter_map(|c| c.process.approximation.as_deref())
                .collect();
            reasons.sort_unstable();
            reasons.dedup();
            self.configured_estimates = (!reasons.is_empty()).then(|| reasons.join("\n").into());
        }
        Ok(self)
    }

    fn solve_report(
        &self,
        input: model::Solve,
    ) -> Result<impl metatorio_games::Response, model::SolveFailure> {
        Ok(metatorio_games::present(
            self.evaluate_diagnosed(input)?,
            |plan| self.view(plan),
        ))
    }
}

impl metatorio_games::Document for Document {
    const GAME: &'static str = GAME;
    const DATA: Option<&'static str> = Some("戴森球计划原型数据 JSON");
    #[cfg(feature = "installation")]
    const DIRECTORY: Option<metatorio_games::DirectoryImport> = Some(installation::DIRECTORY);
    fn example(
        games: &Games,
        _: Empty,
        registered: Option<&'static str>,
    ) -> Result<String, String> {
        if let Some(text) = registered {
            return Ok(text.to_owned());
        }
        vanilla::starter(games).map(str::to_owned)
    }

    type Selection = Empty;
    type Solve = model::Solve;

    fn open(
        games: &Games,
        imports: &mut Slots<'_>,
        source: Source<'_>,
        _: Empty,
    ) -> Result<Self, String> {
        Self::load(games, imports, source.document, || {
            let catalog = Catalog::read(source.data.ok_or("缺少戴森球计划原型数据")?)?;
            Ok((catalog, report::Images::None))
        })
    }

    #[cfg(feature = "installation")]
    fn open_directory(
        games: &Games,
        imports: &mut Slots<'_>,
        document: &str,
        root: &metatorio_games::DataRoot,
        _: Empty,
    ) -> Result<Self, String> {
        Self::load(games, imports, document, || installation::interactive(root))
    }

    fn assets(&self) -> Option<metatorio_games::Assets> {
        self.images.assets().cloned()
    }

    fn solve(&self, input: Self::Solve) -> Result<impl metatorio_games::Response, String> {
        self.solve_report(input).map_err(|failure| failure.message)
    }
    fn protect_source(&self) -> bool {
        self.migrated_lines || self.migrated_capacities
    }

    fn warnings(&self) -> Vec<String> {
        let mut warnings = vec![
            "连续稳态，台数和采集位置允许分数负荷。额定工作功率按各设备实际工作模式计算，不计待机和分拣运输。初装、启停和整机占位需单独检查。".into(),
            if let Some(ids)=&self.project.rules().researched {
                format!("采用 {} 条科技授权，按已解锁工艺和可制造设备筛选。未自动补齐前置、推算矿速或考虑库存设备。",ids.len())
            } else {
                "未限定科技进度，工艺与设备默认全部解锁。".into()
            },
            "按无积压、矿机基础档位和指定覆盖计算。仅显式建模的喷涂生效。未计科研哈希、矿脉耗竭和跨星物流。".into()
        ];
        if self.migrated_lines {
            warnings.push(
                "旧工程中的产线缺少物理回放数据，已按当前安装的机制首次展开。请核对后另存。".into(),
            );
        }
        if self.migrated_capacities {
            warnings.push("旧工程没有记录容量归属，已核对原用量、单位和上限并按当前唯一来源补齐。请核对后另存。".into());
        }
        #[cfg(feature = "installation")]
        if let report::Images::Unavailable(reason) = &self.images {
            warnings.push(reason.to_string());
        }
        warnings
    }
}

impl Writable for Document {
    fn save(&self) -> Result<String, String> {
        serde_json::to_string_pretty(&self.project.save()).map_err(|e| e.to_string())
    }
    fn selection(&self) -> Empty {
        Empty {}
    }
}

impl Editable for Document {
    type Draft<'a> = Draft;
    fn propose(
        &self,
        apply: impl FnOnce(&mut Draft) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        let mut draft = Draft::new(&self.project);
        apply(&mut draft)?;
        let Some((project, adopting)) = draft.finish() else {
            return Ok(None);
        };
        Self {
            games: self.games.clone(),
            families: self.families.clone(),
            offers: self.offers.clone(),
            catalog: self.catalog.clone(),
            images: self.images.clone(),
            grants: None,
            project: Arc::new(project),
            #[cfg(feature = "editors")]
            configured_estimates: None,
            migrated_lines: self.migrated_lines,
            migrated_capacities: self.migrated_capacities,
        }
        .checked((!adopting).then_some(self.project()), false)
        .map(Some)
    }
}
