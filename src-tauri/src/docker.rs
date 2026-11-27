//! 本机 Docker 引擎。只服务容器实例，native 实例不碰这里。
//!
//! 三个实测约束决定了本模块的形状：
//! 1. 刚装完 Docker Desktop 时 PATH 不刷新，`docker` 命令找不到；必须绝对路径
//!    探测 exe，并把 bin 目录注入子进程 PATH，否则 `docker-credential-desktop`
//!    也找不到。
//! 2. 国内直连 Docker Hub 被重置，`--build-arg HTTP_PROXY` 对 FROM 无效，
//!    `host.docker.internal` 又因为代理只监听回环而不通。可行的办法是先在
//!    内置镜像源上拉 base 镜像，再 tag 成 Dockerfile 期望的名字，让 FROM
//!    命中本地缓存。
//! 3. 容器 tag 必须带 `dounai/` 前缀，清理时只回收自己打的镜像，不碰用户镜像。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 启动器打的镜像都在这个命名空间下，清理只认这个前缀。
pub const IMAGE_PREFIX: &str = "dounai/";

/// 内置镜像源。编译期内嵌，随启动器版本更新；用户不改全局 Docker 设置。
/// 顺序即重试顺序，最后一项是官方源，留给能直连 Docker Hub 的环境。
pub const MIRRORS: &[&str] = &[
    "docker.m.daocloud.io",
    "docker.1ms.run",
    "docker.hub.rat.dev",
    "",
];

#[derive(Debug, thiserror::Error)]
pub enum DockerError {
    #[error("未找到 Docker Desktop。请安装 Docker Desktop 并启动引擎")]
    NotFound,
    #[error("Docker 引擎不可用：{0}")]
    Unavailable(String),
    #[error("命令执行失败：{0}")]
    Io(String),
    #[error("命令返回失败：{0}")]
    Failed(String),
}

/// Docker CLI 的句柄。克隆后共享同一份探测结果。
#[derive(Debug, Clone)]
pub struct DockerEngine {
    exe: PathBuf,
    bin_dir: PathBuf,
}

