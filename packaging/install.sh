#!/bin/sh
# Installs or upgrades LANrurugi from its native release package, with everything it needs:
#
#   curl -fsSL https://lrrg.dev/install.sh | sh
#   curl -fsSL https://lrrg.dev/install.sh | sh -s -- --library /srv/manga --yes
#
# Steps: pick the package for this system, verify its checksum, install the dependencies with the
# system's package manager (Redis, Deno, DjVuLibre, fonts), unpack it under <prefix>/<version>
# with <prefix>/current pointing at it, install and start the service, then run `doctor`.
# Running it again upgrades: the data, settings and downloaded models carry over.
#
# Options:
#   --version <v>      install this version (default: the newest release, betas included)
#   --library <dir>    library folder (default: <data-dir>/content; only set on first install)
#   --data-dir <dir>   data folder (default: /var/lib/lanrurugi, macOS: ~/LANrurugi)
#   --prefix <dir>     program folder (default: /opt/lanrurugi, macOS: ~/.local/opt/lanrurugi)
#   --port <n>         port to listen on (default: 3000; only set on first install)
#   --with-models      also download the page translation models (a few hundred MB)
#   --no-deps          do not install dependencies
#   --no-service       only unpack; do not install or start the service
#   --from-file <tgz>  install this local package instead of downloading one
#   --yes              do not ask before installing dependencies
set -eu

REPO="thelastfantasy/LANrurugi"
version="" library="" data="" prefix="" port="" models="" deps=1 service=1 file="" yes=""

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m警告：\033[0m%s\n' "$*" >&2; }
die() { printf '\033[1;31m错误：\033[0m%s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
    case "$1" in
        --version) version="${2:?--version 需要版本号}"; shift ;;
        --library) library="${2:?--library 需要目录}"; shift ;;
        --data-dir) data="${2:?--data-dir 需要目录}"; shift ;;
        --prefix) prefix="${2:?--prefix 需要目录}"; shift ;;
        --port) port="${2:?--port 需要端口}"; shift ;;
        --with-models) models=1 ;;
        --no-deps) deps="" ;;
        --no-service) service="" ;;
        --from-file) file="${2:?--from-file 需要文件}"; shift ;;
        --yes|-y) yes=1 ;;
        -h|--help) sed -n '2,25p' "$0" 2>/dev/null || true; exit 0 ;;
        *) die "未知选项 $1（--help 查看用法）" ;;
    esac
    shift
done

# --- this system ------------------------------------------------------------------------------
os="$(uname -s)" arch="$(uname -m)"
case "$os/$arch" in
    Linux/x86_64|Linux/amd64) platform=linux-x86_64 ;;
    Linux/aarch64|Linux/arm64) platform=linux-aarch64 ;;
    Darwin/arm64) platform=macos-arm64 ;;
    FreeBSD/amd64|FreeBSD/x86_64) platform=freebsd-x86_64 ;;
    *) die "没有适合 $os $arch 的安装包，请使用 Docker 镜像：https://docs.lrrg.dev/guide/install/" ;;
esac
if [ "$os" = Linux ] && ldd --version 2>&1 | grep -qi musl; then
    die "musl 系统（如 Alpine）没有安装包，请使用 Docker 镜像"
fi

if [ "$os" = Darwin ]; then
    SUDO=""
    : "${prefix:=$HOME/.local/opt/lanrurugi}"
    : "${data:=$HOME/LANrurugi}"
else
    if [ "$(id -u)" = 0 ]; then
        SUDO=""
    elif command -v sudo >/dev/null 2>&1; then
        SUDO="sudo"
    else
        die "需要 root 权限：请用 root 运行，或先安装 sudo"
    fi
    : "${prefix:=/opt/lanrurugi}"
    : "${data:=/var/lib/lanrurugi}"
fi

# Prompts read from the terminal: under `curl | sh` standard input is the script itself.
confirm() {
    [ -n "$yes" ] && return 0
    [ -r /dev/tty ] || return 0
    printf '%s [Y/n] ' "$1" >/dev/tty
    read -r answer </dev/tty || answer=""
    case "$answer" in [nN]*) return 1 ;; *) return 0 ;; esac
}

need() { command -v "$1" >/dev/null 2>&1; }
fetch() { curl -fsSL --retry 3 "$1" -o "$2"; }
# A Deno in the user's own PATH (~/.deno/bin, mise) is invisible to systemd's default PATH.
service_has_deno() { PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin command -v deno >/dev/null 2>&1; }

# --- dependencies -----------------------------------------------------------------------------
pm=""
if need apt-get; then pm=apt
elif need dnf; then pm=dnf
elif need pacman; then pm=pacman
elif [ "$os" = Darwin ] && need brew; then pm=brew
elif [ "$os" = FreeBSD ]; then pm=pkg
fi

