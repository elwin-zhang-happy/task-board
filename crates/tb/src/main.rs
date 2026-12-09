use std::{
    cmp::Ordering,
    collections::HashSet,
    env, fs,
    io::{self, BufRead, BufReader, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use clap::{Args, Parser, Subcommand};
use regex::Regex;
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;
use url::Url;

const DEFAULT_TENANT: &str = "00000000-0000-0000-0000-000000000001";
const DEFAULT_PORTS: std::ops::RangeInclusive<u16> = 17820..=17839;
/// Tauri bundle identifier: the desktop app stores its token in this per-user
/// data directory.
const APP_IDENTIFIER: &str = "com.lighthouse.taskboard";
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const HARD_TIMEOUT_DEFAULT: i64 = 60;
const MAX_OUTPUT_DEFAULT: i64 = 1024 * 1024;
const MAX_OUTPUT_MIN: i64 = 1024;
const MAX_OUTPUT_MAX: i64 = 64 * 1024 * 1024;
const OUTPUT_NOTICE: &str = "\n[tb: 输出超过上限，已截断]\n";

const TEMPLATE: &str = "## 背景
（为什么要做；现状和问题）

## 目标
（这个功能完成后，用户/系统能做什么；范围与不做什么）

## 实现步骤
1. （按顺序写要做的事：改哪个模块、文件或接口）
2. （迁移、开关、回滚点）

## 基线
（改动前的现状：当前行为、版本、数据规模或指标；用来判断改动后是否真的变化）

## 验收标准
- [ ] （可观察的行为 1：给定…当…则…）
- [ ] （可观察的行为 2：正常路径）
- [ ] （失败/边界路径）
- [ ] （数据或权限约束）

## 验证方式
（具体命令、测试文件或手动步骤；期望结果）
";

const STATUS_ALIASES: &[(&str, &str)] = &[
    ("backlog", "backlog"),
    ("待办池", "backlog"),
    ("待办", "backlog"),
    ("todo", "todo"),
    ("待开始", "todo"),
    ("待做", "todo"),
    ("in_progress", "in_progress"),
    ("in-progress", "in_progress"),
    ("进行中", "in_progress"),
    ("执行中", "in_progress"),
    ("开始", "in_progress"),
    ("in_review", "in_review"),
    ("in-review", "in_review"),
    ("待验收", "in_review"),
    ("测试中", "in_review"),
    ("测试", "in_review"),
    ("验收", "in_review"),
    ("done", "done"),
    ("已完成", "done"),
    ("完成", "done"),
    ("blocked", "blocked"),
    ("阻塞", "blocked"),
    ("cancelled", "cancelled"),
    ("canceled", "cancelled"),
    ("已取消", "cancelled"),
];

const STATUS_NAMES: &[(&str, &str)] = &[
    ("backlog", "待办池"),
    ("todo", "待开始"),
    ("in_progress", "进行中"),
    ("in_review", "待验收"),
    ("done", "已完成"),
    ("blocked", "阻塞"),
    ("cancelled", "已取消"),
];

const CARD_HELP: &str = "卡片引用：UUID、#编号、编号，或标题片段（唯一匹配时自动定位）";

// ------------------------------------------------------------------ errors

#[derive(Debug)]
struct CliError {
    code: i32,
    message: String,
}

impl CliError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn usage(message: impl Into<String>) -> Self {
        Self::new(2, message)
    }

    fn rejected(message: impl Into<String>) -> Self {
        Self::new(1, message)
    }

    fn unreachable(message: impl Into<String>) -> Self {
        Self::new(3, message)
    }
}

type CliResult<T> = Result<T, CliError>;

// --------------------------------------------------------------------- cli

#[derive(Parser)]
#[command(
    name = "tb",
    about = "Lighthouse Task Board 客户端：通用 HTTP 调用，以及建卡必须带完整验收的卡片工作流。"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 探测 /api/health（免凭据）
    Health,
    /// 显示解析出的地址、租户和打码 token
    Config,
    /// 跟随 /api/events/stream（SSE）
    Stream,
    /// 读取；path 可写 /api/issues 或 issues
    #[command(name = "GET", visible_alias = "get")]
    Get {
        /// 接口路径，如 issues?status=todo
        path: String,
        /// 请求体：JSON 字符串、@文件 或 -（stdin）
        body: Option<String>,
    },
    /// 创建或触发；body 为 JSON、@file 或 -
    #[command(name = "POST", visible_alias = "post")]
    Post { path: String, body: Option<String> },
    /// 局部更新；body 为 JSON、@file 或 -
    #[command(name = "PATCH", visible_alias = "patch")]
    Patch { path: String, body: Option<String> },
    /// 删除/归档；归档 issue 需 LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE=1
    #[command(name = "DELETE", visible_alias = "delete")]
    Delete { path: String, body: Option<String> },
    /// 检查连接、token 和状态列
    Doctor,
    /// 打印卡片描述模板
    Template,
    /// 列出卡片
    Ls {
        /// 状态 key 或中文名（默认全部未归档）
        status: Option<String>,
        /// 包含已归档
        #[arg(long)]
        all: bool,
        /// 项目名或 ID
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 2000)]
        limit: i64,
        #[arg(long)]
        json: bool,
    },
    /// 读取一张卡片的完整内容
    Show {
        /// 卡片引用：编号（12 或 #12）、UUID，或标题片段
        card: String,
        /// 同时读取评论
        #[arg(long)]
        comments: bool,
        #[arg(long)]
        json: bool,
    },
    /// 创建卡片（强制背景/目标/实现步骤/基线/验收标准）
    Add(AddArgs),
    /// 移动到某个状态列（列首）
    Move {
        #[arg(help = CARD_HELP)]
        card: String,
        /// 状态 key 或中文名，如 执行中/测试中/已完成
        status: String,
    },
    /// 移入 in_progress（进行中/执行中）
    Start {
        #[arg(help = CARD_HELP)]
        card: String,
    },
    /// 移入 in_review（待验收/测试中）
    Test {
        #[arg(help = CARD_HELP)]
        card: String,
    },
    /// 移入 done（已完成）
    Done {
        #[arg(help = CARD_HELP)]
        card: String,
    },
    /// 移入 blocked（阻塞）
    Block {
        #[arg(help = CARD_HELP)]
        card: String,
    },
    /// 给卡片添加评论
    Comment {
        #[arg(help = CARD_HELP)]
        card: String,
        /// 评论正文；省略时用 --file
        body: Option<String>,
        /// 从文件读取；- 表示 stdin
        #[arg(short = 'f', long)]
        file: Option<String>,
    },
    /// 修改标题/描述/优先级（不能改状态）
    Edit(EditArgs),
    /// 搜索卡片（默认标题+描述子串，支持中文）
    Find {
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: i64,
        /// 打印每张匹配卡片的完整内容（配合 --limit 控制数量）
        #[arg(long)]
        full: bool,
        /// 改用 /api/search 的 FTS5 全文检索（英文更好；CJK 分词有限）
        #[arg(long)]
        fts: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
struct AddArgs {
    #[arg(short = 't', long)]
    title: String,
    /// 描述文件；- 表示 stdin；省略且非交互时读 stdin
    #[arg(short = 'f', long = "desc-file")]
    desc_file: Option<String>,
    /// 默认 todo（待开始）
    #[arg(long, default_value = "todo")]
    status: String,
    #[arg(
        long,
        default_value = "none",
        value_parser = ["urgent", "high", "medium", "low", "none"]
    )]
    priority: String,
    #[arg(long = "due-date")]
    due_date: Option<String>,
    /// 标签名或 UUID，可重复
    #[arg(long = "label")]
    label: Vec<String>,
    /// 父卡片引用
    #[arg(long)]
    parent: Option<String>,
    /// 项目名或 ID（省略时使用默认项目）
    #[arg(long)]
    project: Option<String>,
    /// 跳过建卡规范检查（不推荐）
    #[arg(long = "allow-missing-acceptance")]
    allow_missing_acceptance: bool,
    /// 允许与现有未归档卡片完全同标题（默认拒绝，避免重复建卡）
    #[arg(long = "allow-duplicate")]
    allow_duplicate: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct EditArgs {
    #[arg(help = CARD_HELP)]
    card: String,
    #[arg(short = 't', long)]
    title: Option<String>,
    #[arg(short = 'f', long = "desc-file")]
    desc_file: Option<String>,
    #[arg(
        long,
        value_parser = ["urgent", "high", "medium", "low", "none"]
    )]
    priority: Option<String>,
    #[arg(long = "allow-missing-acceptance")]
    allow_missing_acceptance: bool,
    #[arg(long)]
    json: bool,
}