impl DockerEngine {
    /// 按固定顺序探测：常见安装路径 → 环境变量 PATH。
    pub fn detect() -> Result<Self, DockerError> {
        let candidates = [
            r"C:\Program Files\Docker\Docker\resources\bin\docker.exe",
            r"C:\Program Files (x86)\Docker\Docker\resources\bin\docker.exe",
        ];
        let from_path = std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("docker.exe"))
                .find(|p| p.is_file())
        });
        let exe = candidates
            .iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
            .or(from_path)
            .ok_or(DockerError::NotFound)?;
        let bin_dir = exe
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| DockerError::Unavailable("docker.exe 无上级目录".into()))?;
        Ok(Self { exe, bin_dir })
    }

    /// 探测 exe 存在之后，再问一次引擎版本。引擎没起来时给出明确提示。
    pub fn ensure_ready(&self) -> Result<(), DockerError> {
        let output = self.run_args(&["info", "--format", "{{.ServerVersion}}"])?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(DockerError::Unavailable(if stderr.is_empty() {
                "引擎未运行，请在 Docker Desktop 里启动".into()
            } else {
                stderr
            }));
        }
        Ok(())
    }

    /// 构造命令：绝对路径 exe、注入 bin 目录到 PATH、不弹黑窗。
    fn command(&self, args: &[&str]) -> Command {
        self.command_in(args, None)
    }

    /// 带工作目录的命令。docker build 的 context 必须是已验签的包目录。
    fn command_in(&self, args: &[&str], dir: Option<&Path>) -> Command {
        let mut command = Command::new(&self.exe);
        command.args(args);
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        let mut path = OsString::from(self.bin_dir.as_os_str());
        path.push(";");
        if let Some(existing) = std::env::var_os("PATH") {
            path.push(existing);
        }
        command.env("PATH", path);
        command.stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
    }

    fn run_args(&self, args: &[&str]) -> Result<Output, DockerError> {
        self.command(args)
            .output()
            .map_err(|e| DockerError::Io(e.to_string()))
    }

    fn output_text(output: &Output) -> String {
        let mut text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if text.is_empty() {
            text = String::from_utf8_lossy(&output.stderr).trim().to_string();
        }
        text
    }

    /// 镜像源重试：逐源 pull `<mirror>/<base>`，成功后 tag 成 `<base>` 命中 FROM。
    /// 全失败时返回逐源错误，不静默回退到默认源之外的路径。
    pub fn ensure_base_image(&self, base: &str) -> Result<String, DockerError> {
        let mut errors = Vec::new();
        for mirror in MIRRORS {
            let reference = if mirror.is_empty() {
                base.to_string()
            } else {
                format!("{mirror}/{base}")
            };
            let pull = self.run_args(&["pull", &reference])?;
            if pull.status.success() {
                let tag = self.run_args(&["tag", &reference, base])?;
                if tag.status.success() {
                    return Ok(reference);
                }
                errors.push(format!("{reference}: tag 失败 {}", Self::output_text(&tag)));
            } else {
                errors.push(format!("{reference}: {}", Self::output_text(&pull)));
            }
        }
        Err(DockerError::Failed(format!(
            "所有镜像源均拉取失败：{}",
            errors.join("；")
        )))
    }

    /// 用已验签的包目录构建镜像。输入全部来自启动器拼接，不接 manifest 任意参数。
    pub fn build(
        &self,
        context: &Path,
        dockerfile: &str,
        tag: &str,
        base: &str,
    ) -> Result<(), DockerError> {
        self.ensure_base_image(base)?;
        let dockerfile_arg = format!("--file={dockerfile}");
        let output = self
            .command_in(
                &["build", "--tag", tag, &dockerfile_arg, "."],
                Some(context),
            )
            .output()
            .map_err(|e| DockerError::Io(e.to_string()))?;
        if !output.status.success() {
            return Err(DockerError::Failed(Self::output_text(&output)));
        }
        Ok(())
    }

    /// 后台启动容器，返回容器 id。端口与挂载由调用方按契约拼接。
    pub fn run(&self, args: &[String]) -> Result<String, DockerError> {
        let mut owned = vec!["run".to_string(), "--detach".to_string()];
        owned.extend_from_slice(args);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        let output = self.run_args(&refs)?;
        if !output.status.success() {
            return Err(DockerError::Failed(Self::output_text(&output)));
        }
        Ok(Self::output_text(&output))
    }

    /// 容器是否还在运行。退出检测靠轮询这个，不用子进程的 try_wait。
    pub fn is_running(&self, container: &str) -> bool {
        self.run_args(&["inspect", "--format", "{{.State.Running}}", container])
            .map(|o| o.status.success() && Self::output_text(&o) == "true")
            .unwrap_or(false)
    }

    /// 容器的退出码。还在运行时返回 None。
    pub fn exit_code(&self, container: &str) -> Option<i32> {
        let output = self
            .run_args(&["inspect", "--format", "{{.State.ExitCode}}", container])
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Self::output_text(&output).parse().ok()
    }

    /// 优雅停止，超时后强杀。容器不存在时视为已停止。
    pub fn stop(&self, container: &str, seconds: u8) -> Result<(), DockerError> {
        let timeout = seconds.to_string();
        let output = self.run_args(&["stop", "--time", &timeout, container])?;
        if !output.status.success() {
            let text = Self::output_text(&output);
            if text.contains("No such container") {
                return Ok(());
            }
            return Err(DockerError::Failed(text));
        }
        Ok(())
    }

    /// 删除容器。停止后由启动器主动清理，不留给 GC。
    pub fn remove(&self, container: &str) -> Result<(), DockerError> {
        let output = self.run_args(&["rm", "--force", container])?;
        if !output.status.success() && !Self::output_text(&output).contains("No such container") {
            return Err(DockerError::Failed(Self::output_text(&output)));
        }
        Ok(())
    }

    /// 拉取日志片段。容器日志走 Docker 自己的轮转，不接 stdout 管道。
    pub fn logs(&self, container: &str, tail: u32) -> Result<String, DockerError> {
        let tail = tail.to_string();
        let output = self.run_args(&["logs", "--tail", &tail, container])?;
        if !output.status.success() {
            return Err(DockerError::Failed(Self::output_text(&output)));
        }
        Ok(Self::output_text(&output))
    }

    /// 读取镜像的仓库 digest。声明了 base_digest 时用它核对供应链边界。
    pub fn image_digest(&self, image: &str) -> Result<Option<String>, String> {
        let output = self
            .run_args(&[
                "image",
                "inspect",
                "--format",
                "{{index .RepoDigests 0}}",
                image,
            ])
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Ok(None);
        }
        let text = Self::output_text(&output);
        Ok(text.split('@').nth(1).map(str::to_string))
    }

    /// 镜像是否已构建。启动前用它 fail-closed，不静默退回 native。
    pub fn image_exists(&self, image: &str) -> bool {
        self.run_args(&["image", "inspect", image])
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    /// 列出启动器打过的镜像。清理只认这个前缀，不碰用户镜像。
    pub fn list_our_images(&self) -> Result<Vec<String>, DockerError> {
        let output = self.run_args(&[
            "images",
            "--format",
            "{{.Repository}}:{{.Tag}}",
            &format!("{IMAGE_PREFIX}*"),
        ])?;
        if !output.status.success() {
            return Err(DockerError::Failed(Self::output_text(&output)));
        }
        Ok(Self::output_text(&output)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_string)
            .collect())
    }

    /// 删除指定镜像。被引用的镜像 Docker 自己会拒绝，不在这里猜引用关系。
    pub fn remove_image(&self, image: &str) -> Result<(), DockerError> {
        if !image.starts_with(IMAGE_PREFIX) {
            return Err(DockerError::Failed(format!(
                "镜像不在启动器命名空间：{image}"
            )));
        }
        let output = self.run_args(&["rmi", image])?;
        if !output.status.success() && !Self::output_text(&output).contains("No such image") {
            return Err(DockerError::Failed(Self::output_text(&output)));
        }
        Ok(())
    }
}