# Deno is not packaged for apt or dnf: it goes next to the program instead.
deno_local=""
case "$pm" in
    apt) packages="redis-server djvulibre-bin fonts-noto-cjk fonts-noto-color-emoji ca-certificates curl unzip"; deno_local=1 ;;
    dnf) packages="redis djvulibre google-noto-serif-cjk-fonts google-noto-sans-cjk-fonts google-noto-color-emoji-fonts curl unzip"; deno_local=1 ;;
    pacman) packages="redis deno djvulibre noto-fonts-cjk noto-fonts-emoji curl" ;;
    brew) packages="redis deno djvulibre xz lz4 zstd" ;;
    pkg) packages="redis deno djvulibre pdfium onnxruntime ca_root_nss curl noto-serif-sc noto-sans-sc noto-serif-jp noto-sans-jp noto-emoji" ;;
    *) packages="" ;;
esac

if [ -n "$deps" ]; then
    if [ -z "$pm" ]; then
        warn "认不出这个系统的包管理器，跳过依赖安装；装完后运行自检查看缺什么"
    elif confirm "将用 $pm 安装依赖：$packages。继续吗？"; then
        say "安装依赖"
        case "$pm" in
            apt) $SUDO apt-get update -q && $SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y -q $packages ;;
            dnf) $SUDO dnf install -y $packages ;;
            pacman) $SUDO pacman -S --needed --noconfirm $packages ;;
            brew) brew install $packages ;;
            pkg) $SUDO env ASSUME_ALWAYS_YES=yes pkg install -y $packages || $SUDO env ASSUME_ALWAYS_YES=yes pkg install -y redis deno djvulibre pdfium onnxruntime ca_root_nss curl ;;
        esac
    else
        warn "跳过依赖安装"
        deno_local=""
    fi
fi
need curl || die "需要 curl"

# --- the package ------------------------------------------------------------------------------
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if [ -n "$file" ]; then
    [ -f "$file" ] || die "找不到 $file"
    package="$file"
    name="$(basename "$file")"
    version="$(printf '%s' "$name" | sed -n "s/^lanrurugi-\(.*\)-$platform\.tar\.gz$/\1/p")"
    [ -n "$version" ] || die "$name 不是 $platform 的安装包"
else
    if [ -z "$version" ]; then
        version="$(curl -fsSL "https://api.github.com/repos/$REPO/releases?per_page=1" \
            | sed -n 's/.*"tag_name": *"v\([^"]*\)".*/\1/p' | head -n 1)"
        [ -n "$version" ] || die "查不到最新版本（GitHub 访问失败？可以用 --version 指定）"
    fi
    version="${version#v}"
    name="lanrurugi-$version-$platform.tar.gz"
    base_url="https://github.com/$REPO/releases/download/v$version"
    say "下载 $name"
    fetch "$base_url/$name" "$work/$name" || die "下载失败：$base_url/$name"
    fetch "$base_url/SHA256SUMS" "$work/SHA256SUMS" || die "下载校验文件失败"
    expected="$(awk -v n="$name" '$2 == n || $2 == "*" n { print $1 }' "$work/SHA256SUMS")"
    [ -n "$expected" ] || die "校验文件里没有 $name"
    if need sha256sum; then actual="$(sha256sum "$work/$name" | awk '{print $1}')"
    elif need shasum; then actual="$(shasum -a 256 "$work/$name" | awk '{print $1}')"
    else actual="$(sha256 -q "$work/$name")"
    fi
    [ "$actual" = "$expected" ] || die "校验值不符，安装包可能损坏或被篡改"
    package="$work/$name"
fi

say "安装 $version 到 $prefix"
$SUDO mkdir -p "$prefix"
target="$prefix/$version"
$SUDO rm -rf "$target.new"
$SUDO mkdir -p "$target.new"
$SUDO tar -xzf "$package" -C "$target.new" --strip-components 1
[ -x "$target.new/bin/lanrurugi-server" ] || die "安装包里没有 bin/lanrurugi-server"

# Models live inside the versioned folder: bring them over from the version being replaced.
previous=""
[ -L "$prefix/current" ] && previous="$(cd "$prefix/current" && pwd -P)"
if [ -n "$previous" ] && [ "$previous" != "$target" ] && [ -d "$previous/share/lanrurugi/models" ]; then
    $SUDO cp -R "$previous/share/lanrurugi/models/." "$target.new/share/lanrurugi/models/"