// -------------------------------------------------------------------- main

fn main() {
    let cli = Cli::parse();
    match real_main(cli) {
        Ok(()) => {}
        Err(error) => {
            if !error.message.is_empty() {
                eprintln!("tb: {}", error.message);
            }
            std::process::exit(error.code);
        }
    }
}

fn real_main(cli: Cli) -> CliResult<()> {
    let streaming = matches!(cli.command, Command::Stream);
    if !streaming {
        install_deadline()?;
    }
    let mut out = Out::new(output_limit()?);
    let result = run(cli, &mut out);
    out.finish();
    result
}

fn run(cli: Cli, out: &mut Out) -> CliResult<()> {
    match cli.command {
        Command::Health => cmd_health(out),
        Command::Config => cmd_config(out),
        Command::Stream => cmd_stream(),
        Command::Get { path, body } => cmd_http(out, "GET", &path, body.as_deref()),
        Command::Post { path, body } => cmd_http(out, "POST", &path, body.as_deref()),
        Command::Patch { path, body } => cmd_http(out, "PATCH", &path, body.as_deref()),
        Command::Delete { path, body } => cmd_http(out, "DELETE", &path, body.as_deref()),
        Command::Doctor => cmd_doctor(out),
        Command::Template => {
            out.write(TEMPLATE);
            Ok(())
        }
        Command::Ls {
            status,
            all,
            project,
            limit,
            json,
        } => cmd_ls(out, status.as_deref(), all, project.as_deref(), limit, json),
        Command::Show {
            card,
            comments,
            json,
        } => cmd_show(out, &card, comments, json),
        Command::Add(args) => cmd_add(out, args),
        Command::Move { card, status } => cmd_move(out, &card, &status),
        Command::Start { card } => cmd_move(out, &card, "in_progress"),
        Command::Test { card } => cmd_move(out, &card, "in_review"),
        Command::Done { card } => cmd_move(out, &card, "done"),
        Command::Block { card } => cmd_move(out, &card, "blocked"),
        Command::Comment { card, body, file } => {
            cmd_comment(out, &card, body.as_deref(), file.as_deref())
        }
        Command::Edit(args) => cmd_edit(out, args),
        Command::Find {
            query,
            limit,
            full,
            fts,
            json,
        } => cmd_find(out, &query, limit, full, fts, json),
    }
}

// ------------------------------------------------------------------ output

struct Out {
    limit: usize,
    written: usize,
    truncated: bool,
}

impl Out {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            written: 0,
            truncated: false,
        }
    }

    fn line(&mut self, text: &str) {
        let mut buffer = String::with_capacity(text.len() + 1);
        buffer.push_str(text);
        buffer.push('\n');
        self.write(&buffer);
    }

    fn write(&mut self, text: &str) {
        if self.truncated {
            return;
        }
        let remaining = self.limit.saturating_sub(self.written);
        let stdout = io::stdout();
        let mut stdout = stdout.lock();
        if text.len() > remaining {
            let mut cut = remaining;
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
            let _ = stdout.write_all(&text.as_bytes()[..cut]);
            let _ = stdout.write_all(OUTPUT_NOTICE.as_bytes());
            let _ = stdout.flush();
            self.written = self.limit;
            self.truncated = true;
        } else {
            let _ = stdout.write_all(text.as_bytes());
            self.written += text.len();
        }
    }

    fn finish(&mut self) {
        let _ = io::stdout().flush();
    }
}

fn dump(out: &mut Out, value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => out.line(&text),
        Err(error) => out.line(&format!("（无法序列化 JSON：{error}）")),
    }
}

// ---------------------------------------------------------------- config

struct Config {
    base: String,
    tenant: String,
    token: Option<String>,
}

static CONFIG: OnceLock<Config> = OnceLock::new();
static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();

fn config() -> CliResult<&'static Config> {
    if let Some(config) = CONFIG.get() {
        return Ok(config);
    }
    let config = discover_config()?;
    let _ = CONFIG.set(config);
    CONFIG
        .get()
        .ok_or_else(|| CliError::usage("配置初始化失败"))
}

fn discover_config() -> CliResult<Config> {
    let tenant = env::var("LIGHTHOUSE_TASK_BOARD_TENANT_ID")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_TENANT.to_string());

    let configured = configured_base()?;
    let bases: Vec<String> = match &configured {
        Some(base) => vec![base.clone()],
        None => DEFAULT_PORTS
            .map(|port| format!("http://127.0.0.1:{port}"))
            .filter(|base| {
                url_ok(
                    &format!("{base}/api/health"),
                    &[],
                    Duration::from_millis(500),
                )
            })
            .collect(),
    };

    let tokens = token_candidates();
    for token in &tokens {
        for base in &bases {
            if authenticated(base, token, &tenant) {
                return Ok(Config {
                    base: base.clone(),
                    tenant,
                    token: Some(token.clone()),
                });
            }
        }
    }

    let base = configured
        .or_else(|| bases.first().cloned())
        .unwrap_or_else(|| "http://127.0.0.1:17820".to_string());
    Ok(Config {
        base,
        tenant,
        token: tokens.into_iter().next(),
    })
}

fn configured_base() -> CliResult<Option<String>> {
    let url = env::var("LIGHTHOUSE_TASK_BOARD_API_URL").unwrap_or_default();
    let url = url.trim();
    if !url.is_empty() {
        return validate_base(url).map(Some);
    }

    let port = env::var("LIGHTHOUSE_TASK_BOARD_PORT").unwrap_or_default();
    let port = port.trim();
    if !port.is_empty() {
        let parsed: u16 = port.parse().map_err(|_| {
            CliError::usage(format!("LIGHTHOUSE_TASK_BOARD_PORT 不是合法端口：'{port}'"))
        })?;
        if parsed == 0 {
            return Err(CliError::usage(format!(
                "LIGHTHOUSE_TASK_BOARD_PORT 不是合法端口：'{port}'"
            )));
        }
        return Ok(Some(format!("http://127.0.0.1:{parsed}")));
    }
    Ok(None)
}

fn validate_base(url: &str) -> CliResult<String> {
    let invalid = || {
        CliError::usage(format!(
            "LIGHTHOUSE_TASK_BOARD_API_URL 必须是回环 http 地址（本 CLI 未启用 TLS）：'{url}'"
        ))
    };
    let parsed = Url::parse(url).map_err(|_| invalid())?;
    if parsed.scheme() != "http" {
        return Err(invalid());
    }
    let host = parsed.host_str().ok_or_else(invalid)?;
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]");
    if !loopback && env::var("LIGHTHOUSE_TASK_BOARD_ALLOW_REMOTE").as_deref() != Ok("1") {
        return Err(CliError::usage(format!(
            "拒绝非回环地址 {host}：bearer token 只应发给本机。确需远程请设 LIGHTHOUSE_TASK_BOARD_ALLOW_REMOTE=1。"
        )));
    }
    Ok(url.trim_end_matches('/').to_string())
}

