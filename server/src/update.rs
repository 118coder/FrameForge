//! FrameForge 更新检测与自升级
//! 原则：低频、静默失败、用户确认后才动文件、出错可回滚。
//! 不新增任何编译依赖，网络请求交给 Windows 自带的 PowerShell。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 当前程序版本。上游发版后，tag 版本号比它大才会提示。
pub const CURRENT_VERSION: &str = "0.1";
const DEFAULT_API: &str = "https://api.github.com/repos/118coder/FrameForge/releases/latest";

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub asset_name: String,
    pub download_url: String,
    pub size: u64,
}

fn api_url() -> String {
    match std::env::var("FF_UPDATE_API") {
        Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => DEFAULT_API.to_string(),
    }
}

/// 解析 v1.2.3 / 1.2 / V2.0.0 这类版本号，解析不了就当作不更新。
fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim();
    let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
    let mut it = s.split('.');
    let a: u64 = it.next()?.trim().parse().ok()?;
    let b: u64 = it.next()?.trim().parse().ok()?;
    let c: u64 = match it.next() {
        Some(x) => x.trim().parse().unwrap_or(0),
        None => 0,
    };
    Some((a, b, c))
}

pub fn is_newer(latest: &str) -> bool {
    match (parse_version(latest), parse_version(CURRENT_VERSION)) {
        (Some(a), Some(b)) => a > b,
        _ => false, // 版本号不认识就不提示，宁可漏报也不误报
    }
}

