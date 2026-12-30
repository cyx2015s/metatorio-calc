//! The finite activity format as a native game. Only a host selection may
//! name executable code. A document, a preferred provider and a bundled
//! example are never authority to select a reader.
use crate::{
    Compiled, Evaluation, Fidelity, Mode, Outcome, Report, Row,
    editor::{Change, Editor as TextEditor, Fields},
    loaders::{Adapter, DEFAULT_ID, Loader},
};
use ecs_app::App;
use metatorio_games::{
    Capability, Editable, Editor, Empty, Game, Games, Operation, Provider, ReportView, Response,
    Selected, Service, Slots, Source, Writable, present,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

#[cfg(feature = "marginals")]
pub mod prices;
#[cfg(test)]
mod tests;

/// The optional group of enabled adapters. Register through [reader] to
/// check the reserved ID, examples and duplicate editor declarations.
pub struct Readers {
    loader: Loader,
}
impl Capability for Readers {
    const GAME: &'static str = DEFAULT_ID;
    const ID: &'static str = "readers";
    const COMPOSE: bool = true;
    type Provider = Self;
}

/// Install a trusted adapter through the game's provider registry. Merely
/// validating the adapter and publishing its metadata never calls it.
pub fn reader(adapter: Adapter) -> Result<Provider, String> {
    let (id, loader) = adapter.resolve()?;
    if id == DEFAULT_ID {
        return Err(format!("加载器 {id:?} 保留给内置活动目录"));
    }
    let has_example = loader.example.is_some();
    let provider = Provider::new::<Readers>(
        id,
        loader.label.clone(),
        loader.description.clone(),
        Arc::new(Readers { loader }),
    );
    Ok(if has_example {
        provider.offers_example()
    } else {
        provider
    })
}

/// Product defaults. A host replacing a tool can start with [install_core]
/// and add each remaining tool independently.
pub fn install(app: &mut App, example: Option<&'static str>) {
    #[cfg(feature = "marginals")]
    prices::install(app);
    install_core(app, example);
    install_preview(app);
    install_parameters(app);
}

/// Install the writable game and its reader contract, including the bridge
/// to the activity panel and archive tool. No optional tool is registered.
pub fn install_core(app: &mut App, example: Option<&'static str>) {
    let mut game = Game::writable::<Document>(
        "活动目录",
        "按活动、约束和成本求解有限模型，或明确选择已安装的加载器读取原生工程",
    );
    if let Some(text) = example {
        game = game.with_example(text);
    }
    app.provide::<Game>(game.with_adapters(bind));
    app.provide::<Service>(Service::new::<Readers>(
        "活动加载器",
        "读取作者定义的原生工程",
    ));
}

pub fn install_preview(app: &mut App) {
    app.provide::<Service>(Service::command::<Preview>(
        "预览",
        "检查所有活动、约束、成本和模型假设",
    ));
    app.provide::<Provider>(
        Provider::new::<Preview>(
            "standard",
            "活动与约束",
            "显示当前模型及其版本",
            Arc::new(view),
        )
        .preferred(),
    );
}

pub fn install_parameters(app: &mut App) {
    app.provide::<Service>(Service::editor::<Parameters>(
        "调整参数",
        "仅支持提供参数表的加载器",
    ));
    app.provide::<Provider>(
        Provider::new::<Parameters>(
            "standard",
            "原生参数",
            "使用所选加载器提供的编辑器",
            Arc::new(|_, declared| declared.cloned()),
        )
        .preferred(),
    );
}

fn bind(games: &Games, _: &mut Slots<'_>, slots: &mut Slots<'_>) -> Result<(), String> {
    let parameters = games.preferred::<Parameters>()?;
    for adapter in games.contributors::<Readers>()? {
        let mut loader = adapter.provider.loader.clone();
        let editor = parameters
            .as_ref()
            .and_then(|p| (p.provider)(adapter.id(), loader.editor.as_ref()));
        // An archive's adapter stamp covers the author's own editor code.
        // An unrelated replacement cannot claim that same identity.
        if let Some(new) = &editor
            && loader.editor.as_ref().is_none_or(|old| !old.same_as(new))
        {
            loader.revision = None;
        }
        loader.editor = editor;
        slots.provide::<Adapter>(Adapter::new(adapter.id(), loader))?;
    }
    Ok(())
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    #[serde(default = "portable")]
    #[schemars(title = "加载器")]
    pub loader: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(title = "加载器版本（可选）")]
    pub adapter_revision: Option<String>,
}

fn portable() -> String {
    DEFAULT_ID.to_owned()
}