fn app_data_token_paths() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if cfg!(target_os = "macos") {
        if let Some(home) = env::var_os("HOME") {
            roots.push(
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support"),
            );
        }
    } else if cfg!(windows) {
        if let Some(appdata) = env::var_os("APPDATA") {
            roots.push(PathBuf::from(appdata));
        }
    } else if let Some(data_home) = env::var_os("XDG_DATA_HOME") {
        if !data_home.is_empty() {
            roots.push(PathBuf::from(data_home));
        }
    } else if let Some(home) = env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".local").join("share"));
    }
    roots
        .into_iter()
        .map(|root| root.join(APP_IDENTIFIER).join("api-token"))
        .collect()
}

fn token_candidates() -> Vec<String> {
    let mut tokens = Vec::new();
    push_token(
        &mut tokens,
        env::var("LIGHTHOUSE_TASK_BOARD_API_TOKEN").ok(),
    );

    let mut files = Vec::new();
    if let Ok(configured) = env::var("LIGHTHOUSE_TASK_BOARD_TOKEN_FILE") {
        let configured = configured.trim();
        if !configured.is_empty() {
            files.push(PathBuf::from(configured));
        }
    }
    if let Ok(current) = env::current_dir() {
        for directory in current.ancestors() {
            files.push(directory.join("api-token"));
            if directory.join(".git").exists() {
                break;
            }
        }
    }
    files.extend(app_data_token_paths());
    for path in files {
        if let Ok(contents) = fs::read_to_string(path) {
            push_token(&mut tokens, Some(contents));
        }
    }
    tokens
}

fn push_token(tokens: &mut Vec<String>, value: Option<String>) {
    let value = value.unwrap_or_default();
    let value = value.trim();
    if !value.is_empty() && !tokens.iter().any(|token| token == value) {
        tokens.push(value.to_string());
    }
}

fn require_token(config: &Config) -> CliResult<()> {
    if config.token.is_some() {
        Ok(())
    } else {
        Err(missing_token_error())
    }
}

fn missing_token_error() -> CliError {
    CliError::usage(
        "没有找到 API token。\n  - 桌面应用把 token 保存在应用数据目录的 api-token；\n    独立服务器写在数据库同目录的 api-token（默认仓库根目录）。\n  - 或设置 LIGHTHOUSE_TASK_BOARD_API_TOKEN / LIGHTHOUSE_TASK_BOARD_TOKEN_FILE。",
    )
}

// -------------------------------------------------------------------- http

fn http_client() -> CliResult<&'static reqwest::blocking::Client> {
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|error| CliError::usage(format!("无法初始化 HTTP 客户端：{error}")))?;
    let _ = CLIENT.set(client);
    CLIENT
        .get()
        .ok_or_else(|| CliError::usage("HTTP 客户端初始化失败"))
}

fn request_builder(
    method: &str,
    url: &str,
    timeout: Option<Duration>,
) -> CliResult<reqwest::blocking::RequestBuilder> {
    let client = http_client()?;
    let method = reqwest::Method::from_bytes(method.as_bytes())
        .map_err(|_| CliError::usage(format!("未知 HTTP 方法：{method}")))?;
    let mut request = client.request(method, url);
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    Ok(request)
}

fn url_ok(url: &str, headers: &[(&str, String)], timeout: Duration) -> bool {
    let Ok(client) = http_client() else {
        return false;
    };
    let mut request = client.get(url).timeout(timeout);
    for (name, value) in headers {
        request = request.header(*name, value.as_str());
    }
    request
        .send()
        .is_ok_and(|response| response.status().is_success())
}

fn authenticated(base: &str, token: &str, tenant: &str) -> bool {
    let authorization = format!("Bearer {token}");
    let headers = [
        ("Authorization", authorization),
        ("X-Tenant-ID", tenant.to_string()),
        ("Accept", "application/json".to_string()),
    ];
    url_ok(
        &format!("{base}/api/meta"),
        &headers,
        Duration::from_secs(1),
    )
}

fn transport_error(error: reqwest::Error, base: &str) -> CliError {
    if error.is_connect() || error.is_timeout() {
        CliError::unreachable(format!("无法连接 {base}：{error}。服务器启动了吗？"))
    } else {
        CliError::unreachable(format!("请求失败：{error}。服务器是否提前关闭了连接？"))
    }
}

fn api_text(
    method: &str,
    path: &str,
    body_text: Option<&str>,
    timeout: Duration,
) -> CliResult<(u16, String)> {
    let config = config()?;
    let token = config.token.as_deref().ok_or_else(missing_token_error)?;
    let normalized = normalize_path(path);
    let url = format!("{}{}", config.base, normalized);
    let request_id = uuid::Uuid::new_v4().to_string();
    let authorization = format!("Bearer {token}");
    let headers = [
        ("Authorization", authorization.as_str()),
        ("X-Tenant-ID", config.tenant.as_str()),
        ("Accept", "application/json"),
        ("X-Request-Id", request_id.as_str()),
    ];

    let mut request = request_builder(method, &url, Some(timeout))?;
    for (name, value) in headers {
        request = request.header(name, value);
    }
    if let Some(body) = body_text {
        request = request
            .header("Content-Type", "application/json")
            .body(body.to_string());
    }

    let response = request
        .send()
        .map_err(|error| transport_error(error, &config.base))?;
    let status = response.status().as_u16();
    let bytes = response
        .bytes()
        .map_err(|error| CliError::unreachable(format!("读取响应失败：{error}")))?;
    audit(method, &normalized, status);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if (200..=299).contains(&status) {
        Ok((status, text))
    } else {
        Err(http_error(status, &text))
    }
}

fn api(method: &str, path: &str, body: Option<&Value>, timeout: Duration) -> CliResult<Value> {
    let body_text = match body {
        Some(body) => Some(
            serde_json::to_string(body)
                .map_err(|error| CliError::usage(format!("请求体不是合法 JSON：{error}")))?,
        ),
        None => None,
    };
    let (_, raw) = api_text(method, path, body_text.as_deref(), timeout)?;
    if raw.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&raw)
        .map_err(|error| CliError::unreachable(format!("响应不是合法 JSON：{error}")))
}

fn public_get(path: &str, timeout: Duration) -> Option<Value> {
    let config = config().ok()?;
    let client = http_client().ok()?;
    let response = client
        .get(format!("{}{}", config.base, path))
        .header("Accept", "application/json")
        .timeout(timeout)
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = response.bytes().ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn http_error(status: u16, raw: &str) -> CliError {
    let envelope = serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|value| value.get("error").cloned())
        .unwrap_or(Value::Null);
    let code = envelope.get("code").and_then(Value::as_str).unwrap_or("");
    let message = envelope
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| raw.chars().take(500).collect());
    let mut text = format!("HTTP {status} {code} — {message}");
    text = text.trim_end().to_string();

    if let Some(fields) = envelope.get("fields").and_then(Value::as_object) {
        let pairs: Vec<String> = fields
            .iter()
            .map(|(key, value)| format!("{key}={}", display_value(value)))
            .collect();
        if !pairs.is_empty() {
            text.push_str(&format!("\n  字段: {}", pairs.join(", ")));
        }
    }
    if let Some(request_id) = envelope.get("request_id").and_then(Value::as_str) {
        text.push_str(&format!("\n  request_id: {request_id}"));
    }
    if status == 401 {
        text.push_str("\n  检查 LIGHTHOUSE_TASK_BOARD_API_TOKEN 或 api-token 文件。");
    }
    if (301..=308).contains(&status) {
        text.push_str("\n  拒绝跟随重定向，避免 bearer token 被转发到其他主机。");
    }
    if status == 409 {
        text.push_str("\n  重新 show 一次卡片拿到最新 revision 后重试。");
    }
    CliError::rejected(text)
}