/// 统一跑 PowerShell，返回 stdout；失败时返回精简过的错误信息。
fn run_ps(script: &str, env_vars: &[(&str, &str)]) -> Result<String, String> {
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", script]);
    for (k, v) in env_vars {
        cmd.env(k, v);
    }
    let out = cmd.output().map_err(|e| format!("无法启动 PowerShell：{}", e))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        return Err(if err.is_empty() {
            "网络请求失败".to_string()
        } else {
            err.chars().take(160).collect()
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// 查询最新发行版。任何异常都只返回 Err，由前端静默处理，不打扰用户。
pub fn check() -> Result<Option<ReleaseInfo>, String> {
    let script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
try {
  $r = Invoke-RestMethod -Uri $env:FF_UPDATE_API -Headers @{'User-Agent'='FrameForgeUpdater';'Accept'='application/vnd.github+json'} -TimeoutSec 8 -UseBasicParsing
  Write-Output ("TAG:" + $r.tag_name)
  foreach ($a in $r.assets) {
    Write-Output ("ASSET:" + $a.name + "|" + $a.browser_download_url + "|" + $a.size)
  }
} catch {
  [Console]::Error.WriteLine($_.Exception.Message)
  exit 1
}
"#;
    let stdout = run_ps(script, &[("FF_UPDATE_API", &api_url())])?;

    let mut version = String::new();
    let mut assets: Vec<(String, String, u64)> = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("TAG:") {
            version = v.trim().to_string();
        } else if let Some(a) = line.strip_prefix("ASSET:") {
            let p: Vec<&str> = a.splitn(3, '|').collect();
            if p.len() == 3 {
                if let Ok(sz) = p[2].trim().parse::<u64>() {
                    assets.push((p[0].trim().to_string(), p[1].trim().to_string(), sz));
                }
            }
        }
    }

    if version.is_empty() || !is_newer(&version) {
        return Ok(None);
    }
    // 优先单文件 exe，其次 zip；两者都没有就静默跳过（避免下载到源码包）
    let picked = assets
        .iter()
        .find(|a| a.0.to_ascii_lowercase().ends_with(".exe"))
        .or_else(|| assets.iter().find(|a| a.0.to_ascii_lowercase().ends_with(".zip")));
    match picked {
        Some(a) => Ok(Some(ReleaseInfo {
            version,
            asset_name: a.0.clone(),
            download_url: a.1.clone(),
            size: a.2,
        })),
        None => Ok(None),
    }
}

/// 只接受 GitHub 官方下载域名，避免被传入的地址拿去做别的事。
/// FF_UPDATE_TEST=1 时允许本地地址，仅用于自动化测试，默认关闭。
fn safe_url(url: &str) -> bool {
    if std::env::var("FF_UPDATE_TEST").ok().as_deref() == Some("1") {
        return url.starts_with("http://127.0.0.1:")
            || url.starts_with("http://localhost:")
            || url.starts_with("https://github.com/")
            || url.starts_with("https://objects.githubusercontent.com/");
    }
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://github.com/")
        || lower.starts_with("https://objects.githubusercontent.com/")
        || lower.starts_with("https://api.github.com/")
}

fn app_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    exe.parent()
        .map(|p| p.to_path_buf())
        .ok_or_else(|| "无法确定程序目录".to_string())
}

/// 下载 + 校验 + 写替换脚本 + 启动脚本。成功后主进程会在响应发出后退出。
pub fn install(info: &ReleaseInfo) -> Result<String, String> {
    if !safe_url(&info.download_url) {
        return Err("下载地址不是 GitHub 官方域名，已拒绝".to_string());
    }
    let dir = app_dir()?;
    let tmp = dir.join("FrameForge.update.new");
    let _ = fs::remove_file(&tmp);

    let download_script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
try {
  Invoke-WebRequest -Uri $env:FF_DL_URL -OutFile $env:FF_DL_OUT -UseBasicParsing -TimeoutSec 90
} catch {
  [Console]::Error.WriteLine($_.Exception.Message)
  exit 1
}
"#;
    let out_path = tmp.to_string_lossy().into_owned();
    run_ps(
        download_script,
        &[("FF_DL_URL", &info.download_url), ("FF_DL_OUT", &out_path)],
    )?;

    let actual = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    if actual == 0 {
        let _ = fs::remove_file(&tmp);
        return Err("下载文件为空".to_string());
    }
    if info.size > 0 && actual != info.size {
        let _ = fs::remove_file(&tmp);
        return Err(format!("文件大小不符（期望 {}，实际 {}）", info.size, actual));
    }

    // zip 包：解压后取里面的 exe
    if info.asset_name.to_ascii_lowercase().ends_with(".zip") {
        let unzip_dir = dir.join("FrameForge.update.unzip");
        let _ = fs::remove_dir_all(&unzip_dir);
        fs::create_dir_all(&unzip_dir).map_err(|e| e.to_string())?;
        let unzip_script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
try {
  Expand-Archive -LiteralPath $env:FF_ZIP -DestinationPath $env:FF_UNZIP -Force
} catch {
  [Console]::Error.WriteLine($_.Exception.Message)
  exit 1
}
"#;
        let zip_path = tmp.to_string_lossy().into_owned();
        let unzip_path = unzip_dir.to_string_lossy().into_owned();
        run_ps(unzip_script, &[("FF_ZIP", &zip_path), ("FF_UNZIP", &unzip_path)])?;
        let exe = find_exe(&unzip_dir).ok_or_else(|| "更新包里没有 exe".to_string())?;
        fs::copy(&exe, &tmp).map_err(|e| e.to_string())?;
        let _ = fs::remove_dir_all(&unzip_dir);
    }

    // 最后确认是可执行文件（MZ 头），防止把网页/源码当程序替换掉
    if let Ok(mut f) = fs::File::open(&tmp) {
        let mut head = [0u8; 2];
        if f.read_exact(&mut head).is_ok() && head != [b'M', b'Z'] {
            let _ = fs::remove_file(&tmp);
            return Err("更新包不是有效的 Windows 程序".to_string());
        }
    }

    let exe_path = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_full = exe_path.to_string_lossy().into_owned();
    let new_full = tmp.to_string_lossy().into_owned();
    let bat_path = dir.join("FrameForge.update.bat");

    // 等待主进程退出 → 旧 exe 备份 → 新 exe 上位 → 重启；替换失败自动回滚。
    // 延迟用 ping 而不是 timeout：PATH 被 Git Bash 等环境污染时，timeout 会调到
    // POSIX 版本并报「invalid time interval」，导致等待失效、可能在旧进程未退出时替换。
    // 自删和 exit 写在同一行，避免 cmd 再去读已删除的脚本而报「batch file cannot be found」。
    let bat = format!(
        "@echo off\r\nchcp 65001 >nul\r\n\
%SystemRoot%\\System32\\ping.exe -n 3 127.0.0.1 >nul 2>&1\r\n\
if exist \"{exe}.bak\" del /f /q \"{exe}.bak\" >nul 2>&1\r\n\
move /y \"{exe}\" \"{exe}.bak\" >nul 2>&1\r\n\
if errorlevel 1 goto :fail\r\n\
move /y \"{new}\" \"{exe}\" >nul 2>&1\r\n\
if errorlevel 1 goto :rollback\r\n\
start \"\" \"{exe}\"\r\n\
del \"%~f0\" & exit /b 0\r\n\
:rollback\r\n\
move /y \"{exe}.bak\" \"{exe}\" >nul 2>&1\r\n\
del \"%~f0\" & exit /b 1\r\n\
:fail\r\n\
del \"%~f0\" & exit /b 1\r\n",
        exe = exe_full,
        new = new_full
    );
    fs::write(&bat_path, bat.as_bytes()).map_err(|e| e.to_string())?;

    let bat_str = bat_path.to_string_lossy().into_owned();
    // 直接用 cmd /c 执行脚本：脚本结束时 cmd 自行退出。
    // 不用 `start` 启动 bat，避免 Windows 把它挂成 /K 常驻窗口。
    Command::new("cmd")
        .args(["/c", &bat_str])
        .spawn()
        .map_err(|e| format!("无法启动升级脚本：{}", e))?;

    Ok(format!("已下载 {}，程序即将重启完成升级", info.version))
}

fn find_exe(dir: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()? {
        let p = entry.ok()?.path();
        if p.is_file()
            && p.extension()
                .map(|e| e.eq_ignore_ascii_case("exe"))
                .unwrap_or(false)
        {
            return Some(p);
        }
    }
    None
}

/// 手写 JSON 字符串转义，避免引入 serde 依赖。
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