/// instance_id 含 `/` 与 `@`，不能直接做容器名或 tag。
/// 保留小写字母、数字与连字符，其余折叠成 `-`，末尾补 8 位哈希防碰撞。
pub fn sanitize_name(instance_id: &str) -> String {
    let mut base = String::new();
    for ch in instance_id.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' {
            base.push(ch);
        } else if ch == '/' || ch == '@' || ch == '.' || ch == '_' {
            base.push('-');
        }
        if base.len() >= 40 {
            break;
        }
    }
    while base.ends_with('-') {
        base.pop();
    }
    if base.is_empty() {
        base.push_str("instance");
    }
    format!("{base}-{}", short_hash(instance_id))
}

/// 镜像 tag：命名空间 + 清洗后的实例名 + 短哈希。
pub fn image_tag(instance_id: &str) -> String {
    format!("{IMAGE_PREFIX}{}", sanitize_name(instance_id))
}

/// 容器名同样清洗，加 `dounai-` 前缀避免撞用户容器。
pub fn container_name(instance_id: &str) -> String {
    format!("dounai-{}", sanitize_name(instance_id))
}

/// 短哈希只需要防碰撞，不需要密码学强度；用 FNV-1a 就能稳定复现。
pub fn short_hash(text: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:08x}")
}

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(0);

/// 生成一次性 API token。用于注入容器并让契约探测带上同一个值。
/// 不依赖 rand：时间 + 进程内序号 + 实例 id 混合后取 SHA-256。
pub fn generate_token(instance_id: &str) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let seed = format!("{instance_id}:{now}:{seq}");
    let digest = sha256_hex(seed.as_bytes());
    digest[..32].to_string()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// 构造 `docker run` 的参数。集中成纯函数便于断言，避免字符串散落。
///
/// `env` 由调用方给全：容器专属变量 + 生成好的 token + 数据目录。
/// 端口映射固定为 `宿主端口:内部端口`，探测地址仍走宿主。
#[allow(clippy::too_many_arguments)]
pub fn run_args(
    container: &str,
    image: &str,
    host_port: u16,
    internal_port: u16,
    volumes: &[String],
    env: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut args = vec![
        "--name".to_string(),
        container.to_string(),
        "--publish".to_string(),
        format!("{host_port}:{internal_port}"),
    ];
    for volume in volumes {
        args.push("--volume".to_string());
        args.push(volume.clone());
    }
    for (key, value) in env {
        args.push("--env".to_string());
        args.push(format!("{key}={value}"));
    }
    args.push(image.to_string());
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_names_are_stable_and_collision_resistant() {
        let a = sanitize_name("dounai/dounai-input@nightly");
        let b = sanitize_name("dounai/dounai-input@stable");
        assert!(a.starts_with("dounai-dounai-input-nightly-"));
        assert_ne!(a, b);
        assert_eq!(a, sanitize_name("dounai/dounai-input@nightly"));
        assert!(a
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
    }

    #[test]
    fn names_use_our_namespace() {
        assert!(image_tag("dounai/moodvoice@stable").starts_with(IMAGE_PREFIX));
        assert!(container_name("dounai/moodvoice@stable").starts_with("dounai-"));
    }

    #[test]
    fn run_args_map_host_port_and_pass_volumes_and_env() {
        let mut env = BTreeMap::new();
        env.insert("EMOTION_TTS_ROOT".to_string(), "/app".to_string());
        let args = run_args(
            "dounai-moodvoice",
            "dounai/moodvoice",
            8103,
            8000,
            &["C:/data:/app/data".to_string()],
            &env,
        );
        assert!(args.windows(2).any(|w| w == ["--publish", "8103:8000"]));
        assert!(args.contains(&"C:/data:/app/data".to_string()));
        assert!(args.contains(&"EMOTION_TTS_ROOT=/app".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("dounai/moodvoice"));
    }

    #[test]
    fn cleanup_only_touches_our_namespace() {
        let engine = DockerEngine {
            exe: PathBuf::from("docker.exe"),
            bin_dir: PathBuf::from("."),
        };
        assert!(engine.remove_image("postgres:16").is_err());
    }

    #[test]
    fn tokens_are_unique_and_fixed_length() {
        let a = generate_token("dounai/input@stable");
        let b = generate_token("dounai/input@stable");
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn mirrors_end_with_official_source() {
        assert_eq!(MIRRORS.last(), Some(&""));
        assert!(MIRRORS.iter().take(3).all(|m| !m.is_empty()));
    }
}