fn display_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn normalize_path(path: &str) -> String {
    if path.starts_with("/api/") || path == "/api" {
        path.to_string()
    } else if path.starts_with('/') {
        format!("/api{path}")
    } else {
        format!("/api/{path}")
    }
}

fn audit(method: &str, path: &str, status: u16) {
    let Some(destination) = env::var("LIGHTHOUSE_TASK_BOARD_AUDIT_LOG")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let timestamp = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();
    let entry = json!({
        "ts": timestamp,
        "method": method,
        "path": path,
        "status": status,
    });
    let result = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&destination)
        .and_then(|mut file| writeln!(file, "{entry}"));
    if let Err(error) = result {
        eprintln!("tb: 写审计日志失败（忽略）：{error}");
    }
}

fn install_deadline() -> CliResult<()> {
    let seconds = env_int(
        "LIGHTHOUSE_TASK_BOARD_TIMEOUT",
        HARD_TIMEOUT_DEFAULT,
        1,
        600,
    )?;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(seconds as u64));
        let _ = io::stdout().flush();
        eprintln!("tb: 执行超过 {seconds}s 硬超时，已终止。");
        let _ = io::stderr().flush();
        std::process::exit(4);
    });
    Ok(())
}

fn output_limit() -> CliResult<usize> {
    Ok(env_int(
        "LIGHTHOUSE_TASK_BOARD_MAX_OUTPUT_BYTES",
        MAX_OUTPUT_DEFAULT,
        MAX_OUTPUT_MIN,
        MAX_OUTPUT_MAX,
    )? as usize)
}

fn env_int(name: &str, default: i64, low: i64, high: i64) -> CliResult<i64> {
    let raw = env::var(name).unwrap_or_default();
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(default);
    }
    let value: i64 = raw
        .parse()
        .map_err(|_| CliError::usage(format!("{name} 必须是整数，收到 '{raw}'")))?;
    if !(low..=high).contains(&value) {
        return Err(CliError::usage(format!(
            "{name} 必须在 {low}..{high} 之间，收到 {value}"
        )));
    }
    Ok(value)
}

// ---------------------------------------------------------------- helpers

fn status_name(key: &str) -> Option<&'static str> {
    STATUS_NAMES
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, label)| *label)
}

fn status_label(key: &str) -> String {
    match status_name(key) {
        Some(name) => format!("{name}({key})"),
        None => key.to_string(),
    }
}

fn status_alias(value: &str) -> Option<&'static str> {
    STATUS_ALIASES
        .iter()
        .find(|(alias, _)| *alias == value)
        .map(|(_, key)| *key)
}

fn resolve_status(value: &str) -> CliResult<String> {
    let cleaned = value.trim();
    if let Some(key) = status_alias(cleaned).or_else(|| status_alias(&cleaned.to_lowercase())) {
        return Ok(key.to_string());
    }
    let mut allowed: Vec<&str> = STATUS_ALIASES.iter().map(|(alias, _)| *alias).collect();
    allowed.sort_unstable();
    Err(CliError::usage(format!(
        "未知状态 '{value}'。可用：{}",
        allowed.join(", ")
    )))
}

fn normalize_title(text: &str) -> String {
    text.nfkc()
        .flat_map(char::to_lowercase)
        .filter(|character| character.is_alphanumeric())
        .collect()
}

fn title_score(title: &str, query: &str) -> f64 {
    let normalized_title = normalize_title(title);
    let normalized_query = normalize_title(query);
    if normalized_title.is_empty() || normalized_query.is_empty() {
        return 0.0;
    }
    if normalized_title == normalized_query {
        return 1000.0;
    }
    if let Some(position) = normalized_title.find(&normalized_query) {
        if position == 0 {
            return 900.0;
        }
        let character_position = normalized_title[..position].chars().count();
        return 800.0 - (character_position.min(100) as f64) * 0.1;
    }

    let normalized: String = query.nfkc().collect();
    let tokens: Vec<String> = normalized
        .to_lowercase()
        .split(|character: char| !character.is_alphanumeric() && character != '_')
        .map(normalize_title)
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.len() > 1 && tokens.iter().all(|token| normalized_title.contains(token)) {
        return 700.0;
    }
    0.0
}

#[derive(Clone, Copy)]
struct RankedMatch {
    score: f64,
    number: i64,
    index: usize,
}

fn rank_title_matches(issues: &[Value], query: &str) -> Vec<RankedMatch> {
    let mut seen = HashSet::new();
    let mut matches = Vec::new();
    for (index, issue) in issues.iter().enumerate() {
        let id = get_str(issue, "id");
        let score = title_score(get_str(issue, "title"), query);
        if score <= 0.0 || id.is_empty() || !seen.insert(id.to_string()) {
            continue;
        }
        matches.push(RankedMatch {
            score,
            number: number_of(issue),
            index,
        });
    }
    matches.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| left.number.cmp(&right.number))
    });
    matches
}

fn list_issues(query: Option<&str>) -> CliResult<Vec<Value>> {
    let mut params = vec![
        ("limit", "2000".to_string()),
        ("sort", "number".to_string()),
        ("include_archived", "true".to_string()),
    ];
    if let Some(query) = query {
        params.push(("q", query.to_string()));
    }
    let mut page = api(
        "GET",
        &format!("/api/issues?{}", query_string(&params)),
        None,
        HTTP_TIMEOUT,
    )?;
    let items = match &mut page {
        Value::Object(map) => map.remove("items"),
        _ => None,
    };
    Ok(match items {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    })
}

