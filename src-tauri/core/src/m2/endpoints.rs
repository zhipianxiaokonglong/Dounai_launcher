//! 运行时端点清单：启动器把实例端口映射成 Dounai 可直接使用的 HTTP 地址。
//!
//! 数据面三层取 active 实例的规范端口；DexKit 作为第四个上游取
//! `dounai/dexkit` 或 `local/dexkit` 首选 auxiliary 实例的端口（规范保留 8104）。
//! 本模块只做纯构建与校验，不读写文件、不发起请求；落盘与注入由桌面壳负责。
//!
//! 为什么需要它：Dounai 侧端点写死在 8101-8104，而启动器给非 active 实例与
//! auxiliary 分配 18101+ 备用端口。切 active 或安装第二个实例后，Dounai 仍连
//! 旧地址，表现为「连不上上游」。清单一处生成、Dounai 读取，消除两侧漂移。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::lifecycle::{RoleSpec, RolesDoc};
use crate::m2::installed::{InstalledState, Instance};
use crate::manifest::Role;

/// 端点清单的 schema 版本。字段增删必须升版本，Dounai 侧按版本决定是否忽略。
pub const ENDPOINTS_SCHEMA_VERSION: u8 = 1;
/// 官方 DexKit 的 module_id。本地源码目录登记的 DexKit 是 `local/dexkit`，
/// 两者都通过 [`is_dexkit_module`] 匹配；不按 auxiliary_kind 猜测，避免把别的旁路模块当成 DexKit。
pub const DEXKIT_MODULE_ID: &str = "dounai/dexkit";
pub const DEXKIT_KEY: &str = "dexkit";
/// 第四个上游 DexKit 的规范端口，与 Dounai 客户端默认地址一致。
/// 多个 DexKit 实例时由 `instance_id` 字典序首个实例占用，其余退到备用端口段。
pub const DEXKIT_CANONICAL_PORT: u16 = 8104;

