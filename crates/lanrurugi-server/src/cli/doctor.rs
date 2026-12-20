//! `lanrurugi doctor` — one readable report of what a native install has and lacks: the database,
//! the data directories, the listening port and every optional component, each missing one with
//! the command that installs it on this system. Read-only; exits 1 when the server cannot start.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::capabilities::Components;

#[derive(clap::Args)]
pub struct DoctorArgs {
    /// Same settings as `serve`, read from the same variables (the service's `lanrurugi.env`).
    #[arg(
        long,
        env = "LANRURUGI_REDIS_URL",
        default_value = "redis://127.0.0.1:6379"
    )]
    redis_url: String,
    #[arg(long, env = "LANRURUGI_LIBRARY_PATH", default_value = "./library")]
    library_path: PathBuf,
    #[arg(long, env = "LANRURUGI_THUMB_DIR", default_value = "./thumb")]
    thumb_dir: PathBuf,
    #[arg(long, env = "LANRURUGI_CACHE_DIR")]
    cache_dir: Option<PathBuf>,
    #[arg(long, env = "LANRURUGI_TEMP_DIR", default_value = "./temp")]
    temp_dir: PathBuf,
    #[arg(long, env = "LANRURUGI_LOG_DIRECTORY", default_value = "./log")]
    log_dir: PathBuf,
    #[arg(long, env = "LANRURUGI_DENO_BIN", default_value = "deno")]
    deno_bin: String,
    #[arg(long, env = "LANRURUGI_BIND", default_value = "[::]:3000")]
    bind: String,
}

/// Chinese when the locale asks for it, English otherwise.
fn zh() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|var| std::env::var(var).ok().filter(|v| !v.is_empty()))
        .is_some_and(|v| v.starts_with("zh"))
}

fn t(zh_text: &str, en_text: &str) -> String {
    if zh() { zh_text } else { en_text }.to_string()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pm {
    Apt,
    Dnf,
    Pacman,
    Brew,
    Pkg,
}

fn package_manager() -> Option<Pm> {
    match std::env::consts::OS {
        "macos" => return Some(Pm::Brew),
        "freebsd" => return Some(Pm::Pkg),
        _ => {}
    }
    let release = std::fs::read_to_string("/etc/os-release").ok()?;
    let ids: Vec<String> = release
        .lines()
        .filter_map(|line| {
            line.strip_prefix("ID=")
                .or_else(|| line.strip_prefix("ID_LIKE="))
        })
        .flat_map(|v| {
            v.trim_matches('"')
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect();
    let has = |names: &[&str]| ids.iter().any(|id| names.contains(&id.as_str()));
    if has(&["debian", "ubuntu"]) {
        Some(Pm::Apt)
    } else if has(&["fedora", "rhel", "centos"]) {
        Some(Pm::Dnf)
    } else if has(&["arch", "manjaro"]) {
        Some(Pm::Pacman)
    } else {
        None
    }
}

/// The install command for `packages`, or `None` when this system needs nothing (or is unknown).
fn install(pm: Option<Pm>, packages: [&str; 5]) -> Option<String> {
    let (pm, list) = match pm? {
        Pm::Apt => (Pm::Apt, packages[0]),
        Pm::Dnf => (Pm::Dnf, packages[1]),
        Pm::Pacman => (Pm::Pacman, packages[2]),
        Pm::Brew => (Pm::Brew, packages[3]),
        Pm::Pkg => (Pm::Pkg, packages[4]),
    };
    if list.is_empty() {
        return None;
    }
    Some(match pm {
        Pm::Apt => format!("sudo apt install {list}"),
        Pm::Dnf => format!("sudo dnf install {list}"),
        Pm::Pacman => format!("sudo pacman -S {list}"),
        Pm::Brew => format!("brew install {list}"),
        Pm::Pkg => format!("sudo pkg install {list}"),
    })
}

fn redis_hint(pm: Option<Pm>) -> String {
    match pm {
        Some(Pm::Apt) => {
            "sudo apt install redis-server && sudo systemctl enable --now redis-server"
        }
        Some(Pm::Dnf) => "sudo dnf install redis && sudo systemctl enable --now redis",
        Some(Pm::Pacman) => "sudo pacman -S redis && sudo systemctl enable --now redis",
        Some(Pm::Brew) => "brew install redis && brew services start redis",
        Some(Pm::Pkg) => {
            "sudo pkg install redis && sudo sysrc redis_enable=YES && sudo service redis start"
        }
        None => "redis-server --daemonize yes",
    }
    .to_string()
}

fn deno_hint(pm: Option<Pm>) -> String {
    install(pm, ["", "", "deno", "deno", "deno"])
        .unwrap_or_else(|| "curl -fsSL https://deno.land/install.sh | sh".to_string())
}

/// Font files whose name contains one of `needles`, in the usual font directories.
fn font_present(needles: &[&str]) -> bool {
    let mut dirs: Vec<PathBuf> = [
        "/usr/share/fonts",
        "/usr/local/share/fonts",
        "/usr/X11R6/lib/X11/fonts",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(Path::new(&home).join(".local/share/fonts"));
        dirs.push(Path::new(&home).join(".fonts"));
    }
    fn walk(dir: &Path, needles: &[&str], depth: u8) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                depth > 0 && walk(&path, needles, depth - 1)
            } else {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                needles.iter().any(|n| name.contains(n))
            }
        })
    }
    dirs.iter().any(|dir| walk(dir, needles, 4))
}