fn query_string(params: &[(&str, String)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in params {
        serializer.append_pair(key, value);
    }
    serializer.finish()
}

struct CardRef {
    id: String,
    issue: Option<Value>,
}

impl CardRef {
    fn load(&mut self) -> CliResult<&Value> {
        if self.issue.is_none() {
            let issue = api(
                "GET",
                &format!("/api/issues/{}", self.id),
                None,
                HTTP_TIMEOUT,
            )?;
            if !issue.is_object() {
                return Err(CliError::unreachable(format!(
                    "卡片 {} 的响应格式不正确",
                    self.id
                )));
            }
            self.issue = Some(issue);
        }
        Ok(self.issue.as_ref().expect("issue loaded above"))
    }
}

fn resolve_card(reference: &str) -> CliResult<CardRef> {
    let mut cleaned = reference.trim();
    if let Some(rest) = cleaned.strip_prefix('#') {
        cleaned = rest.trim();
    }
    if uuid_regex().is_match(cleaned) {
        return Ok(CardRef {
            id: cleaned.to_string(),
            issue: None,
        });
    }
    if !cleaned.is_empty() && cleaned.chars().all(|character| character.is_ascii_digit()) {
        let number: i64 = cleaned
            .parse()
            .map_err(|_| CliError::rejected(format!("找不到编号 #{cleaned} 的卡片")))?;
        let issues = list_issues(None)?;
        let matches: Vec<&Value> = issues
            .iter()
            .filter(|issue| number_of(issue) == number)
            .collect();
        if matches.is_empty() {
            return Err(CliError::rejected(format!("找不到编号 #{number} 的卡片")));
        }
        let issue = matches
            .iter()
            .find(|issue| !is_archived(issue))
            .copied()
            .unwrap_or(matches[0]);
        return Ok(CardRef {
            id: get_str(issue, "id").to_string(),
            issue: Some(issue.clone()),
        });
    }
    if cleaned.is_empty() {
        return Err(CliError::usage(
            "卡片引用不能为空（用 UUID、#编号、编号或标题片段）。",
        ));
    }

    // The server-side q keeps the payload small for normal title fragments; the
    // full scan catches word-order matches and punctuation differences.
    let mut issues = if cleaned.chars().count() <= 200 {
        list_issues(Some(cleaned))?
    } else {
        Vec::new()
    };
    let mut matches = rank_title_matches(&issues, cleaned);
    if matches.is_empty() {
        issues = list_issues(None)?;
        matches = rank_title_matches(&issues, cleaned);
    }
    if matches.is_empty() {
        return Err(CliError::rejected(format!(
            "找不到标题匹配 '{cleaned}' 的卡片；用 tb find '{cleaned}' 搜索标题和描述。"
        )));
    }

    let active: Vec<RankedMatch> = matches
        .iter()
        .filter(|item| !is_archived(&issues[item.index]))
        .copied()
        .collect();
    let matches = if active.is_empty() { matches } else { active };
    let top = matches[0];
    if matches.len() == 1 || (top.score >= 900.0 && matches[1].score < top.score) {
        let issue = &issues[top.index];
        return Ok(CardRef {
            id: get_str(issue, "id").to_string(),
            issue: Some(issue.clone()),
        });
    }

    let mut message = format!(
        "标题 '{cleaned}' 匹配到 {} 张卡片，无法唯一确定：",
        matches.len()
    );
    for item in matches.iter().take(10) {
        message.push_str(&format!("\n  {}", card_line(&issues[item.index])));
    }
    if matches.len() > 10 {
        message.push_str(&format!("\n  ……还有 {} 张", matches.len() - 10));
    }
    message.push_str("\n用更完整的标题片段或编号重试，例如：tb show <编号>");
    Err(CliError::usage(message))
}

fn resolve_label(value: &str) -> CliResult<String> {
    let cleaned = value.trim();
    if uuid_regex().is_match(cleaned) {
        return Ok(cleaned.to_string());
    }
    let page = api("GET", "/api/labels", None, HTTP_TIMEOUT)?;
    let labels = page
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for label in &labels {
        if get_str(label, "name").to_lowercase() == cleaned.to_lowercase() {
            return Ok(get_str(label, "id").to_string());
        }
    }
    let names = labels
        .iter()
        .map(|label| get_str(label, "name"))
        .collect::<Vec<_>>()
        .join(", ");
    let names = if names.is_empty() {
        "(无)".to_string()
    } else {
        names
    };
    Err(CliError::usage(format!(
        "找不到标签 '{cleaned}'。现有标签：{names}"
    )))
}

fn resolve_project(value: &str) -> CliResult<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(CliError::usage("项目名不能为空。"));
    }
    let page = api("GET", "/api/projects", None, HTTP_TIMEOUT)?;
    let projects = page
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for project in &projects {
        if get_str(project, "id") == cleaned {
            return Ok(cleaned.to_string());
        }
    }
    for project in &projects {
        if get_str(project, "name").trim().to_lowercase() == cleaned.to_lowercase() {
            return Ok(get_str(project, "id").to_string());
        }
    }
    let names = projects
        .iter()
        .map(|project| get_str(project, "name"))
        .collect::<Vec<_>>()
        .join(", ");
    let names = if names.is_empty() {
        "(无)".to_string()
    } else {
        names
    };
    Err(CliError::usage(format!(
        "找不到项目 '{cleaned}'。现有项目：{names}"
    )))
}

fn expand_tilde(spec: &str) -> PathBuf {
    let home = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE"));
    if spec == "~" {
        if let Some(home) = home {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = spec.strip_prefix("~/").or_else(|| spec.strip_prefix("~\\"))
        && let Some(home) = home
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(spec)
}

fn read_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(current) = env::current_dir()
        && let Ok(path) = current.canonicalize()
    {
        roots.push(path);
    }
    if let Ok(executable) = env::current_exe()
        && let Some(parent) = executable.parent()
        && let Ok(path) = parent.canonicalize()
    {
        roots.push(path);
    }
    for variable in ["TMPDIR", "TEMP", "TMP"] {
        if let Ok(value) = env::var(variable)
            && !value.trim().is_empty()
            && let Ok(path) = Path::new(&value).canonicalize()
        {
            roots.push(path);
        }
    }
    if let Ok(path) = env::temp_dir().canonicalize() {
        roots.push(path);
    }
    roots
}

fn checked_path(spec: &str) -> CliResult<PathBuf> {
    let expanded = expand_tilde(spec);
    let resolved = expanded
        .canonicalize()
        .map_err(|error| CliError::usage(format!("读不到文件 {}: {error}", expanded.display())))?;
    if env::var("LIGHTHOUSE_TASK_BOARD_ALLOW_ANY_PATH").as_deref() == Ok("1") {
        return Ok(resolved);
    }
    for root in read_roots() {
        if resolved.starts_with(&root) {
            return Ok(resolved);
        }
    }
    Err(CliError::usage(format!(
        "拒绝读取 {}：只允许当前目录、可执行文件目录或临时目录下的文件。确需其他路径请设 LIGHTHOUSE_TASK_BOARD_ALLOW_ANY_PATH=1。",
        resolved.display()
    )))
}

fn read_stdin() -> CliResult<String> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|error| CliError::usage(format!("读不到 stdin：{error}")))?;
    Ok(text)
}

fn read_text(spec: Option<&str>) -> CliResult<String> {
    match spec {
        None | Some("-") => {
            if io::stdin().is_terminal() {
                return Err(CliError::usage(
                    "需要内容：用 --desc-file <文件>，或通过 stdin 传入（-）。",
                ));
            }
            read_stdin()
        }
        Some(path) => {
            let path = checked_path(path)?;
            fs::read_to_string(&path)
                .map_err(|error| CliError::usage(format!("读不到文件 {}: {error}", path.display())))
        }
    }
}

fn read_body_arg(spec: Option<&str>) -> CliResult<Option<String>> {
    match spec {
        None => Ok(None),
        Some("-") => Ok(Some(read_stdin()?)),
        Some(spec) if spec.starts_with('@') => {
            let path = checked_path(&spec[1..])?;
            let text = fs::read_to_string(&path).map_err(|error| {
                CliError::usage(format!("读不到文件 {}: {error}", path.display()))
            })?;
            Ok(Some(text))
        }
        Some(spec) => Ok(Some(spec.to_string())),
    }
}

fn has_archive_marker(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            map.get("archive") == Some(&Value::Bool(true))
                || map.get("archived_at").is_some_and(|value| !value.is_null())
                || map.values().any(has_archive_marker)
        }
        Value::Array(items) => items.iter().any(has_archive_marker),
        _ => false,
    }
}

fn guard_archive(method: &str, path: &str, body_text: Option<&str>) -> CliResult<()> {
    if env::var("LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE").as_deref() == Ok("1") {
        return Ok(());
    }
    let normalized = normalize_path(path);
    let path_only = normalized
        .split(['?', '#'])
        .next()
        .unwrap_or(normalized.as_str());
    if method.eq_ignore_ascii_case("DELETE")
        && (path_only == "/api/issues" || path_only.starts_with("/api/issues/"))
    {
        return Err(CliError::usage(
            "归档由人手动完成。确由人要求归档时设 LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE=1。",
        ));
    }
    if let Some(body) = body_text
        && let Ok(payload) = serde_json::from_str::<Value>(body)
        && has_archive_marker(&payload)
    {
        return Err(CliError::usage(
            "拒绝批量归档/写 archived_at。归档由人手动完成；确由人要求时设 LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE=1。",
        ));
    }
    Ok(())
}