/// DexKit 的 module_id 判定：取 namespace 后的末段，忽略大小写等于 `dexkit`。
/// 兼容官方包 `dounai/dexkit`、本地目录 `local/dexkit` 及未来的第三方 namespace。
pub fn is_dexkit_module(module_id: &str) -> bool {
    module_id
        .rsplit(['/', '\\'])
        .next()
        .is_some_and(|tail| tail.eq_ignore_ascii_case("dexkit"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointsDoc {
    pub schema_version: u8,
    pub generated_at: String,
    /// 每层一个 URL。缺项表示该角色没有 active 实例，读取方应保留自身旧值。
    pub endpoints: BTreeMap<String, String>,
}

impl EndpointsDoc {
    /// 校验：版本正确、时间为 UTC 秒、地址仅 loopback、键名只含已知角色与 dexkit。
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != ENDPOINTS_SCHEMA_VERSION {
            return Err(format!("端点清单版本非法：{}", self.schema_version));
        }
        if crate::m2::parse_utc(&self.generated_at).is_none() {
            return Err("端点清单时间格式非法".into());
        }
        for (key, url) in &self.endpoints {
            if !known_key(key) {
                return Err(format!("端点清单含未知键：{key}"));
            }
            validate_loopback_url(url).map_err(|error| format!("端点清单 {key} 非法：{error}"))?;
        }
        Ok(())
    }

    pub fn url(&self, key: &str) -> Option<&str> {
        self.endpoints.get(key).map(String::as_str)
    }
}

fn known_key(key: &str) -> bool {
    matches!(key, "input" | "llm" | "output" | DEXKIT_KEY)
}

/// 只接受 http + loopback，禁止把管理页或外部地址写进清单。
pub fn validate_loopback_url(url: &str) -> Result<(), String> {
    let rest = url.strip_prefix("http://").ok_or("只接受 http 协议")?;
    let (host, tail) = rest.split_once('/').unwrap_or((rest, ""));
    let (host_name, port) = if let Some(port) = host.strip_prefix("[::1]:") {
        ("[::1]", port)
    } else {
        let (name, port) = host.rsplit_once(':').ok_or("地址缺端口")?;
        (name, port)
    };
    if !matches!(host_name, "127.0.0.1" | "localhost" | "[::1]") {
        return Err("只接受回环地址".into());
    }
    let port: u16 = port.parse().map_err(|_| "端口非法")?;
    if port == 0 {
        return Err("端口非法".into());
    }
    if !tail.is_empty() && !tail.starts_with("v1/") && !tail.starts_with("api/") {
        return Err("路径前缀非法".into());
    }
    Ok(())
}

/// Dounai 的适配器会自己拼 `/v1/...` 路径，清单只给服务根地址。
/// `RolesDoc` 的 health path 不参与拼接，避免把探针路径带进业务端点。
fn endpoint_url(host: &str, port: u16, _spec: Option<&RoleSpec>) -> Option<String> {
    Some(format!("http://{host}:{port}/"))
}

/// 按 active 槽与端口分配表构建清单。ports 来自 lifecycle_ops::assign_ports。
///
/// - 三层的数据面角色取 active 实例；没有 active 时不写该项。
/// - DexKit 取 module_id 末段为 `dexkit`（`dounai/dexkit` 或 `local/dexkit`）的
///   首个 auxiliary 实例；多个实例按 instance_id 字典序取第一个，避免顺序抖动。
/// - shell 不产生端点；它自己就是要被注入的一方。
pub fn build_endpoints(
    state: &InstalledState,
    roles: &RolesDoc,
    instances: &[Instance],
    ports: &BTreeMap<String, Option<u16>>,
    generated_at: String,
) -> EndpointsDoc {
    let mut endpoints = BTreeMap::new();
    let host = "127.0.0.1";

    for role in [Role::Input, Role::Llm, Role::Output] {
        let key = match role {
            Role::Input => "input",
            Role::Llm => "llm",
            Role::Output => "output",
            _ => unreachable!(),
        };
        let id = state.active.get(key);
        let instance = id.and_then(|id| state.instances.get(id));
        let port = instance
            .and_then(|i| ports.get(&i.instance_id))
            .copied()
            .flatten();
        if let (Some(port), Some(instance)) = (port, instance) {
            if instance.role == role {
                if let Some(url) = endpoint_url(host, port, roles.spec(role)) {
                    endpoints.insert(key.to_string(), url);
                }
            }
        }
    }

    let mut dexkit: Vec<&Instance> = instances
        .iter()
        .filter(|i| i.role == Role::Auxiliary && is_dexkit_module(&i.module_id))
        .collect();
    dexkit.sort_by(|a, b| a.instance_id.cmp(&b.instance_id));
    if let Some(instance) = dexkit.first() {
        if let Some(port) = ports.get(&instance.instance_id).copied().flatten() {
            endpoints.insert(DEXKIT_KEY.to_string(), format!("http://{host}:{port}/"));
        }
    }

    EndpointsDoc {
        schema_version: ENDPOINTS_SCHEMA_VERSION,
        generated_at,
        endpoints,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::RolesDoc;
    use crate::m2::installed::Instance;
    use crate::m2::{Category, InstanceSourceKind, Verdict};
    use crate::manifest::Role;

    fn instance(id: &str, module_id: &str, role: Role) -> Instance {
        Instance {
            instance_id: id.into(),
            module_id: module_id.into(),
            variant: "stable".into(),
            version: "1.0.0".into(),
            package_seq: 1,
            role,
            category: Category::Core,
            publisher_fp: None,
            verdict: Verdict::A,
            confirmed_at: "2026-01-01T00:00:00Z".into(),
            installed_at: "2026-01-01T00:00:00Z".into(),
            source_kind: InstanceSourceKind::Zip,
            engine: Default::default(),
            source_path: None,
            source_id: None,
            git: None,
            pinned: true,
            auto_update: false,
            zip_sha256: None,
            expected_signer_fp: None,
            signature_present: None,
            allow_unsigned_once: None,
            head_confirmed: None,
            data_dir: None,
            manifest_path: None,
            note: None,
        }
    }

    fn state() -> InstalledState {
        let mut s = InstalledState::new();
        s.active.insert("input".into(), "input@stable".into());
        s.active.insert("llm".into(), "llm@stable".into());
        s.instances.insert(
            "input@stable".into(),
            instance("input@stable", "dounai/dounai-input", Role::Input),
        );
        s.instances.insert(
            "llm@stable".into(),
            instance("llm@stable", "dounai/omninexus", Role::Llm),
        );
        s.instances.insert(
            "dexkit@nightly".into(),
            instance("dexkit@nightly", DEXKIT_MODULE_ID, Role::Auxiliary),
        );
        s
    }

    fn ports() -> BTreeMap<String, Option<u16>> {
        BTreeMap::from([
            ("input@stable".into(), Some(8101)),
            ("llm@stable".into(), Some(18102)),
            ("dexkit@nightly".into(), Some(18101)),
        ])
    }

    #[test]
    fn builds_active_and_auxiliary_endpoints() {
        let doc = build_endpoints(
            &state(),
            &RolesDoc::embedded().unwrap(),
            &state().instances.values().cloned().collect::<Vec<_>>(),
            &ports(),
            "2026-12-17T00:00:00Z".into(),
        );
        assert_eq!(doc.url("input"), Some("http://127.0.0.1:8101/"));
        assert_eq!(doc.url("llm"), Some("http://127.0.0.1:18102/"));
        assert_eq!(doc.url(DEXKIT_KEY), Some("http://127.0.0.1:18101/"));
        assert!(doc.url("output").is_none());
        assert!(doc.validate().is_ok());
    }

    #[test]
    fn absent_active_role_is_omitted_not_faked() {
        let mut s = state();
        s.active.remove("llm");
        let doc = build_endpoints(
            &s,
            &RolesDoc::embedded().unwrap(),
            &s.instances.values().cloned().collect::<Vec<_>>(),
            &ports(),
            "2026-12-17T00:00:00Z".into(),
        );
        assert!(doc.url("llm").is_none());
    }

    #[test]
    fn local_dexkit_auxiliary_is_recognized() {
        let mut s = state();
        s.instances.remove("dexkit@nightly");
        s.instances.insert(
            "local/dexkit@local".into(),
            instance("local/dexkit@local", "local/dexkit", Role::Auxiliary),
        );
        // 列顺序故意把非 DexKit auxiliary 放前面，确认不是按任意 auxiliary 取端口。
        let instances = vec![
            instance("local/aux-notes@local", "local/aux-notes", Role::Auxiliary),
            s.instances["local/dexkit@local"].clone(),
        ];
        let ports = BTreeMap::from([
            ("input@stable".into(), Some(8101)),
            ("local/aux-notes@local".into(), Some(18101)),
            ("local/dexkit@local".into(), Some(18102)),
        ]);
        let doc = build_endpoints(
            &s,
            &RolesDoc::embedded().unwrap(),
            &instances,
            &ports,
            "2026-12-17T00:00:00Z".into(),
        );
        assert_eq!(doc.url(DEXKIT_KEY), Some("http://127.0.0.1:18102/"));
        assert!(is_dexkit_module("dounai/dexkit"));
        assert!(is_dexkit_module("Local/DexKit"));
        assert!(!is_dexkit_module("local/dexkit-notes"));
        assert!(!is_dexkit_module("local/aux-notes"));
    }

    #[test]
    fn multiple_dexkit_instances_pick_lexicographically_first() {
        let mut s = state();
        s.instances.remove("dexkit@nightly");
        let a = instance("local/dexkit@a", "local/dexkit", Role::Auxiliary);
        let b = instance("local/dexkit@b", "dounai/dexkit", Role::Auxiliary);
        s.instances.insert(a.instance_id.clone(), a.clone());
        s.instances.insert(b.instance_id.clone(), b.clone());
        let ports = BTreeMap::from([
            ("local/dexkit@a".into(), Some(18102)),
            ("local/dexkit@b".into(), Some(18101)),
        ]);
        // 即使 b 的端口更小，也按 instance_id 字典序取 a，结果稳定。
        let doc = build_endpoints(
            &s,
            &RolesDoc::embedded().unwrap(),
            &[b, a],
            &ports,
            "2026-12-17T00:00:00Z".into(),
        );
        assert_eq!(doc.url(DEXKIT_KEY), Some("http://127.0.0.1:18102/"));
    }

    #[test]
    fn url_validation_rejects_remote_and_non_http() {
        assert!(validate_loopback_url("http://127.0.0.1:8101/").is_ok());
        assert!(validate_loopback_url("http://localhost:18101/").is_ok());
        assert!(validate_loopback_url("http://[::1]:18101/").is_ok());
        assert!(validate_loopback_url("https://127.0.0.1:8101/").is_err());
        assert!(validate_loopback_url("http://192.168.1.2:8101/").is_err());
        assert!(validate_loopback_url("http://127.0.0.1:0/").is_err());
        assert!(validate_loopback_url("http://[::1]/").is_err());
    }
}
