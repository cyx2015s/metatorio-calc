//! The catalog owns immutable port geometry. A workspace backed by a file
//! must also check the file's current identity, even on a warm cache hit.
use metatorio_blueprint::FluidPortRegistry;
use metatorio_data::{dump, profile, store::PrototypeStore};
/// An optional disk binding captured with the exact catalog instance.
/// `installed` must be absent if the host has replaced the store under
/// the same name. A legacy alias by itself is never evidence of identity.
pub struct PortSource<'a> {
    pub context: &'a str,
    pub bytes: &'a [u8],
    pub installed: Option<&'a str>,
}

pub fn resolve_ports(
    store: &PrototypeStore,
    source: Option<PortSource<'_>>,
) -> Result<FluidPortRegistry, String> {
    let Some(source) = source else {
        return Ok(FluidPortRegistry::for_store(store));
    };
    let content = profile::context_id(source.bytes);
    if source.context != content {
        // Legacy document keys need not be hashes. A content key still has
        // to match even after an external host swaps a catalog underneath it.
        profile::check_binding(source.context, source.bytes)?;
    }
    let origin = dump::source_id(store);
    for expected in [origin, source.installed].into_iter().flatten() {
        if expected != content {
            return Err(format!(
                "上下文数据不匹配，需要 {expected}，文件实际为 {content}"
            ));
        }
    }
    if origin.is_none() && source.installed.is_none() {
        return Err("无法核对预载原型的蓝图数据来源，请从原始文件重新加载。".into());
    }
    // The file is a receipt only. All geometry, including preloaded stores
    // and detached documents, comes from the catalog used for the solve.
    Ok(FluidPortRegistry::for_store(store))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &[u8] =
        br#"{"recipe":{"press":{"results":[{"type":"item","name":"plate","amount":1}]}}}"#;
    const OTHER: &[u8] =
        br#"{"recipe":{"press":{"results":[{"type":"item","name":"plate","amount":2}]}}}"#;

    #[test]
    fn a_replaced_catalog_checks_its_own_bytes_even_under_the_same_alias() {
        let attached = dump::Source::new(RAW).parse_with(|_| Ok(())).unwrap().store;
        let preloaded = dump::parse(RAW).unwrap().store;
        for store in [&attached, &preloaded] {
            assert_eq!(
                resolve_ports(store, None)
                    .unwrap()
                    .recipe_output_stats("press")
                    .unwrap()
                    .mean_per_craft,
                1.
            );
        }
        for store in [&attached, &preloaded] {
            let read = |bytes| {
                resolve_ports(
                    store,
                    Some(PortSource {
                        context: "legacy",
                        bytes,
                        installed: None,
                    }),
                )
            };
            assert!(read(RAW).unwrap().recipe_output_stats("press").is_some());
            let error = read(OTHER).unwrap_err();
            assert!(error.contains("上下文数据不匹配"), "{error}");
        }
        // Naming an unrelated value-only import after a file's digest
        // must not authorize that file as a source of device geometry.
        let unrelated = PrototypeStore::load(&serde_json::from_slice(OTHER).unwrap()).unwrap();
        let key = profile::context_id(RAW);
        let error = resolve_ports(
            &unrelated,
            Some(PortSource {
                context: &key,
                bytes: RAW,
                installed: None,
            }),
        )
        .unwrap_err();
        assert!(error.contains("无法核对"), "{error}");
    }

    #[test]
    fn a_warm_projection_checks_each_read_and_never_crosses_contexts() {
        let id = profile::context_id(RAW);
        let store = dump::parse(RAW).unwrap().store;
        let read = |bytes| {
            resolve_ports(
                &store,
                Some(PortSource {
                    context: "legacy",
                    bytes,
                    installed: Some(&id),
                }),
            )
        };
        assert!(read(RAW).is_ok());
        assert!(read(OTHER).is_err());
        let next = dump::parse(OTHER).unwrap().store;
        let wrong = resolve_ports(
            &next,
            Some(PortSource {
                context: "legacy",
                bytes: OTHER,
                installed: Some(&id),
            }),
        );
        assert!(wrong.unwrap_err().contains("上下文数据不匹配"));
        assert_eq!(
            resolve_ports(&next, None)
                .unwrap()
                .recipe_output_stats("press")
                .unwrap()
                .mean_per_craft,
            2.
        );
        assert!(read(RAW).is_ok());
    }
}