struct SectionRegexes {
    sections: [(&'static str, Regex); 4],
    acceptance: Regex,
}

fn heading_regex(names: &str) -> Regex {
    Regex::new(&format!(r"(?im)^\s{{0,3}}#{{1,6}}\s.*({names})")).expect("valid heading regex")
}

fn section_regexes() -> &'static SectionRegexes {
    static REGEXES: OnceLock<SectionRegexes> = OnceLock::new();
    REGEXES.get_or_init(|| SectionRegexes {
        sections: [
            ("背景", heading_regex("背景|background|context")),
            ("目标", heading_regex("目标|goal|objective")),
            (
                "实现步骤",
                heading_regex("实现步骤|步骤|steps|implementation plan|plan"),
            ),
            ("基线", heading_regex("基线|baseline|current state")),
        ],
        acceptance: heading_regex("验收|acceptance|definition of done|done when"),
    })
}

fn description_problems(description: &str) -> Vec<String> {
    let regexes = section_regexes();
    let mut problems = Vec::new();
    for (name, pattern) in &regexes.sections {
        if !pattern.is_match(description) {
            problems.push(format!("缺少「## {name}」小节标题"));
        }
    }
    if !regexes.acceptance.is_match(description) {
        problems.push("缺少「## 验收标准」小节标题".to_string());
    }
    static CHECKBOX: OnceLock<Regex> = OnceLock::new();
    let checkbox = CHECKBOX.get_or_init(|| {
        Regex::new(r"(?m)^\s{0,3}[-*+]\s+\[[ xX]\]\s+\S").expect("valid checkbox regex")
    });
    if !checkbox.is_match(description) {
        problems.push("验收标准下没有可勾选条目（- [ ] ...）".to_string());
    }
    problems
}

fn enforce_description(description: &str, allow_missing: bool) -> CliResult<()> {
    let problems = description_problems(description);
    if problems.is_empty() || allow_missing {
        return Ok(());
    }
    let mut message = String::from("卡片描述不符合建卡规范，已拒绝创建/修改：");
    for problem in problems {
        message.push_str(&format!("\n  - {problem}"));
    }
    message.push_str(
        "\n\n请按下面的模板补齐（背景、目标、实现步骤、基线、验收标准缺一不可；验收标准要覆盖正常路径、失败路径和边界）：\n\n",
    );
    message.push_str(TEMPLATE);
    Err(CliError::usage(message))
}

fn uuid_regex() -> &'static Regex {
    static UUID: OnceLock<Regex> = OnceLock::new();
    UUID.get_or_init(|| {
        Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
            .expect("valid UUID regex")
    })
}

fn number_of(issue: &Value) -> i64 {
    issue.get("number").and_then(Value::as_i64).unwrap_or(0)
}

fn get_str<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn default_str<'a>(value: &'a Value, key: &str, fallback: &'a str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or(fallback)
}

fn is_archived(issue: &Value) -> bool {
    issue
        .get("archived_at")
        .is_some_and(|value| !value.is_null())
}

fn card_line(issue: &Value) -> String {
    let prefix = issue
        .get("project")
        .and_then(|project| project.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(|name| format!("[{name}] "))
        .unwrap_or_default();
    format!(
        "#{:<4} {:<18} {:<7} {prefix}{}",
        number_of(issue),
        status_label(get_str(issue, "status")),
        default_str(issue, "priority", "none"),
        get_str(issue, "title")
    )
}

fn print_issue(out: &mut Out, issue: &Value, comments: Option<&Value>) {
    out.line(&format!(
        "#{}  {}",
        number_of(issue),
        get_str(issue, "title")
    ));
    out.line(&format!(
        "状态: {}    优先级: {}    到期: {}",
        status_label(get_str(issue, "status")),
        default_str(issue, "priority", "none"),
        issue
            .get("due_date")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or("-")
    ));
    if let Some(project) = issue.get("project") {
        let name = get_str(project, "name");
        if !name.is_empty() {
            out.line(&format!("项目: {name}"));
        }
    }
    out.line(&format!(
        "ID: {}    revision: {}",
        get_str(issue, "id"),
        issue.get("revision").and_then(Value::as_i64).unwrap_or(0)
    ));
    let labels = issue
        .get("labels")
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| label.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|labels| !labels.is_empty())
        .unwrap_or_else(|| "-".to_string());
    out.line(&format!("标签: {labels}"));
    if let Some(parent) = issue
        .get("parent")
        .filter(|parent| parent.get("number").is_some())
    {
        out.line(&format!(
            "父任务: #{} {}",
            number_of(parent),
            get_str(parent, "title")
        ));
    }
    if let Some(progress) = issue.get("subtask_progress") {
        let total = progress.get("total").and_then(Value::as_u64).unwrap_or(0);
        if total > 0 {
            let completed = progress
                .get("completed")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            out.line(&format!("子任务: {completed}/{total} 完成"));
        }
    }
    if let Some(archived) = issue.get("archived_at").and_then(Value::as_str) {
        out.line(&format!("⚠ 已归档: {archived}（归档卡片无法移动）"));
    }
    out.line("\n--- 描述 ---");
    let description = issue
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end();
    out.line(if description.is_empty() {
        "(空)"
    } else {
        description
    });
    if let Some(comments) = comments {
        let total = comments.get("total").and_then(Value::as_u64).unwrap_or(0);
        out.line(&format!("\n--- 评论（{total}）---"));
        if let Some(items) = comments.get("items").and_then(Value::as_array) {
            for comment in items {
                out.line(&format!(
                    "[{}] {}",
                    get_str(comment, "author_type"),
                    get_str(comment, "created_at")
                ));
                out.line(get_str(comment, "body").trim_end());
                out.line("");
            }
        }
    }
}

// --------------------------------------------------------------- commands

fn cmd_http(out: &mut Out, method: &str, path: &str, body_spec: Option<&str>) -> CliResult<()> {
    let config = config()?;
    require_token(config)?;
    let body = read_body_arg(body_spec)?;
    guard_archive(method, path, body.as_deref())?;
    let (_, text) = api_text(method, path, body.as_deref(), HTTP_TIMEOUT)?;
    if !text.is_empty() {
        out.write(&text);
        if !text.ends_with('\n') {
            out.write("\n");
        }
    }
    Ok(())
}

fn cmd_health(out: &mut Out) -> CliResult<()> {
    let config = config()?;
    let health = public_get("/api/health", Duration::from_secs(5)).ok_or_else(|| {
        CliError::unreachable(format!("无法连接 {}。服务器启动了吗？", config.base))
    })?;
    out.line(&serde_json::to_string(&health).unwrap_or_default());
    Ok(())
}

fn cmd_config(out: &mut Out) -> CliResult<()> {
    let config = config()?;
    let token = match config.token.as_deref() {
        Some(token) if !token.is_empty() => {
            format!("{}...", token.chars().take(4).collect::<String>())
        }
        _ => "(missing)".to_string(),
    };
    out.line(&format!("base_url={}", config.base));
    out.line(&format!("tenant_id={}", config.tenant));
    out.line(&format!("token={token}"));
    Ok(())
}

fn cmd_stream() -> CliResult<()> {
    let config = config()?;
    let token = config.token.as_deref().ok_or_else(missing_token_error)?;
    let mut request = request_builder("GET", &format!("{}/api/events/stream", config.base), None)?;
    request = request
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Tenant-ID", config.tenant.as_str())
        .header("Accept", "text/event-stream");
    let response = request
        .send()
        .map_err(|error| transport_error(error, &config.base))?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let bytes = response
            .bytes()
            .map_err(|error| CliError::unreachable(format!("读取响应失败：{error}")))?;
        return Err(http_error(status, &String::from_utf8_lossy(&bytes)));
    }

    let mut reader = BufReader::new(response);
    let stdout = io::stdout();
    let mut stdout = stdout.lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| CliError::unreachable(format!("事件流中断：{error}")))?;
        if read == 0 {
            break;
        }
        stdout
            .write_all(&line)
            .map_err(|error| CliError::unreachable(format!("写入失败：{error}")))?;
        let _ = stdout.flush();
    }
    Ok(())
}

