//! 品质按原型的 next 链排列。升级和降级均由到达的品质决定是否继续。

use crate::{context::Context, mechanic::quality_by_level};

/// 计算品质分布：base_quality 的产品按 `quality_bonus` 升级/降级到各级品质的概率
/// （返回与品质列表等长的概率向量，和为 1）。
///
/// `quality_bonus > 0`：正向升级（沿 next 链，chain_probability）；
/// `quality_bonus < 0`：降级（沿 previous 链）。`maximum_quality` 钳制升级上限。
pub fn calc_quality_distribution(
    ctx: &Context,
    quality_bonus: f64,
    base_quality: usize,
    maximum_quality: usize,
) -> Vec<f64> {
    let count = ctx.prototype.quality_order().len().max(1);
    let base = base_quality.min(count - 1);
    let mut result = vec![0.; count];
    result[base] = 1.;
    let up = quality_bonus > 0.;
    let end = if up {
        maximum_quality.clamp(base, count - 1)
    } else {
        0
    };
    if end == base || quality_bonus == 0. || !quality_bonus.is_finite() {
        return result;
    }
    let Some(origin) = quality_by_level(ctx, base) else {
        return result;
    };

    // The first roll belongs to the source. Each subsequent roll
    // belongs to the quality just reached (QualityPrototype).
    // Preserve overflow in the tail until after chaining. P(final = i)
    // is the difference of successive capped tail probabilities, so
    // a 2000% bonus with a 10% chain still reaches the third upgrade.
    let mut weight = quality_bonus.abs()
        * if up {
            origin.next_probability
        } else {
            origin.previous_probability
        };
    let mut level = base;
    while level != end && weight > 0. {
        let prob = weight.min(1.);
        result[level] -= prob;
        level = if up { level + 1 } else { level - 1 };
        result[level] = prob;
        if level == end {
            break;
        }
        let Some(reached) = quality_by_level(ctx, level) else {
            break;
        };
        weight *= if up {
            reached.chain_probability()
        } else {
            reached.previous_chain_probability()
        };
    }
    result
}

#[test]
fn a_chain_uses_the_grade_reached_in_both_directions() {
    use metatorio_data::store::PrototypeStore;
    use serde_json::json;
    // Same two endpoint controls as tests/factorio/products.py. UI order
    // and level numbers intentionally cannot substitute for the next links.
    for (origin, middle, up, down) in [
        (0., 1., [0., 0., 1.], [1., 0., 0.]),
        (1., 0., [0., 1., 0.], [0., 1., 0.]),
        (1., 0.25, [0., 0.75, 0.25], [0.25, 0.75, 0.]),
    ] {
        let store = PrototypeStore::load(&json!({"quality":{
            "normal":{"level":0,"next":"uncommon","next_probability":1,"chain_probability":origin},
            "uncommon":{"level":1,"order":"z","next":"rare","chain_probability":middle,
                "previous_chain_probability":middle},
            "rare":{"level":4,"order":"a","previous_probability":1,"previous_chain_probability":origin}
        }})).unwrap();
        let game = crate::context::GameState::default();
        let ctx = Context::new(&store, &game);
        assert_eq!(calc_quality_distribution(&ctx, 1., 0, 2), up);
        assert_eq!(calc_quality_distribution(&ctx, -1., 2, 2), down);
        assert_eq!(calc_quality_distribution(&ctx, 0.5, 0, 1), [0.5, 0.5, 0.]);
    }
}

#[test]
fn vanilla_chain_keeps_the_overflow_in_the_upper_tail() {
    let game = crate::context::GameState::default();
    let ctx = Context::new(&crate::factorio::VANILLA, &game);
    let distribution = calc_quality_distribution(&ctx, 0.5, 0, 4);
    let expected = [0.5, 0.45, 0.045, 0.0045, 0.0005];
    assert_eq!(distribution.len(), expected.len());
    for (actual, expected) in distribution.iter().zip(expected) {
        assert!(
            (actual - expected).abs() < 1e-12,
            "distribution: {distribution:?}"
        );
    }

    let overflow = calc_quality_distribution(&ctx, 20.0, 0, 4);
    let expected_overflow = [0.0, 0.0, 0.8, 0.18, 0.02];
    assert_eq!(overflow.len(), expected_overflow.len());
    for (actual, expected) in overflow.iter().zip(expected_overflow) {
        assert!((actual - expected).abs() < 1e-12, "overflow: {overflow:?}");
    }
}

#[test]
fn downgrade_overflow_keeps_lower_qualities_first() {
    let mut qualities = serde_json::Map::new();
    for level in 0..5 {
        let name = if level == 0 {
            "normal".to_string()
        } else {
            format!("quality-{level}")
        };
        qualities.insert(
            name.clone(),
            serde_json::json!({
                "name": name,
                "level": level,
                "next": if level < 4 {
                    Some(format!("quality-{}", level + 1))
                } else {
                    None
                },
                "next_probability": 1.0,
                "chain_probability": 0.1,
                "previous_probability": 1.0,
                "previous_chain_probability": 0.1
            }),
        );
    }
    let store = metatorio_data::store::PrototypeStore::load(&serde_json::json!({
        "quality": qualities
    }))
    .unwrap();
    let game = crate::context::GameState {
        qualities: vec![
            "normal".to_string(),
            "quality-1".to_string(),
            "quality-2".to_string(),
            "quality-3".to_string(),
            "quality-4".to_string(),
        ],
        max_quality: 4,
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let distribution = calc_quality_distribution(&ctx, -20.0, 4, 4);
    let expected = [0.02, 0.18, 0.8, 0.0, 0.0];
    assert_eq!(distribution.len(), expected.len());
    for (actual, expected) in distribution.iter().zip(expected) {
        assert!(
            (actual - expected).abs() < 1e-12,
            "distribution: {distribution:?}"
        );
    }
}
