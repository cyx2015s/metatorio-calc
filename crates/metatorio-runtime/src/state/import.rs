//! Historical maps kept the first position and last value. Reproduce that
//! rule exactly once, before entities are allocated. Every repair protects
//! the source file from automatic saves. Ordinary targets are additive.
use crate::{Diagnostic, ExternalInput, ProjectDocument, TargetExpression, flow::FlowKey};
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

    fn prices<F: FlowKey>(&mut self, rows: &mut Vec<ExternalInput<F>>, label: &str) {
        self.collapse(rows, |r| r.flow.purchase_port(), |r|r.penalty, |r,v| r.penalty=v, |first,other,effective| {
            let kept=first.id.0;
            let dropped=other.id.0;
            format!("{label} 的外供 #{kept} 与 #{dropped} 重复（{}、{}），已合并到 #{kept}，保留旧工程实际生效的价格 {effective}。", first.penalty, other.penalty)
        });
    }

    fn expressions<F: Clone + Eq + Hash>(&mut self, rows: &mut [TargetExpression<F>], label: &str) {
        for expression in rows {
            let id = expression.id.0;
            self.collapse(&mut expression.terms, |r|Cow::Borrowed(&r.flow), |r|r.coefficient, |r,v| r.coefficient=v, |first,other,effective| {
                let kept=first.id.0;
                let dropped=other.id.0;
                format!("{label} 的目标表达式 #{id} 中，项 #{kept} 与 #{dropped} 的资源重复（系数 {}、{}），已合并到 #{kept}，保留旧工程实际生效的系数 {effective}。", first.coefficient,other.coefficient)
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

fn item_flow_notice(project: &ProjectDocument, version: u32) -> Option<Diagnostic> {
    if version >= crate::document::GROSS_ITEM_FLOW_SCHEMA_VERSION {
        return None;
    }
    // Check stored rates, including a project default masked by every current
    // factory. Removing an override or creating a factory can expose it later.
    let positive =
        |costs: &crate::document::OrbitalTransportCosts| costs.item_flow_penalty_per_sec > 0.;
    let local = |settings: &crate::LocalSettings| {
        settings
            .value::<crate::settings::fields::OrbitalTransportCosts>()
            .is_some_and(positive)
    };
    let mut scopes = Vec::new();
    if positive(&project.settings.orbital_transport_costs) {
        scopes.push("项目默认值");
    }
    if project.factories.iter().any(|f| local(&f.overrides)) {
        scopes.push("普通工厂覆盖");
    }
    if project.universes.iter().any(|u| local(&u.overrides)) {
        scopes.push("宇宙工厂覆盖");
    }
    (!scopes.is_empty()).then(|| Diagnostic::new("gross-item-flow-cost", format!(
        "项目「{}」保留了原有的本地物品流量费率（{}）。旧版只按内置配方各物品的净流量绝对值计费，现按所有本地活动的物品输入与输出之和计费，返还物进出各计一次。成本和最优方案可能改变，请检查后另存。",
        project.name, scopes.join("、")
    )))
}

pub(super) fn normalize_flows(project: &mut ProjectDocument, version: u32) -> Vec<Diagnostic> {
    let mut prices = Merges::default();
    let mut terms = Merges::default();
    for f in &mut project.factories {
        prices.prices(&mut f.external_inputs, &f.name);
        terms.expressions(&mut f.target_expressions, &f.name);
    }
    for u in &mut project.universes {
        prices.prices(&mut u.external_inputs, &u.name);
        terms.expressions(&mut u.target_expressions, &u.name);
    }
    let inactive = (version < crate::document::ZERO_TERM_SCHEMA_VERSION && project.has_zero_terms())
        .then(|| Diagnostic::new("inactive-zero-term", format!(
            "项目「{}」含零系数目标项。旧版可能为这些资源取消平衡约束。现已保留零项并停止其数学作用。如需免费供应，请显式添加零价外供。请检查结果并另存。", project.name
        )));
    prices
        .report(&project.name, "merged-external-price", "外供")
        .chain(terms.report(&project.name, "merged-expression-flow", "目标表达式项"))
        .chain(inactive)
        .chain(item_flow_notice(project, version))
        .collect()
}