fn cmd_doctor(out: &mut Out) -> CliResult<()> {
    let config = config()?;
    out.line(&format!("base_url:  {}", config.base));
    out.line(&format!("tenant_id: {}", config.tenant));
    let token = match config.token.as_deref() {
        Some(token) if !token.is_empty() => {
            format!("{}…", token.chars().take(4).collect::<String>())
        }
        _ => "(缺失)".to_string(),
    };
    out.line(&format!("token:     {token}"));
    let health = public_get("/api/health", Duration::from_secs(5));
    out.line(&format!(
        "health:    {}",
        health
            .as_ref()
            .and_then(|health| health.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("unreachable")
    ));
    if config.token.is_none() {
        out.line(
            "\n没有 token：启动独立服务器后会生成 api-token，或设置 LIGHTHOUSE_TASK_BOARD_API_TOKEN。",
        );
        return Ok(());
    }
    match api("GET", "/api/meta", None, HTTP_TIMEOUT) {
        Ok(meta) => {
            out.line("状态列:");
            if let Some(statuses) = meta.get("statuses").and_then(Value::as_array) {
                for status in statuses {
                    out.line(&format!(
                        "  {:<12} {}",
                        get_str(status, "key"),
                        get_str(status, "name")
                    ));
                }
            }
            let priorities = meta
                .get("priorities")
                .and_then(Value::as_array)
                .map(|priorities| {
                    priorities
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            out.line(&format!("优先级: {priorities}"));
        }
        Err(error) => eprintln!("tb: {}", error.message),
    }
    Ok(())
}

fn cmd_ls(
    out: &mut Out,
    status: Option<&str>,
    all: bool,
    project: Option<&str>,
    limit: i64,
    json_output: bool,
) -> CliResult<()> {
    let config = config()?;
    require_token(config)?;

    let mut params = vec![("limit", limit.to_string()), ("sort", "board".to_string())];
    if all {
        params.push(("include_archived", "true".to_string()));
    }
    if let Some(status) = status
        && status != "all"
        && status != "*"
    {
        params.push(("status", resolve_status(status)?));
    }
    if let Some(project) = project {
        params.push(("project_id", resolve_project(project)?));
    }
    let page = api(
        "GET",
        &format!("/api/issues?{}", query_string(&params)),
        None,
        HTTP_TIMEOUT,
    )?;
    if json_output {
        dump(out, &page);
        return Ok(());
    }
    let items = page.get("items").and_then(Value::as_array);
    match items {
        Some(items) if !items.is_empty() => {
            for issue in items {
                out.line(&card_line(issue));
            }
            let total = page
                .get("total")
                .and_then(Value::as_u64)
                .unwrap_or(items.len() as u64);
            out.line(&format!("\n共 {total} 张"));
        }
        _ => out.line("（没有匹配的卡片）"),
    }
    Ok(())
}

fn cmd_show(out: &mut Out, reference: &str, comments: bool, json_output: bool) -> CliResult<()> {
    let config = config()?;
    require_token(config)?;
    let mut card = resolve_card(reference)?;
    let issue = card.load()?.clone();
    let comments = if comments {
        Some(api(
            "GET",
            &format!("/api/issues/{}/comments", card.id),
            None,
            HTTP_TIMEOUT,
        )?)
    } else {
        None
    };
    if json_output {
        let payload = match comments {
            Some(comments) => json!({ "issue": issue, "comments": comments }),
            None => json!({ "issue": issue }),
        };
        dump(out, &payload);
        return Ok(());
    }
    print_issue(out, &issue, comments.as_ref());
    Ok(())
}

fn cmd_add(out: &mut Out, args: AddArgs) -> CliResult<()> {
    let config = config()?;
    require_token(config)?;

    let description = read_text(args.desc_file.as_deref())?;
    if description.trim().is_empty() {
        return Err(CliError::usage("卡片描述不能为空：验收标准写在这里。"));
    }
    enforce_description(&description, args.allow_missing_acceptance)?;
    let title = args.title.trim().to_string();
    if !args.allow_duplicate {
        let page = api(
            "GET",
            &format!(
                "/api/issues?{}",
                query_string(&[("q", title.clone()), ("limit", "50".to_string())])
            ),
            None,
            HTTP_TIMEOUT,
        )?;
        if let Some(existing) = page
            .get("items")
            .and_then(Value::as_array)
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| get_str(item, "title").trim() == title && !is_archived(item))
            })
        {
            return Err(CliError::rejected(format!(
                "已有同标题卡片 #{}（{}）：{}。加 --allow-duplicate 可强制新建。",
                number_of(existing),
                status_label(get_str(existing, "status")),
                get_str(existing, "title")
            )));
        }
    }

    let mut body = Map::new();
    body.insert("title".to_string(), Value::String(title));
    body.insert("description".to_string(), Value::String(description));
    body.insert(
        "status".to_string(),
        Value::String(resolve_status(&args.status)?),
    );
    body.insert("priority".to_string(), Value::String(args.priority.clone()));
    if let Some(due_date) = args.due_date {
        body.insert("due_date".to_string(), Value::String(due_date));
    }
    if !args.label.is_empty() {
        let mut ids = Vec::with_capacity(args.label.len());
        for label in &args.label {
            ids.push(Value::String(resolve_label(label)?));
        }
        body.insert("label_ids".to_string(), Value::Array(ids));
    }
    if let Some(parent) = args.parent {
        body.insert(
            "parent_id".to_string(),
            Value::String(resolve_card(&parent)?.id),
        );
    }
    if let Some(project) = args.project {
        body.insert(
            "project_id".to_string(),
            Value::String(resolve_project(&project)?),
        );
    }

    let issue = api(
        "POST",
        "/api/issues",
        Some(&Value::Object(body)),
        HTTP_TIMEOUT,
    )?;
    if args.json {
        dump(out, &issue);
        return Ok(());
    }
    out.line(&format!(
        "已创建 #{}  {}",
        number_of(&issue),
        status_label(get_str(&issue, "status"))
    ));
    out.line(&format!("id: {}", get_str(&issue, "id")));
    out.line(get_str(&issue, "title"));
    Ok(())
}

fn cmd_move(out: &mut Out, reference: &str, status: &str) -> CliResult<()> {
    let config = config()?;
    require_token(config)?;

    let key = resolve_status(status)?;
    let card = resolve_card(reference)?;
    let body = json!({
        "issue_ids": [card.id.clone()],
        "patch": { "status": key },
    });
    let result = api("POST", "/api/issues/batch", Some(&body), HTTP_TIMEOUT)?;
    let item = result
        .get("results")
        .and_then(Value::as_array)
        .and_then(|results| results.first())
        .cloned()
        .unwrap_or(Value::Null);
    if item.get("outcome").and_then(Value::as_str) == Some("skipped") {
        let code = item
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        return Err(CliError::rejected(format!("移动失败：{code}")));
    }

    let issue = match item.get("issue") {
        Some(issue) if issue.is_object() => issue.clone(),
        _ => api(
            "GET",
            &format!("/api/issues/{}", card.id),
            None,
            HTTP_TIMEOUT,
        )?,
    };
    let suffix = if item.get("outcome").and_then(Value::as_str) == Some("unchanged") {
        "（本来就在这一列）"
    } else {
        "（移到列首）"
    };
    out.line(&format!(
        "#{} → {} {}",
        number_of(&issue),
        status_label(get_str(&issue, "status")),
        suffix
    ));
    out.line(get_str(&issue, "title"));
    Ok(())
}

