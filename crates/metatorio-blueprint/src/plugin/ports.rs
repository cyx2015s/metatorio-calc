//! The catalog owns immutable port geometry. A workspace backed by a file
//! must also check the file's current identity, even on a warm cache hit.
use crate::FluidPortRegistry;
use metatorio_data::{dump, profile, store::PrototypeStore};
use std::sync::OnceLock;

/// Only a preloaded catalog missing the import pass needs a decoder cache.
/// Keep the content ID with the result, even if a host reuses its slot.
pub struct CachedPorts {
    content: String,
    ports: Result<FluidPortRegistry, String>,
}

/// An optional disk binding captured with the exact catalog instance.
/// `installed` must be absent if the host has replaced the store under
/// the same name. A legacy alias by itself is never evidence of identity.
pub struct PortSource<'a> {
    pub context: &'a str,
    pub bytes: &'a [u8],
    pub installed: Option<(&'a str, &'a OnceLock<CachedPorts>)>,
}

pub fn resolve_ports(
    store: &PrototypeStore,
    source: Option<PortSource<'_>>,
) -> Result<FluidPortRegistry, String> {
    let attached = || {
        let ports = store
            .resource::<FluidPortRegistry>()
            .ok_or("当前目录缺少蓝图设备数据。请启用蓝图服务后重新载入原型。")?;
        ports.check_profile(Some(store))?;
        Ok(ports.clone())
    };
    let Some(source) = source else {
        return attached();
    };
    let content = profile::context_id(source.bytes);
    if source.context != content {
        // Legacy document keys need not be hashes. A content key still has
        // to match even after an external host swaps a catalog underneath it.
        profile::check_binding(source.context, source.bytes)?;
    }
    let origin = dump::source_id(store);
    for expected in [origin, source.installed.map(|(id, _)| id)]
        .into_iter()
        .flatten()
    {
        if expected != content {
            return Err(format!(
                "上下文数据不匹配，需要 {expected}，文件实际为 {content}"
            ));
        }
    }
    let decode = || {
        let dump =
            serde_json::from_slice(source.bytes).map_err(|e| format!("解析上下文数据失败: {e}"))?;
        let ports = FluidPortRegistry::from_raw_dump(&dump);
        ports.check_profile(Some(store))?;
        Ok(ports)
    };
    if origin.is_none() && source.installed.is_none() {
        // Report mismatched force choices where possible. Even identical
        // choices do not prove that the full device geometry is identical.
        if store.profile_id().is_some() {
            decode()?;
        }
        return Err("无法核对预载原型的蓝图数据来源，请从原始文件重新加载。".into());
    }
    if store.resource::<FluidPortRegistry>().is_some() {
        return attached();
    }
    let Some((_, cache)) = source.installed else {
        return decode();
    };
    let cached = cache.get_or_init(|| CachedPorts {
        content: content.clone(),
        ports: decode(),
    });
    if cached.content != content {
        return Err("蓝图设备缓存与当前原型目录不匹配".into());
    }
    cached.ports.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::{CatalogPass, PortPass};

    const RAW: &[u8] =
        br#"{"recipe":{"press":{"results":[{"type":"item","name":"plate","amount":1}]}}}"#;
    const OTHER: &[u8] =
        br#"{"recipe":{"press":{"results":[{"type":"item","name":"plate","amount":2}]}}}"#;

    #[test]
    fn a_replaced_catalog_checks_its_own_bytes_even_under_the_same_alias() {
        let attached = dump::Source::new(RAW)
            .parse_with(|b| PortPass.attach(b))
            .unwrap()
            .store;
        let preloaded = dump::parse(RAW).unwrap().store;
        assert!(resolve_ports(&attached, None).is_ok());
        assert!(resolve_ports(&preloaded, None).is_err());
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
    fn a_warm_fallback_checks_each_read_and_never_crosses_contexts() {
        let cache = OnceLock::new();
        let id = profile::context_id(RAW);
        let store = dump::parse(RAW).unwrap().store;
        let read = |bytes| {
            resolve_ports(
                &store,
                Some(PortSource {
                    context: "legacy",
                    bytes,
                    installed: Some((&id, &cache)),
                }),
            )
        };
        assert!(read(RAW).is_ok());
        assert!(cache.get().is_some());
        assert!(read(OTHER).is_err());
        let next = dump::parse(OTHER).unwrap().store;
        let wrong = resolve_ports(
            &next,
            Some(PortSource {
                context: "legacy",
                bytes: OTHER,
                installed: Some((&profile::context_id(OTHER), &cache)),
            }),
        );
        assert!(wrong.unwrap_err().contains("缓存"));
        assert!(read(RAW).is_ok());
    }
}