struct Line {
    ok: bool,
    label: String,
    detail: String,
    fix: Option<String>,
}

fn print_section(title: &str, lines: &[Line]) {
    println!("\n{title}");
    for line in lines {
        let mark = if line.ok { "✓" } else { "✗" };
        println!("  {mark} {}  {}", line.label, line.detail);
        if let Some(fix) = &line.fix {
            println!("      → {fix}");
        }
    }
}

fn found(path: &Option<PathBuf>) -> String {
    match path {
        Some(path) => path.display().to_string(),
        None => t("未找到", "not found"),
    }
}

pub async fn run(args: DoctorArgs) -> anyhow::Result<()> {
    let pm = package_manager();
    let prefix = crate::install_layout::install_prefix();
    println!(
        "{} {}",
        t("LANrurugi 自检", "LANrurugi doctor"),
        env!("CARGO_PKG_VERSION")
    );
    if let Some(prefix) = &prefix {
        println!("{}  {}", t("程序位置", "Installed at"), prefix.display());
    }

    // Required: what `serve` cannot start (or work) without.
    let mut required = Vec::new();
    match lanrurugi_storage::redis::server_version(&args.redis_url, Duration::from_secs(3)).await {
        Ok(version) => required.push(Line {
            ok: true,
            label: t("数据库 Redis", "Redis database"),
            detail: format!("{} ({} {version})", args.redis_url, t("版本", "version")),
            fix: None,
        }),
        Err(e) => required.push(Line {
            ok: false,
            label: t("数据库 Redis", "Redis database"),
            detail: format!("{} {}: {e}", args.redis_url, t("连不上", "unreachable")),
            fix: Some(redis_hint(pm)),
        }),
    }
    let components = Components::probe(&args.deno_bin);
    let workers = [
        ("lanrurugi-book-worker", &components.book_worker),
        ("lanrurugi-embed-worker", &components.embed_worker),
        ("lanrurugi-gpu-worker", &components.gpu_worker),
    ];
    let missing: Vec<&str> = workers
        .iter()
        .filter(|(_, path)| path.is_none())
        .map(|(name, _)| *name)
        .collect();
    required.push(Line {
        ok: missing.is_empty(),
        label: t("程序组件", "Program files"),
        detail: if missing.is_empty() {
            t("齐全", "complete")
        } else {
            format!("{} {}", t("缺少", "missing"), missing.join(", "))
        },
        fix: (!missing.is_empty()).then(|| {
            t(
                "安装包不完整，重新运行 curl -fsSL https://lrrg.dev/install.sh | sh",
                "the package is incomplete; rerun curl -fsSL https://lrrg.dev/install.sh | sh",
            )
        }),
    });
    let cache_dir = args.cache_dir.clone().unwrap_or_else(|| {
        args.thumb_dir
            .parent()
            .unwrap_or(Path::new("."))
            .join("cache")
    });
    for (label, dir) in [
        (t("书库目录", "Library"), &args.library_path),
        (t("缩略图目录", "Thumbnails"), &args.thumb_dir),
        (t("缓存目录", "Cache"), &cache_dir),
        (t("临时目录", "Temp"), &args.temp_dir),
        (t("日志目录", "Logs"), &args.log_dir),
    ] {
        let detail = match std::fs::metadata(dir) {
            Ok(meta) if meta.is_dir() => dir.display().to_string(),
            Ok(_) => format!("{} {}", dir.display(), t("不是目录", "is not a directory")),
            Err(_) => format!(
                "{} {}",
                dir.display(),
                t("（不存在，启动时会创建）", "(missing; created on start)")
            ),
        };
        required.push(Line {
            ok: !std::fs::metadata(dir).is_ok_and(|m| !m.is_dir()),
            label,
            detail,
            fix: None,
        });
    }
    match args.bind.parse::<std::net::SocketAddr>() {
        Ok(addr) => {
            let (ok, detail) = match std::net::TcpListener::bind(addr) {
                Ok(_) => (true, format!("{} {}", args.bind, t("可用", "free"))),
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => (
                    true,
                    format!(
                        "{} {}",
                        args.bind,
                        t(
                            "已被占用（LANrurugi 正在运行时属正常）",
                            "in use (expected while LANrurugi is running)"
                        )
                    ),
                ),
                Err(e) => (false, format!("{}: {e}", args.bind)),
            };
            required.push(Line {
                ok,
                label: t("监听地址", "Listen address"),
                detail,
                fix: None,
            });
        }
        Err(_) => required.push(Line {
            ok: false,
            label: t("监听地址", "Listen address"),
            detail: format!("{} {}", args.bind, t("格式不对", "is not an address:port")),
            fix: Some(t(
                "写成完整的 地址:端口，例如 [::]:3000",
                "use a full address:port such as [::]:3000",
            )),
        }),
    }

    // Optional: each one turns off some features, never the server.
    let mut optional = Vec::new();
    let mut push = |ok: bool, label: String, detail: String, fix: Option<String>| {
        optional.push(Line {
            ok,
            label,
            detail,
            fix: if ok { None } else { fix },
        })
    };
    push(
        components.deno.is_some(),
        t(
            "插件、下载、订阅（Deno）",
            "Plugins, downloads, subscriptions (Deno)",
        ),
        found(&components.deno),
        Some(deno_hint(pm)),
    );
    let bundled = t("安装包自带，重新安装即可", "bundled; reinstall the package");
    push(
        components.pdfium.is_some(),
        t("PDF 阅读（PDFium）", "PDF books (PDFium)"),
        found(&components.pdfium),
        install(pm, ["", "", "", "", "pdfium"]).or(Some(bundled.clone())),
    );
    push(
        components.djvulibre.is_some(),
        t("DjVu 阅读（DjVuLibre）", "DjVu books (DjVuLibre)"),
        found(&components.djvulibre),
        install(
            pm,
            [
                "djvulibre-bin",
                "djvulibre",
                "djvulibre",
                "djvulibre",
                "djvulibre",
            ],
        ),
    );
    push(
        components.onnxruntime.is_some(),
        t(
            "推荐、OCR、翻译（ONNX Runtime）",
            "Recommendations, OCR, translation (ONNX Runtime)",
        ),
        found(&components.onnxruntime),
        install(pm, ["", "", "", "", "onnxruntime"]).or(Some(bundled)),
    );
    let models = components.ocr_model.is_some() && components.inpaint_model.is_some();
    push(
        models,
        t("页面翻译模型", "Page translation models"),
        if models {
            found(&components.ocr_model)
        } else {
            t("未下载", "not downloaded")
        },
        prefix.as_ref().map(|p| {
            // Name it through the installer's `current` link, which survives an upgrade.
            let dir = p
                .parent()
                .map(|parent| parent.join("current"))
                .filter(|link| link.canonicalize().ok().as_deref() == Some(p.as_path()))
                .unwrap_or_else(|| p.clone());
            let script = dir.join("fetch-models.sh").display().to_string();
            // The installer's system-wide prefixes are root's.
            if p.starts_with("/opt") || p.starts_with("/usr") {
                format!("sudo {script}")
            } else {
                script
            }
        }),
    );
    if std::env::consts::OS != "macos" {
        let cjk = font_present(&[
            "cjk",
            "sourcehansans",
            "sourcehanserif",
            "notosanssc",
            "notoserifsc",
            "notosansjp",
            "notoserifjp",
            "wqy",
        ]);
        push(
            cjk,
            t("中日韩字体（文字书）", "CJK fonts (text books)"),
            if cjk {
                t("已安装", "installed")
            } else {
                t("未找到", "not found")
            },
            install(
                pm,
                [
                    "fonts-noto-cjk",
                    "google-noto-serif-cjk-fonts google-noto-sans-cjk-fonts",
                    "noto-fonts-cjk",
                    "",
                    "noto-serif-sc noto-sans-sc noto-serif-jp noto-sans-jp",
                ],
            ),
        );
        let emoji = font_present(&["emoji"]);
        push(
            emoji,
            t(
                "彩色 emoji 字体（文字书）",
                "Colour emoji font (text books)",
            ),
            if emoji {
                t("已安装", "installed")
            } else {
                t("未找到", "not found")
            },
            install(
                pm,
                [
                    "fonts-noto-color-emoji",
                    "google-noto-color-emoji-fonts",
                    "noto-fonts-emoji",
                    "",
                    "noto-emoji",
                ],
            ),
        );
    }
    let system_roots = matches!(
        lanrurugi_core::http_client::root_source(),
        lanrurugi_core::http_client::RootSource::System
    );
    push(
        system_roots,
        t("系统 CA 证书（HTTPS）", "System CA certificates (HTTPS)"),
        if system_roots {
            t("使用系统证书", "using the system's")
        } else {
            t("未找到，改用内置证书", "not found; using the bundled roots")
        },
        install(pm, ["ca-certificates", "", "", "", "ca_root_nss"]),
    );

    print_section(&t("必需", "Required"), &required);
    print_section(&t("可选", "Optional"), &optional);

    let failed = required.iter().filter(|l| !l.ok).count();
    let lacking = optional.iter().filter(|l| !l.ok).count();
    println!();
    if failed > 0 {
        println!(
            "{}",
            t(
                &format!("结果：有 {failed} 项必需条件不满足，服务无法正常运行。按上面的提示处理后再运行一次自检。"),
                &format!("Result: {failed} required item(s) failed; the server cannot run properly. Fix them and run doctor again."),
            )
        );
        std::process::exit(1);
    }
    if lacking > 0 {
        println!(
            "{}",
            t(
                &format!("结果：可以运行。有 {lacking} 项可选功能不可用，按上面的命令安装后重启服务即可。"),
                &format!("Result: ready to run. {lacking} optional feature(s) unavailable; install them as shown and restart the service."),
            )
        );
    } else {
        println!(
            "{}",
            t("结果：一切就绪。", "Result: everything is in place.")
        );
    }
    Ok(())
}