fn cmd_comment(
    out: &mut Out,
    reference: &str,
    body: Option<&str>,
    file: Option<&str>,
) -> CliResult<()> {
    let config = config()?;
    require_token(config)?;

    let body = match file {
        Some(file) => read_text(Some(file))?,
        None => body.unwrap_or_default().to_string(),
    };
    if body.trim().is_empty() {
        return Err(CliError::usage("评论内容不能为空。"));
    }
    let card = resolve_card(reference)?;
    let comment = api(
        "POST",
        &format!("/api/issues/{}/comments", card.id),
        Some(&json!({ "body": body })),
        HTTP_TIMEOUT,
    )?;
    out.line(&format!("已评论 {}", get_str(&comment, "id")));
    out.line(get_str(&comment, "body").trim_end());
    Ok(())
}

fn cmd_edit(out: &mut Out, args: EditArgs) -> CliResult<()> {
    let config = config()?;
    require_token(config)?;

    let mut patch = Map::new();
    if let Some(title) = args.title {
        patch.insert("title".to_string(), Value::String(title.trim().to_string()));
    }
    if let Some(desc_file) = args.desc_file {
        let description = read_text(Some(&desc_file))?;
        enforce_description(&description, args.allow_missing_acceptance)?;
        patch.insert("description".to_string(), Value::String(description));
    }
    if let Some(priority) = args.priority {
        patch.insert("priority".to_string(), Value::String(priority));
    }
    if patch.is_empty() {
        return Err(CliError::usage(
            "没有要修改的字段（--title / --desc-file / --priority）。",
        ));
    }

    let mut card = resolve_card(&args.card)?;
    let current = card.load()?.clone();
    if let Some(revision) = current.get("revision") {
        patch.insert("expected_revision".to_string(), revision.clone());
    }
    let issue = api(
        "PATCH",
        &format!("/api/issues/{}", card.id),
        Some(&Value::Object(patch)),
        HTTP_TIMEOUT,
    )?;
    if args.json {
        dump(out, &issue);
        return Ok(());
    }
    out.line(&format!(
        "已更新 #{}  revision {}",
        number_of(&issue),
        issue.get("revision").and_then(Value::as_i64).unwrap_or(0)
    ));
    out.line(get_str(&issue, "title"));
    Ok(())
}

fn cmd_find(
    out: &mut Out,
    query: &str,
    limit: i64,
    full: bool,
    fts: bool,
    json_output: bool,
) -> CliResult<()> {
    let config = config()?;
    require_token(config)?;

    if fts {
        // FTS5's default tokenizer treats a run of CJK characters as one token,
        // so Chinese keywords often miss. Use --fts for English terms and for
        // ranked <mark> snippets.
        let page = api(
            "GET",
            &format!(
                "/api/search?{}",
                query_string(&[("q", query.to_string()), ("limit", limit.to_string())])
            ),
            None,
            HTTP_TIMEOUT,
        )?;
        if json_output {
            dump(out, &page);
            return Ok(());
        }
        let items = page.get("items").and_then(Value::as_array);
        match items {
            Some(items) if !items.is_empty() => {
                let mark_regex = Regex::new(r"</?mark>").expect("valid mark regex");
                for (index, item) in items.iter().enumerate() {
                    let issue = item.get("issue").unwrap_or(&Value::Null);
                    if full {
                        if index > 0 {
                            out.line("");
                        }
                        print_issue(out, issue, None);
                    } else {
                        out.line(&card_line(issue));
                        let snippet = item.get("snippet").and_then(Value::as_str).unwrap_or("");
                        out.line(&format!("     {}", mark_regex.replace_all(snippet, "")));
                    }
                }
                if full {
                    out.line(&format!("\n共 {} 张", items.len()));
                }
            }
            _ => out.line("（没有匹配的卡片）"),
        }
        return Ok(());
    }

    // Substring search over title + description; reliable for Chinese.
    let page = api(
        "GET",
        &format!(
            "/api/issues?{}",
            query_string(&[
                ("q", query.to_string()),
                ("limit", limit.to_string()),
                ("sort", "board".to_string()),
            ])
        ),
        None,
        HTTP_TIMEOUT,
    )?;
    if json_output {
        dump(out, &page);
        return Ok(());
    }
    let items = page.get("items").and_then(Value::as_array);
    match items {
        Some(items) if !items.is_empty() => {
            for (index, issue) in items.iter().enumerate() {
                if full {
                    if index > 0 {
                        out.line("");
                    }
                    print_issue(out, issue, None);
                } else {
                    out.line(&card_line(issue));
                }
            }
            let total = page
                .get("total")
                .and_then(Value::as_u64)
                .unwrap_or(items.len() as u64);
            out.line(&format!("\n共 {total} 张"));
        }
        _ => out.line("（没有匹配的卡片；英文关键词可加 --fts 试全文检索）"),
    }
    Ok(())
}

// ------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_title_fragments() {
        assert_eq!(normalize_title("Fix: Login 失败!"), "fixlogin失败");
        assert_eq!(normalize_title("Ｆｉｘ： Login!"), "fixlogin");
        assert_eq!(normalize_title("Fix_Login"), "fixlogin");
    }

    #[test]
    fn scores_exact_prefix_substring_and_word_matches() {
        assert_eq!(title_score("登录失败", "登录失败"), 1000.0);
        assert_eq!(title_score("登录失败后保留原页面", "登录失败"), 900.0);

        let substring = title_score("修复：登录失败", "登录失败");
        assert!((substring - 799.8).abs() < 0.001);

        assert_eq!(title_score("保留原页面 登录失败", "登录失败 保留"), 700.0);
        assert_eq!(title_score("登录失败", "导出"), 0.0);
    }

    #[test]
    fn ranks_by_score_then_number() {
        let issues = vec![
            json!({"id": "a", "number": 2, "title": "修复登录失败"}),
            json!({"id": "b", "number": 1, "title": "登录失败"}),
            json!({"id": "c", "number": 5, "title": "登录失败后重试"}),
            json!({"id": "c", "number": 5, "title": "登录失败后重试"}),
        ];
        let ranked = rank_title_matches(&issues, "登录失败");
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].index, 1);
        assert_eq!(ranked[1].index, 2);
        assert_eq!(ranked[2].index, 0);
    }

    #[test]
    fn resolves_status_aliases() {
        assert_eq!(resolve_status("执行中").unwrap(), "in_progress");
        assert_eq!(resolve_status("IN_PROGRESS").unwrap(), "in_progress");
        assert_eq!(resolve_status("测试中").unwrap(), "in_review");
        assert!(resolve_status("不存在").is_err());
    }

    #[test]
    fn requires_every_description_section_and_checkbox() {
        assert!(description_problems(TEMPLATE).is_empty());

        let missing_baseline = TEMPLATE.replace("## 基线", "## 现状");
        let problems = description_problems(&missing_baseline);
        assert!(problems.iter().any(|problem| problem.contains("基线")));

        let missing_checkbox = TEMPLATE.replace("- [ ]", "-");
        let problems = description_problems(&missing_checkbox);
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("可勾选条目"))
        );
    }

    #[test]
    fn detects_nested_archive_markers() {
        assert!(has_archive_marker(&json!({"archive": true})));
        assert!(has_archive_marker(
            &json!({"patch": {"archived_at": "2026-01-01"}})
        ));
        assert!(!has_archive_marker(&json!({"archive": false})));
        assert!(!has_archive_marker(&json!({"archived_at": null})));
        assert!(!has_archive_marker(&json!({"title": "归档说明"})));
    }

    #[test]
    fn normalizes_api_paths() {
        assert_eq!(normalize_path("issues"), "/api/issues");
        assert_eq!(normalize_path("/issues"), "/api/issues");
        assert_eq!(normalize_path("/api/issues"), "/api/issues");
        assert_eq!(normalize_path("/api/issues?x=1"), "/api/issues?x=1");
    }
}
