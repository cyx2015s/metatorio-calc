//! Historical maps kept the first position and last value. Reproduce that
//! rule exactly once, before entities are allocated. Every repair protects
//! the source file from automatic saves. Ordinary targets are additive.
use crate::ProjectDocument;
use metatorio_core::resource::Resource;
use metatorio_factorio_model::{Diagnostic, ExternalInput, TargetExpression};
use std::{borrow::Cow, collections::HashMap, hash::Hash};

#[derive(Default)]
struct Merges {
    total: usize,
    details: Vec<String>,
}

impl Merges {
    /// Group by full resource identity, never by a possibly repeated file ID.
    /// Allocate the replacement values only when a conflict actually occurs.
    fn collapse<T, F: Clone + Eq + Hash>(
        &mut self,
        rows: &mut Vec<T>,
        key: impl Fn(&T) -> Cow<'_, F>,
        value: impl Fn(&T) -> f64,
        set: impl Fn(&mut T, f64),
        describe: impl Fn(&T, &T, f64) -> String,
    ) {
        if rows.len() < 2 {
            return;
        }
        const DETAILS_PER_RULE: usize = 32;
        let mut first = HashMap::with_capacity(rows.len());
        let mut values = None;
        let mut duplicates = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let retained = *first.entry(key(row)).or_insert(i);
            if retained == i {
                continue;
            }
            self.total += 1;
            let next = values
                .get_or_insert_with(|| rows.iter().map(|r| Some(value(r))).collect::<Vec<_>>());
            next[retained] = Some(value(row));
            next[i] = None;
            if self.details.len() + duplicates.len() < DETAILS_PER_RULE {
                duplicates.push((retained, i));
            }
        }
        let Some(values) = values else { return };
        for (retained, i) in duplicates {
            self.details.push(describe(
                &rows[retained],
                &rows[i],
                values[retained].unwrap(),
            ));
        }
        let mut iter = values.into_iter();
        rows.retain_mut(|row| match iter.next().unwrap() {
            Some(v) => {
                set(row, v);
                true
            }
            None => false,
        });
    }

    fn prices(&mut self, rows: &mut Vec<ExternalInput<Resource>>, label: &str) {
        self.collapse(rows, |r| r.flow.purchase_port(), |r|r.penalty, |r,v| r.penalty=v, |first,other,effective| {
            let kept=first.id.0;
            let dropped=other.id.0;
            format!("{label} 的外供 #{kept} 与 #{dropped} 重复（{}、{}），已合并到 #{kept}，按文件顺序保留最后的价格 {effective}。", first.penalty, other.penalty)
        });
    }

    fn expressions<F: Clone + Eq + Hash>(&mut self, rows: &mut [TargetExpression<F>], label: &str) {
        for expression in rows {
            let id = expression.id.0;
            self.collapse(&mut expression.terms, |r|Cow::Borrowed(&r.flow), |r|r.coefficient, |r,v| r.coefficient=v, |first,other,effective| {
                let kept=first.id.0;
                let dropped=other.id.0;
                format!("{label} 的目标表达式 #{id} 中，项 #{kept} 与 #{dropped} 的资源重复（系数 {}、{}），已合并到 #{kept}，按文件顺序保留最后的系数 {effective}。", first.coefficient,other.coefficient)
            });
        }
    }

    fn report(
        mut self,
        project: &str,
        code: &'static str,
        kind: &str,
    ) -> impl Iterator<Item = Diagnostic> {
        if self.total > 0 {
            self.details.push(format!(
                "项目「{project}」已合并 {} 条重复{kind}，列出其中 {} 条。原文件保留，请将结果另存。",
                self.total,self.details.len()
            ));
        }
        self.details
            .into_iter()
            .map(move |message| Diagnostic::new(code, message))
    }
}

fn item_flow_notice(project: &ProjectDocument) -> Option<Diagnostic> {
    // A project rate still matters if every current factory overrides it.
    let scopes: Vec<_> = project.rate_scopes().collect();
    (!scopes.is_empty()).then(|| Diagnostic::new("gross-item-flow-cost", format!(
        "项目「{}」保留了原有的本地物品流量费率（{}）。旧版只按内置配方各物品的净流量绝对值计费，现按所有本地活动的物品输入与输出之和计费，返还物进出各计一次。成本和最优方案可能改变，请检查后另存。",
        project.name, scopes.join("、")
    )))
}

pub(super) fn normalize_flows(
    project: &mut ProjectDocument,
    origin: &crate::document::FileOrigin,
    index: usize,
) -> Vec<Diagnostic> {
    let mut prices = Merges::default();
    let mut terms = Merges::default();
    if origin.legacy_lists {
        for scope in &mut project.scopes {
            prices.prices(&mut scope.external_inputs, &scope.name);
            terms.expressions(&mut scope.target_expressions, &scope.name);
        }
    }
    let inactive = (origin.is_legacy() && project.has_zero_terms())
        .then(|| Diagnostic::new("inactive-zero-term", format!(
            "项目「{}」含零系数目标项。旧版可能为这些资源取消平衡约束。现已保留零项并停止其数学作用。如需免费供应，请显式添加零价外供。请检查结果并另存。", project.name
        )));
    let fuel = (origin.ordered_fuels && project.uses_fuel_ports()).then(|| Diagnostic::new(
        "fuel-category-sets",
        format!("项目「{}」含物品燃料端口。类别次序和重复项不再区分资源，同一地点、方向和燃尽条件的等价类别集合共用一个余额。外供、目标或预算可能改变，请检查后另存。", project.name)
    ));
    let mut notices: Vec<_> = prices
        .report(&project.name, "merged-external-price", "外供")
        .chain(terms.report(&project.name, "merged-expression-flow", "目标表达式项"))
        .chain(fuel)
        .chain(inactive)
        .chain(
            origin
                .is_legacy()
                .then(|| item_flow_notice(project))
                .flatten(),
        )
        .collect();
    if origin.remapped.contains_key(&index) {
        notices.push(Diagnostic::new("remapped-duplicate-id",format!("项目「{}」有同号工厂，已按原顺序重新分配冲突编号并同步行标记。请核对后另存，原文件保留。",project.name)));
    }
    if origin.legacy_milestones && project.prototype_milestones() {
        notices.push(Diagnostic::new("prototype-milestones", format!(
            "项目「{}」使用旧式里程碑，已转换为按原型分组的地址。请核对解锁条件后另存，原文件保留。", project.name
        )));
    }
    if notices.is_empty() && origin.is_legacy() {
        notices.push(Diagnostic::new("format-upgrade", format!(
            "项目「{}」来自旧版工程。新工程将声明所需能力，旧软件无法打开。已保护原件，请另存副本。", project.name
        )));
    }
    notices
}
