//! zip 发布包与 dir 目录实例共用的完整 module-v2 manifest。
//!
//! 环境引擎用的 `crate::manifest::ModuleManifestV2` 只取运行时字段；这里保留
//! 全字段与原始 JSON，因为签名覆盖的是剔除 `signature` 后的整份 manifest。

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::m2::{is_hash, reserved_env_key, valid_env_key, M2Error, SUPPORTED_ALGO};
use crate::manifest::{HealthSpec, Role, RuntimeSpec};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Publisher {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requires {
    pub launcher: String,
    #[serde(default)]
    pub contract: Option<String>,
    #[serde(default)]
    pub roles_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    pub network: Vec<String>,
    pub filesystem: Vec<String>,
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageEntry {
    pub command: String,
    #[serde(default)]
    pub working_dir: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub health: Option<HealthSpec>,
}

/// 可选的容器运行声明。随模块包一起受 K1 验签。
///
/// 只描述「怎么构建和运行这个包」，不持有任何启动器侧状态。
/// 端口映射、探针 token 与镜像源由桌面壳决定，不进这里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerSpec {
    /// 包内相对路径，指向随包验签的 Dockerfile。
    pub dockerfile: String,
    /// Dockerfile 第一行 FROM 的镜像引用。
    pub base_image: String,
    /// 容器内监听端口。
    pub internal_port: u16,
    /// 可选。声明后核对拉到的 base 镜像 digest。
    #[serde(default)]
    pub base_digest: Option<String>,
    /// 容器内需要挂载实例数据目录的路径。
    #[serde(default)]
    pub volume_paths: Vec<String>,
    /// 容器专属环境变量。
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// 契约探测 Bearer token 所在的变量名。只写键名，值由启动器生成。
    #[serde(default)]
    pub probe_token_env: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureBlock {
    pub algo: String,
    pub pubkey: String,
    pub key_id: String,
    pub signed_at: String,
    pub value: String,
}

impl SignatureBlock {
    /// 空 value 表示未签名，按 C 类处理。
    pub fn is_signed(&self) -> bool {
        !self.value.trim().is_empty()
    }
}

fn empty_value() -> serde_json::Value {
    serde_json::Value::Null
}

/// 老包没有包序列，按第一版修订读。
pub fn default_package_seq() -> u64 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageManifest {
    pub schema_version: u8,
    pub module_id: String,
    pub name: String,
    pub version: String,
    #[serde(default = "default_package_seq")]
    pub package_seq: u64,
    pub variant: String,
    pub role: Role,
    pub category: super::Category,
    pub publisher: Publisher,
    pub requires: Requires,
    pub entry: PackageEntry,
    pub ports: Vec<u16>,
    pub permissions: Permissions,
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub runtime: Option<RuntimeSpec>,
    #[serde(default)]
    pub container: Option<ContainerSpec>,
    #[serde(default)]
    pub signature: Option<SignatureBlock>,
    #[serde(default)]
    pub depends_on: Vec<Role>,
    #[serde(default)]
    pub auxiliary_kind: Option<String>,
    /// 原始 JSON。验签必须用原文，不能丢失未知字段或改变键顺序语义。
    #[serde(skip, default = "empty_value")]
    pub raw: serde_json::Value,
}

impl PackageManifest {
    pub fn parse(text: &str) -> Result<Self, M2Error> {
        let raw: serde_json::Value = serde_json::from_str(text)?;
        let mut manifest: Self = serde_json::from_value(raw.clone())?;
        manifest.raw = raw;
        manifest.validate_shape()?;
        Ok(manifest)
    }

    /// 契约层用 ajv 做完整校验；这里挡住会影响判定与落盘的关键约束。
    pub fn validate_shape(&self) -> Result<(), M2Error> {
        if self.schema_version != 2 {
            return Err(M2Error::Invalid("schema_version 必须为 2".into()));
        }
        if !valid_module_id(&self.module_id) {
            return Err(M2Error::Invalid(format!(
                "module_id 必须是 namespace/name：{}",
                self.module_id
            )));
        }
        crate::m2::semver_cmp(&self.version, "0.0.0")?;
        if self.package_seq < 1 {
            return Err(M2Error::Invalid("package_seq 必须不小于 1".into()));
        }
        if !valid_variant(&self.variant) {
            return Err(M2Error::Invalid(format!("variant 非法：{}", self.variant)));
        }
        for banned in [
            "instance_id",
            "source_kind",
            "publisher_fp",
            "trust",
            "official",
        ] {
            if self.raw.get(banned).is_some() {
                return Err(M2Error::Invalid(format!("manifest 不得自述 {banned}")));
            }
        }
        if self.role == Role::Shell {
            // zip 实例解压到 data_root/instances/<key>/package，dir 实例指用户源码目录，
            // 两者都由 {module_dir} 给出；{install_root} 是只读程序根，包内 exe 不在那里。
            if !self.entry.command.contains("{module_dir}") {
                return Err(M2Error::Invalid(
                    "shell 的 command 必须含 {module_dir}".into(),
                ));
            }
        } else {
            if !self.entry.command.contains("{venv_python}") {
                return Err(M2Error::Invalid(
                    "数据面 command 必须含 {venv_python}".into(),
                ));
            }
            let runtime = self
                .runtime
                .as_ref()
                .ok_or_else(|| M2Error::Invalid("非 shell 实例必须有 runtime".into()))?;
            validate_relative_path(&runtime.deps.path)?;
        }
        if (self.role == Role::Auxiliary) != self.auxiliary_kind.is_some() {
            return Err(M2Error::Invalid(
                "auxiliary_kind 只能由 auxiliary 实例声明".into(),
            ));
        }
        for key in self.entry.env.keys() {
            if !valid_env_key(key) || reserved_env_key(key) {
                return Err(M2Error::Invalid(format!("非法的环境变量键名：{key}")));
            }
        }
        if let Some(container) = &self.container {
            self.validate_container(container)?;
        }
        for (path, hash) in &self.files {
            validate_relative_path(path)?;
            if !is_hash(hash) {
                return Err(M2Error::Invalid(format!("files 哈希格式非法：{path}")));
            }
        }
        if let Some(sig) = &self.signature {
            if sig.algo != SUPPORTED_ALGO {
                return Err(M2Error::Invalid("签名算法不受支持".into()));
            }
            crate::m2::fingerprint(&sig.pubkey)?;
            if !sig.is_signed() {
                // 空 value 合法，表示未签名。
            } else if !valid_signature_value(&sig.value) {
                return Err(M2Error::Invalid("签名值格式非法".into()));
            }
        }
        Ok(())
    }

    pub fn is_signed(&self) -> bool {
        self.signature
            .as_ref()
            .is_some_and(SignatureBlock::is_signed)
    }

    /// 容器声明的关键约束。ajv 在 CI 做完整校验，这里挡住影响构建与安全判定的项。
    fn validate_container(&self, c: &ContainerSpec) -> Result<(), M2Error> {
        if matches!(self.role, Role::Shell | Role::Auxiliary) {
            return Err(M2Error::Invalid(
                "shell 与 auxiliary 不得声明 container".into(),
            ));
        }
        validate_relative_path(&c.dockerfile)?;
        if c.base_image.trim().is_empty() || c.base_image.len() > 256 {
            return Err(M2Error::Invalid("base_image 长度非法".into()));
        }
        if c.internal_port == 0 {
            return Err(M2Error::Invalid("container.internal_port 不能为 0".into()));
        }
        if let Some(digest) = &c.base_digest {
            if !is_hash(digest) {
                return Err(M2Error::Invalid("base_digest 格式非法".into()));
            }
        }
        for path in &c.volume_paths {
            if !path.starts_with('/') || path.contains("..") || path.contains('\\') {
                return Err(M2Error::Invalid(format!("非法的容器挂载路径：{path}")));
            }
        }
        for key in c.env.keys() {
            if !valid_env_key(key) || reserved_env_key(key) {
                return Err(M2Error::Invalid(format!("非法的容器环境变量键名：{key}")));
            }
            if key.ends_with("_PORT") || key.ends_with("_HOST") || key == "PORT" || key == "HOST" {
                return Err(M2Error::Invalid(format!(
                    "容器端口与监听地址由 Dockerfile 决定，不得在 container.env 设置：{key}"
                )));
            }
        }
        if let Some(token_key) = &c.probe_token_env {
            if !valid_env_key(token_key) {
                return Err(M2Error::Invalid(format!(
                    "非法的 probe_token_env 键名：{token_key}"
                )));
            }
        }
        // Dockerfile 必须在 files 清单里受签，否则 K1 验签覆盖不到构建输入。
        if !self.files.contains_key(&c.dockerfile) {
            return Err(M2Error::Invalid(format!(
                "container.dockerfile 不在 files 清单里，无法受签：{}",
                c.dockerfile
            )));
        }
        Ok(())
    }
}

pub fn valid_signature_value(value: &str) -> bool {
    value.len() == 88
        && value.ends_with("==")
        && value[..86]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

pub fn valid_variant(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn valid_module_id(s: &str) -> bool {
    fn segment(x: &str) -> bool {
        if x.is_empty() || x.len() > 64 {
            return false;
        }
        let mut chars = x.chars();
        matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit())
            && chars.all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-')
            })
    }
    let Some((namespace, name)) = s.split_once('/') else {
        return false;
    };
    segment(namespace) && segment(name)
}

/// 校验包内相对路径：POSIX 分隔、不许跳转、不许绝对路径与保留设备名。
///
/// 允许以点开头的名字（`.gitignore`、`.env.example`）。上游仓库普遍带这类
/// 开发配置，打包器也一直认为它们合法；这里再拦一次，只会让打包方在安装时
/// 才收到一条看不懂的报错，而安全性并没有增加——真正的护栏在
/// `security::safe_join`：绝对路径、`..` 跳转与 Windows 保留设备名都在那里。
pub fn validate_relative_path(path: &str) -> Result<(), M2Error> {
    let invalid = |why: &str| M2Error::Invalid(format!("非法的包内路径 {path}：{why}"));
    if path.is_empty() {
        return Err(invalid("为空"));
    }
    if path.contains('\\') {
        return Err(invalid("必须用 / 分隔"));
    }
    if path.chars().any(char::is_control) {
        return Err(invalid("含控制字符"));
    }
    if path.starts_with('/') || path.ends_with('/') {
        return Err(invalid("不能以斜杠开头或结尾"));
    }
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(invalid("含空路径段或相对跳转"));
        }
    }
    crate::security::safe_join(Path::new("package"), path).map_err(|e| invalid(&e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../../../contracts/examples/omninexus.v2.json");

    #[test]
    fn contract_example_parses_with_raw_preserved() {
        let m = PackageManifest::parse(EXAMPLE).unwrap();
        assert_eq!(m.schema_version, 2);
        assert!(m.raw.get("entry").is_some());
        assert!(m.raw.get("files").is_some());
    }

    #[test]
    fn rejects_self_described_state_fields() {
        let mut value: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        value["official"] = serde_json::json!(true);
        assert!(PackageManifest::parse(&value.to_string()).is_err());
    }

    #[test]
    fn rejects_lowercase_env_keys() {
        let mut value: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        value["entry"]["env"]["omni_port"] = serde_json::json!("1");
        assert!(PackageManifest::parse(&value.to_string()).is_err());
    }

    #[test]
    fn manifest_parses_when_files_contain_dot_names() {
        // 真实故障：上游仓库自带 .gitignore / .dockerignore，打包器照收，
        // 安装侧却报「非法的包内路径」，包被自己的工具链拒收。
        let mut value: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        value["files"] = serde_json::json!({
            "Dockerfile": "sha256:2222222222222222222222222222222222222222222222222222222222222222",
            ".dockerignore": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            "src/.keep": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
        });
        let parsed = PackageManifest::parse(&value.to_string()).unwrap();
        assert_eq!(parsed.files.len(), 3);
    }

    #[test]
    fn relative_paths_accept_dot_files() {
        // 上游仓库的常规内容；打包器也按同一套规则放行。
        for path in [
            "main.py",
            "src/app.py",
            ".gitignore",
            ".env.example",
            "src/.keep",
            "docs/api.md",
        ] {
            assert!(validate_relative_path(path).is_ok(), "{path} 应当通过");
        }
    }

    #[test]
    fn relative_paths_reject_traversal_and_devices() {
        for path in [
            "", "../evil", "a/../b", "/abs", "a/", "a//b", "a\\b", "C:/x", "CON", "com1.txt",
        ] {
            assert!(validate_relative_path(path).is_err(), "{path} 应当被拒");
        }
    }

    fn shell_manifest(command: &str) -> serde_json::Value {
        let mut value: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        value["role"] = serde_json::json!("shell");
        value["entry"]["command"] = serde_json::json!(command);
        value["entry"]["health"] = serde_json::json!(null);
        value["ports"] = serde_json::json!([]);
        value.as_object_mut().unwrap().remove("runtime");
        value.as_object_mut().unwrap().remove("container");
        value
    }

    /// 样例的 container 段必须能解析，dockerfile 在 files 清单里受签。
    #[test]
    fn container_spec_parses_from_example() {
        let m = PackageManifest::parse(EXAMPLE).unwrap();
        let c = m
            .container
            .as_ref()
            .expect("omninexus 样例应有 container 段");
        assert_eq!(c.dockerfile, "Dockerfile");
        assert_eq!(c.base_image, "python:3.13-slim");
        assert_eq!(c.internal_port, 8000);
        assert_eq!(
            c.env.get("OMNI_ALLOW_INSECURE_BIND").map(String::as_str),
            Some("1")
        );
        assert!(m.files.contains_key(&c.dockerfile));
    }

    #[test]
    fn container_rejects_unsigned_dockerfile() {
        let mut value: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        value["files"] = serde_json::json!({});
        let err = PackageManifest::parse(&value.to_string()).unwrap_err();
        assert!(
            format!("{err:?}").contains("不在 files 清单"),
            "实际：{err:?}"
        );
    }

    #[test]
    fn container_rejects_shell_and_port_env() {
        let mut shell = shell_manifest("{module_dir}/dounai.exe");
        shell["container"] = serde_json::json!({
            "dockerfile": "Dockerfile",
            "base_image": "python:3.12-slim",
            "internal_port": 8000,
            "files": {}
        });
        assert!(PackageManifest::parse(&shell.to_string()).is_err());

        let mut port: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        port["container"]["env"] = serde_json::json!({ "OMNI_PORT": "8102" });
        assert!(PackageManifest::parse(&port.to_string()).is_err());
    }

    #[test]
    fn shell_entry_points_into_the_package_not_the_program_root() {
        assert!(
            PackageManifest::parse(&shell_manifest("{module_dir}/dounai.exe").to_string()).is_ok()
        );
        for rejected in ["{install_root}/Dounai/dounai.exe", "dounai.exe"] {
            let err = PackageManifest::parse(&shell_manifest(rejected).to_string()).unwrap_err();
            assert!(
                format!("{err:?}").contains("{module_dir}"),
                "{rejected} 应因缺少 {{module_dir}} 被拒，实际 {err:?}"
            );
        }
    }
}