impl Selection {
    fn reader(&self, games: &Games) -> Result<Arc<Readers>, String> {
        let reader = if self.loader == DEFAULT_ID {
            Arc::new(Readers {
                loader: Loader::catalog(),
            })
        } else {
            games.select::<Readers>(Some(&self.loader))?.shared()
        };
        if self.adapter_revision.is_some() && self.adapter_revision != reader.loader.revision {
            return Err(format!(
                "加载器 {:?} 版本不一致，无法沿用原来的选择",
                self.loader
            ));
        }
        Ok(reader)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Solve {
    #[schemars(title = "求解器")]
    pub solver: Option<String>,
    #[serde(default)]
    #[schemars(title = "使用 HiGHS 列生成")]
    pub column_generation: bool,
    #[serde(default)]
    #[schemars(title = "接受预览中的近似假设")]
    pub allow_approximate: bool,
    #[serde(default)]
    #[schemars(title = "同时请求加载器导出结果")]
    pub export: bool,
    #[schemars(title = "要求与预览的模型版本一致（可选）")]
    pub revision: Option<String>,
}

/// Freeze the source and the installed reader. Native pricing and export
/// callbacks may borrow a compiler stack or a script VM, so each operation
/// performs its own single evaluation. Opening never pre-runs a preview.
pub struct Document {
    reader: Arc<Readers>,
    selection: Selection,
    source: String,
    // A successful text edit has already validated the exact bytes to save.
    edited: bool,
}

impl Document {
    pub fn loader(&self) -> &str {
        &self.selection.loader
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// Run the selected reader once for an independent analysis, without a
    /// solve or export. A preview revision covers even unused alternatives.
    pub fn compile(
        &self,
        expected_revision: Option<&str>,
        allow_approximate: bool,
    ) -> Result<Compiled, String> {
        self.reader
            .loader
            .compile(&self.source, expected_revision, allow_approximate)
            .map_err(|e| e.to_string())
    }

    pub fn evaluate(&self, request: Evaluation<'_>) -> Result<Report, String> {
        self.reader
            .loader
            .run(&self.source, request)
            .and_then(|result| result.report())
            .map_err(|e| e.to_string())
    }
}

impl metatorio_games::Document for Document {
    const GAME: &'static str = DEFAULT_ID;
    type Selection = Selection;
    type Solve = Solve;

    fn selection_schema(game: &Game) -> Value {
        let mut schema = schemars::schema_for!(Selection).to_value();
        let mut options = vec![json!({"const": DEFAULT_ID, "title": "内置活动目录"})];
        options.extend(game.choices::<Readers>().map(|reader| {
            json!({
                "const": reader.id, "title": format!("{} · {}", reader.label, reader.id)
            })
        }));
        schema["properties"]["loader"]["oneOf"] = Value::Array(options);
        schema
    }

    fn example(
        games: &Games,
        selection: Selection,
        registered: Option<&'static str>,
    ) -> Result<String, String> {
        let reader = selection.reader(games)?;
        let text = if selection.loader == DEFAULT_ID {
            registered
        } else {
            reader.loader.example.as_ref().map(|e| e.document.as_str())
        };
        text.map(str::to_owned)
            .ok_or_else(|| format!("加载器 {:?} 没有注册示例文档", selection.loader))
    }

    fn open(
        games: &Games,
        _: &mut Slots<'_>,
        source: Source<'_>,
        mut selection: Selection,
    ) -> Result<Self, String> {
        let reader = selection.reader(games)?;
        selection.adapter_revision = reader.loader.revision.clone();
        Ok(Self {
            reader,
            selection,
            source: source.document.to_owned(),
            edited: false,
        })
    }

    fn solve(&self, input: Solve) -> Result<impl Response, String> {
        let mode = match (input.column_generation, input.solver.as_deref()) {
            (true, None) => Mode::ColumnGeneration,
            (true, Some(_)) => return Err("列生成使用 HiGHS，请勿同时指定全量求解器".into()),
            (false, solver) => Mode::Full(solver),
        };
        let report = self.evaluate(
            Evaluation::new(mode)
                .allow_approximate(input.allow_approximate)
                .expect_revision(input.revision.as_deref())
                .export(input.export),
        )?;
        Ok(present(report, view))
    }

    fn warnings(&self) -> Vec<String> {
        if self.selection.adapter_revision.is_none() {
            return vec![format!(
                "加载器 {:?} 没有声明版本，再次打开时无法核对加载器实现",
                self.loader()
            )];
        }
        Vec::new()
    }
}

impl Writable for Document {
    fn save(&self) -> Result<String, String> {
        if !self.edited {
            self.evaluate(Evaluation::new(Mode::Preview))?;
        }
        Ok(self.source.clone())
    }

    fn selection(&self) -> Selection {
        self.selection.clone()
    }
}

/// Select a text editor by reader ID and the author's optional declaration.
/// This lookup is also used at installation and must not run a decoder.
/// Only the original reader can approve the bytes written by that editor.
pub struct Parameters;
impl Capability for Parameters {
    const GAME: &'static str = DEFAULT_ID;
    const ID: &'static str = "parameters";
    type Provider = dyn Fn(&str, Option<&TextEditor>) -> Option<TextEditor> + Send + Sync;
}

impl Parameters {
    fn editor(document: &Document, selected: Selected<'_, Self>) -> Result<TextEditor, String> {
        let id = document.loader();
        let editor = (selected.provider)(id, document.reader.loader.editor.as_ref());
        TextEditor::require(id, editor).map_err(|e| e.to_string())
    }
}

impl Editor for Parameters {
    type Document = Document;
    type Change = BTreeMap<String, String>;

    fn supports(document: &Document, selected: Selected<'_, Self>) -> Result<(), String> {
        Self::editor(document, selected).map(drop)
    }

    fn schema(document: &Document, selected: Selected<'_, Self>) -> Result<Value, String> {
        let editor = Self::editor(document, selected)?;
        let form = document
            .reader
            .loader
            .configure(&editor, document.source.clone(), Vec::new())
            .map_err(|e| e.to_string())?;
        Ok(Fields::schema_for(form.fields))
    }

    fn edit(
        document: &Document,
        draft: &mut <Document as Editable>::Draft<'_>,
        selected: Selected<'_, Self>,
        change: Self::Change,
    ) -> Result<(), String> {
        let editor = Self::editor(document, selected)?;
        let changes = change
            .into_iter()
            .map(|(id, value)| Change { id, value })
            .collect();
        *draft = Some((editor, changes));
        Ok(())
    }
}

impl Editable for Document {
    type Draft<'a> = Option<(TextEditor, Vec<Change>)>;

    fn propose(
        &self,
        apply: impl FnOnce(&mut Self::Draft<'_>) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        let mut draft = None;
        apply(&mut draft)?;
        let Some((editor, changes)) = draft else {
            return Ok(None);
        };
        let form = self
            .reader
            .loader
            .configure(&editor, self.source.clone(), changes)
            .map_err(|e| e.to_string())?;
        let Some(source) = form.document.filter(|text| text != &self.source) else {
            return Ok(None);
        };
        Ok(Some(Self {
            reader: self.reader.clone(),
            selection: self.selection.clone(),
            source,
            edited: true,
        }))
    }
}

/// Controls the optional full-model command. Validation on write or
/// archival recovery does not depend on an installed preview UI.
pub struct Preview;
impl Capability for Preview {
    const GAME: &'static str = DEFAULT_ID;
    const ID: &'static str = "preview";
    type Provider = dyn Fn(&Report) -> ReportView + Send + Sync;
}

impl Operation for Preview {
    type Document = Document;
    type Input = Empty;

    fn invoke<'a>(
        document: &'a Document,
        selected: Selected<'a, Self>,
        _: Empty,
    ) -> Result<impl Response + 'a, String> {
        Ok(present(
            document.evaluate(Evaluation::new(Mode::Preview))?,
            selected.provider,
        ))
    }
}

fn bound(row: Row) -> String {
    match row {
        Row::Equal(target) => format!("= {target}"),
        Row::AtLeast(min) => format!("≥ {min}"),
        Row::AtMost(max) => format!("≤ {max}"),
    }
}

fn view(report: &Report) -> ReportView {
    let mut output = ReportView::default();
    let model = report.model();
    output.fact("模型", &model.id);
    output.fact("模型版本", report.revision());
    if model.fidelity == Fidelity::Approximate {
        output.notes.push("近似模型，求解前请核对假设。".to_owned());
    }
    output.notes.extend(model.assumptions.iter().cloned());
    match report.outcome() {
        Outcome::Preview {
            activities, rows, ..
        } => {
            output.fact("成本单位", &model.cost_unit);
            output.table("约束", ["名称", "边界", "单位"], rows, |r| {
                [r.id.clone(), bound(r.bound), r.unit.clone()]
            });
            output.table(
                "可选活动",
                ["活动", "单位", "成本", "项数"],
                activities,
                |a| {
                    [
                        a.id.clone(),
                        a.unit.clone(),
                        a.cost.to_string(),
                        a.terms.len().to_string(),
                    ]
                },
            );
        }
        Outcome::Solved {
            solver,
            cost,
            max_violation,
            rows,
            activities,
            ..
        } => {
            output.fact("成本", format!("{cost} {}", model.cost_unit));
            output.fact("求解器", solver.label());
            output.fact("最大约束违反量", max_violation);
            output.table(
                "约束核对",
                ["名称", "实际值", "边界", "单位"],
                rows,
                |r| {
                    [
                        r.constraint.id.clone(),
                        r.total.to_string(),
                        bound(r.constraint.bound),
                        r.constraint.unit.clone(),
                    ]
                },
            );
            output.table(
                "已采用活动",
                ["活动", "用量", "单位", "成本"],
                activities,
                |a| {
                    [
                        a.id.clone(),
                        a.amount.to_string(),
                        a.unit.clone(),
                        a.cost.to_string(),
                    ]
                },
            );
        }
    }
    output
}