fi
$SUDO rm -rf "$target"
$SUDO mv "$target.new" "$target"
# `-n` replaces the link itself instead of creating one inside the directory it points at.
$SUDO ln -sfn "$version" "$prefix/current"
# Keep the version just replaced for a rollback; older ones go.
for old in "$prefix"/*/; do
    old="${old%/}"
    case "$(basename "$old")" in "$version"|current) continue ;; esac
    [ -n "$previous" ] && [ "$old" = "$previous" ] && continue
    [ -x "$old/bin/lanrurugi-server" ] && $SUDO rm -rf "$old"
done
current="$prefix/current"

if [ -n "$deno_local" ] && ! service_has_deno && [ ! -x "$prefix/deno/deno" ]; then
    case "$platform" in
        linux-x86_64) deno_target=x86_64-unknown-linux-gnu ;;
        linux-aarch64) deno_target=aarch64-unknown-linux-gnu ;;
    esac
    say "下载 Deno（插件运行环境）"
    if fetch "https://github.com/denoland/deno/releases/latest/download/deno-$deno_target.zip" "$work/deno.zip"; then
        $SUDO mkdir -p "$prefix/deno"
        $SUDO unzip -o -q "$work/deno.zip" -d "$prefix/deno"
        $SUDO chmod 755 "$prefix/deno/deno"
    else
        warn "Deno 下载失败，插件、下载和订阅暂时不可用"
    fi
fi

if [ -n "$models" ]; then
    say "下载页面翻译模型"
    $SUDO "$current/fetch-models.sh" || warn "模型下载失败，可以稍后运行 $current/fetch-models.sh"
fi

# --- the service ------------------------------------------------------------------------------
# Sets KEY=VALUE in the env file, replacing an existing line.
set_env() {
    envfile="$data/lanrurugi.env"
    if grep -q "^$1=" "$envfile" 2>/dev/null; then
        $SUDO sed -i.bak "s|^$1=.*|$1=$2|" "$envfile" && $SUDO rm -f "$envfile.bak"
    else
        printf '%s=%s\n' "$1" "$2" | $SUDO tee -a "$envfile" >/dev/null
    fi
}

start_redis() {
    if need redis-cli && redis-cli -h 127.0.0.1 -p 6379 ping 2>/dev/null | grep -q PONG; then
        return 0
    fi
    say "启动 Redis"
    case "$os" in
        Linux)
            for unit in redis-server redis valkey; do
                $SUDO systemctl enable --now "$unit" 2>/dev/null && return 0
            done ;;
        Darwin) brew services start redis && return 0 ;;
        FreeBSD) $SUDO sysrc redis_enable=YES >/dev/null && $SUDO service redis start && return 0 ;;
    esac
    warn "没能自动启动 Redis，请手动启动后再重启 LANrurugi"
}

if [ -n "$service" ]; then
    first_install=""
    [ -f "$data/lanrurugi.env" ] || first_install=1
    say "安装系统服务（数据目录 $data）"
    $SUDO "$current/install-service.sh" "$data" >/dev/null
    if [ -n "$first_install" ]; then
        [ -n "$library" ] && set_env LANRURUGI_LIBRARY_PATH "$library"
        [ -n "$port" ] && set_env LANRURUGI_BIND "[::]:$port"
    elif [ -n "$library$port" ]; then
        warn "已有配置，--library / --port 没有改动；要修改请编辑 $data/lanrurugi.env"
    fi
    if [ -x "$prefix/deno/deno" ] && ! service_has_deno; then
        set_env LANRURUGI_DENO_BIN "$prefix/deno/deno"
    fi
    [ -n "$library" ] && [ -n "$first_install" ] && $SUDO mkdir -p "$library"
    start_redis
    say "启动 LANrurugi"
    case "$os" in
        Linux)
            $SUDO systemctl enable lanrurugi >/dev/null 2>&1
            $SUDO systemctl restart lanrurugi ;;
        Darwin)
            plist="$HOME/Library/LaunchAgents/org.lanrurugi.server.plist"
            launchctl unload "$plist" 2>/dev/null || true
            launchctl load -w "$plist" ;;
        FreeBSD)
            $SUDO sysrc lanrurugi_enable=YES >/dev/null
            $SUDO service lanrurugi restart ;;
    esac
fi

# --- check ------------------------------------------------------------------------------------
say "自检"
if [ -f "$data/lanrurugi.env" ]; then
    $SUDO sh -c "set -a; . '$data/lanrurugi.env'; set +a; LANG=zh_CN.UTF-8 '$current/bin/lanrurugi-server' doctor" || true
else
    LANG=zh_CN.UTF-8 "$current/bin/lanrurugi-server" doctor || true
fi

port_now="$(sed -n 's/^LANRURUGI_BIND=.*:\([0-9]*\)$/\1/p' "$data/lanrurugi.env" 2>/dev/null | tail -n 1)"
echo
say "完成：LANrurugi $version"
if [ -n "$service" ]; then
    ip=""
    case "$os" in
        Linux) ip="$(hostname -I 2>/dev/null | awk '{print $1}')" ;;
        Darwin) ip="$(ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 2>/dev/null || true)" ;;
        FreeBSD) ip="$(ifconfig 2>/dev/null | awk '/inet / && $2 != "127.0.0.1" { print $2; exit }')" ;;
    esac
    echo "    打开 http://${ip:-localhost}:${port_now:-3000} ，首次运行向导会引导你设置密码"
    echo "    配置文件：$data/lanrurugi.env（改完重启服务生效）"
fi
echo "    升级：再运行一次这条安装命令"
echo "    自检：$current/bin/lanrurugi-server doctor"
