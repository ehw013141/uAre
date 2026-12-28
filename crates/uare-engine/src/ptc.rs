//! PTC（Programmatic Tool Calling）：内嵌只读 JS 沙箱。
//!
//! 模型提交一段 JS 代码，在一次性隔离 VM 里同步调用 6 个只读原语
//! （`uare.list_dir / read_file / search_text / recall / read_skill / fetch_url`），
//! 本地算好精炼结果后一次返回。沙箱不暴露任何写文件、删文件、执行命令或环境变量能力，
//! 也不会向 `ToolSession` 的防覆写哈希表写入记录。

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::{
    function::Rest, Context, Ctx, Exception, Function, Object, Runtime, Value as JsValue,
};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use uare_storage::notes;
use uare_storage::policy::is_protected_data_path;
use uare_storage::skills;
use uare_storage::workspace::display_path;

use crate::tools::{self, ToolSession};
use crate::web;

pub const PTC_PURE_TIMEOUT_SECS: u64 = 10;
pub const PTC_NET_TIMEOUT_SECS: u64 = 30;
pub const PTC_MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
pub const PTC_MAX_CALLS: usize = 60;
pub const PTC_MAX_FETCH_CALLS: usize = 5;
pub const PTC_MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;
pub const PTC_MAX_OUTPUT_CHARS: usize = 8_000;
pub const PTC_MAX_CODE_CHARS: usize = 24_000;

const CANCEL_TEXT: &str = "已停止运行脚本。";
const TIMEOUT_TEXT: &str = "脚本运行超时（已中断），请缩小处理范围或拆小步骤。";
const PROTECTED_TEXT: &str =
    "这个位置是 uAre 的核心数据文件，受保护，不能直接读取；记忆请用 recall，技能请用 read_skill。";
const LOG_BUFFER_LIMIT: usize = PTC_MAX_OUTPUT_CHARS * 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallKind {
    ListDir,
    ReadFile,
    SearchText,
    Recall,
    ReadSkill,
    FetchUrl,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PtcStats {
    pub list_dir: usize,
    pub read_file: usize,
    pub search_text: usize,
    pub recall: usize,
    pub read_skill: usize,
    pub fetch_url: usize,
    pub total: usize,
}

impl PtcStats {
    fn note(&mut self, kind: CallKind) {
        self.total += 1;
        match kind {
            CallKind::ListDir => self.list_dir += 1,
            CallKind::ReadFile => self.read_file += 1,
            CallKind::SearchText => self.search_text += 1,
            CallKind::Recall => self.recall += 1,
            CallKind::ReadSkill => self.read_skill += 1,
            CallKind::FetchUrl => self.fetch_url += 1,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PtcOutcome {
    pub output: String,
    pub stats: PtcStats,
    pub summary: String,
}

impl PtcOutcome {
    pub fn summarize(stats: &PtcStats) -> String {
        let mut parts: Vec<String> = Vec::new();
        if stats.read_file > 0 {
            parts.push(format!("读取 {} 个文件", stats.read_file));
        }
        if stats.list_dir > 0 {
            parts.push(format!("查看 {} 个文件夹", stats.list_dir));
        }
        if stats.search_text > 0 {
            parts.push(format!("搜索 {} 次", stats.search_text));
        }
        if stats.recall > 0 {
            parts.push(format!("翻笔记本 {} 次", stats.recall));
        }
        if stats.read_skill > 0 {
            parts.push(format!("查阅 {} 个技能", stats.read_skill));
        }
        if stats.fetch_url > 0 {
            parts.push(format!("查看 {} 个网页", stats.fetch_url));
        }
        if parts.is_empty() {
            "已完成本地计算".to_string()
        } else {
            format!("已批量整理：{}", parts.join("、"))
        }
    }
}

type Shared = Rc<RefCell<PtcInner>>;

struct PtcInner {
    cancel: CancellationToken,
    deadline: Instant,
    net_deadline: Instant,
    total_bytes: usize,
    stats: PtcStats,
    logs: Vec<String>,
    logs_chars: usize,
    fatal: Option<String>,
}

impl PtcInner {
    fn fail(&mut self, msg: &str) -> String {
        self.fatal = Some(msg.to_string());
        msg.to_string()
    }

    fn begin_call(&mut self, kind: CallKind) -> Result<(), String> {
        if let Some(msg) = &self.fatal {
            return Err(msg.clone());
        }
        if self.cancel.is_cancelled() {
            return Err(self.fail(CANCEL_TEXT));
        }
        if kind == CallKind::FetchUrl && self.net_deadline > self.deadline {
            self.deadline = self.net_deadline;
        }
        if Instant::now() >= self.deadline {
            return Err(self.fail(TIMEOUT_TEXT));
        }
        if self.stats.total >= PTC_MAX_CALLS {
            let msg = format!("单次脚本最多调用 {PTC_MAX_CALLS} 次 uare 工具，请缩小处理范围。");
            return Err(self.fail(&msg));
        }
        if kind == CallKind::FetchUrl && self.stats.fetch_url >= PTC_MAX_FETCH_CALLS {
            let msg =
                format!("单次脚本最多调用 {PTC_MAX_FETCH_CALLS} 次 fetch_url，请缩小处理范围。");
            return Err(self.fail(&msg));
        }
        self.stats.note(kind);
        Ok(())
    }

    fn charge_bytes(&mut self, n: usize) -> Result<(), String> {
        if self.total_bytes.saturating_add(n) > PTC_MAX_TOTAL_BYTES {
            let msg = format!(
                "单次脚本累计读取内容超过 {} MB 上限，请缩小处理范围。",
                PTC_MAX_TOTAL_BYTES / (1024 * 1024)
            );
            return Err(self.fail(&msg));
        }
        self.total_bytes += n;
        Ok(())
    }

    fn push_log(&mut self, line: String) {
        if self.logs_chars >= LOG_BUFFER_LIMIT {
            return;
        }
        let mut line = line;
        if self.logs_chars + line.chars().count() > LOG_BUFFER_LIMIT {
            let room = LOG_BUFFER_LIMIT.saturating_sub(self.logs_chars);
            line = line.chars().take(room).collect();
        }
        self.logs_chars += line.chars().count();
        self.logs.push(line);
    }
}

/// 在 tokio 上下文里调用：把同步 JS VM 放进阻塞线程池，结束后立刻销毁。
pub async fn execute_script(session: ToolSession, code: String) -> Result<PtcOutcome, String> {
    execute_script_with_timeouts(
        session,
        code,
        Duration::from_secs(PTC_PURE_TIMEOUT_SECS),
        Duration::from_secs(PTC_NET_TIMEOUT_SECS),
    )
    .await
}

/// 仅供测试覆写超时参数（例如 300ms 验证死循环中断）。
pub(crate) async fn execute_script_with_timeouts(
    session: ToolSession,
    code: String,
    pure_timeout: Duration,
    net_timeout: Duration,
) -> Result<PtcOutcome, String> {
    if code.trim().is_empty() {
        return Err("脚本内容不能为空。".to_string());
    }
    if code.chars().count() > PTC_MAX_CODE_CHARS {
        return Err(format!(
            "脚本太长了（上限 {PTC_MAX_CODE_CHARS} 字符），请精简后再提交。"
        ));
    }
    let handle = tokio::runtime::Handle::current();
    let cancel = session.ptc_cancel();
    let task = tokio::task::spawn_blocking(move || {
        run_vm(session, code, handle, cancel, pure_timeout, net_timeout)
    });
    match task.await {
        Ok(result) => result,
        Err(_) => Err("脚本执行被中断了，请稍后再试。".to_string()),
    }
}

fn run_vm(
    session: ToolSession,
    code: String,
    handle: tokio::runtime::Handle,
    cancel: CancellationToken,
    pure_timeout: Duration,
    net_timeout: Duration,
) -> Result<PtcOutcome, String> {
    let runtime = Runtime::new().map_err(|err| format!("沙箱初始化失败：{err}"))?;
    runtime.set_memory_limit(PTC_MEMORY_LIMIT_BYTES);
    runtime.set_max_stack_size(512 * 1024);
    let start = Instant::now();
    let shared: Shared = Rc::new(RefCell::new(PtcInner {
        cancel,
        deadline: start + pure_timeout,
        net_deadline: start + net_timeout,
        total_bytes: 0,
        stats: PtcStats::default(),
        logs: Vec::new(),
        logs_chars: 0,
        fatal: None,
    }));
    {
        let shared = shared.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || interrupt_check(&shared))));
    }
    let ctx = Context::full(&runtime).map_err(|err| format!("沙箱初始化失败：{err}"))?;
    let wrapped = format!("(function(){{\n{code}\n}})()");
    let eval_out = ctx.with(|ctx| -> Result<Option<String>, String> {
        // 初始化阶段（如 Object.freeze 的 eval）同样可能命中取消/超时中断：
        // 统一经 extract_error 让 fatal 文案（取消/超时）优先于裸 QuickJS 异常文本。
        install_globals(&ctx, &shared, &session, &handle)
            .map_err(|err| extract_error(&ctx, &shared, &err))?;
        match ctx.eval::<JsValue, _>(wrapped) {
            Ok(value) => {
                if let Some(msg) = shared.borrow().fatal.clone() {
                    return Err(msg);
                }
                render_result(&ctx, &value)
            }
            Err(err) => Err(extract_error(&ctx, &shared, &err)),
        }
    });
    drop(ctx);
    drop(runtime);

    let (logs, stats) = {
        let inner = shared.borrow();
        (inner.logs.join("\n"), inner.stats.clone())
    };
    let result_text = eval_out?;
    let mut parts: Vec<String> = Vec::new();
    if !logs.is_empty() {
        parts.push(logs);
    }
    if let Some(text) = result_text.filter(|text| !text.is_empty()) {
        parts.push(text);
    }
    let mut output = if parts.is_empty() {
        "（脚本已运行完成，没有返回内容）".to_string()
    } else {
        parts.join("\n")
    };
    if output.chars().count() > PTC_MAX_OUTPUT_CHARS {
        output = output.chars().take(PTC_MAX_OUTPUT_CHARS).collect();
        output.push_str("\n（输出过长，已截断）");
    }
    let summary = PtcOutcome::summarize(&stats);
    Ok(PtcOutcome {
        output,
        stats,
        summary,
    })
}

fn interrupt_check(shared: &Shared) -> bool {
    let Ok(mut inner) = shared.try_borrow_mut() else {
        return false;
    };
    if inner.fatal.is_some() {
        return true;
    }
    if inner.cancel.is_cancelled() {
        inner.fatal = Some(CANCEL_TEXT.to_string());
        return true;
    }
    if Instant::now() >= inner.deadline {
        inner.fatal = Some(TIMEOUT_TEXT.to_string());
        return true;
    }
    false
}

fn install_globals<'js>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    session: &ToolSession,
    handle: &tokio::runtime::Handle,
) -> rquickjs::Result<()> {
    let uare = Object::new(ctx.clone())?;

    // uare.list_dir(path?, max_depth?)
    {
        let shared = shared.clone();
        let session = session.clone();
        let func = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> rquickjs::Result<JsValue<'js>> {
                call_result(&ctx, &args, |argv| {
                    {
                        let mut inner = shared.borrow_mut();
                        inner.begin_call(CallKind::ListDir)?;
                    }
                    let raw = argv
                        .first()
                        .and_then(|value| value.as_str())
                        .map(str::to_string);
                    let max_depth = argv
                        .get(1)
                        .and_then(|value| value.as_i64())
                        .unwrap_or(1)
                        .clamp(1, tools::MAX_LIST_DEPTH as i64)
                        as usize;
                    let path = resolve_ptc_path(&session, raw.as_deref())?;
                    if !path.is_dir() {
                        return Err("这个路径不是文件夹。".to_string());
                    }
                    let mut out: Vec<Value> = Vec::new();
                    collect_list(
                        &shared,
                        session.ptc_data_dir(),
                        &path,
                        1,
                        max_depth,
                        &mut out,
                    )?;
                    Ok(Value::Array(out))
                })
            },
        )?;
        uare.set("list_dir", func)?;
    }

    // uare.read_file(path, start_line?, end_line?)
    {
        let shared = shared.clone();
        let session = session.clone();
        let func = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> rquickjs::Result<JsValue<'js>> {
                call_result(&ctx, &args, |argv| {
                    {
                        let mut inner = shared.borrow_mut();
                        inner.begin_call(CallKind::ReadFile)?;
                    }
                    read_file_impl(&session, &shared, argv)
                })
            },
        )?;
        uare.set("read_file", func)?;
    }

    // uare.search_text(query, path?)
    {
        let shared = shared.clone();
        let session = session.clone();
        let func = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> rquickjs::Result<JsValue<'js>> {
                call_result(&ctx, &args, |argv| {
                    {
                        let mut inner = shared.borrow_mut();
                        inner.begin_call(CallKind::SearchText)?;
                    }
                    let query = argv
                        .first()
                        .and_then(|value| value.as_str())
                        .map(|text| text.trim().to_string())
                        .filter(|text| !text.is_empty())
                        .ok_or_else(|| "请提供要搜索的关键词。".to_string())?;
                    let raw = argv
                        .get(1)
                        .and_then(|value| value.as_str())
                        .map(str::to_string);
                    let path = resolve_ptc_path(&session, raw.as_deref())?;
                    if !path.is_dir() {
                        return Err("搜索路径不是文件夹。".to_string());
                    }
                    let mut hits: Vec<Value> = Vec::new();
                    collect_search(
                        &shared,
                        session.ptc_data_dir(),
                        &path,
                        &query.to_lowercase(),
                        &mut hits,
                    )?;
                    Ok(Value::Array(hits))
                })
            },
        )?;
        uare.set("search_text", func)?;
    }

    // uare.recall(query?, scope?, limit?)
    {
        let shared = shared.clone();
        let session = session.clone();
        let func = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> rquickjs::Result<JsValue<'js>> {
                call_result(&ctx, &args, |argv| {
                    {
                        let mut inner = shared.borrow_mut();
                        inner.begin_call(CallKind::Recall)?;
                    }
                    recall_impl(&session, argv)
                })
            },
        )?;
        uare.set("recall", func)?;
    }

    // uare.read_skill(name)
    {
        let shared = shared.clone();
        let session = session.clone();
        let func = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> rquickjs::Result<JsValue<'js>> {
                call_result(&ctx, &args, |argv| {
                    {
                        let mut inner = shared.borrow_mut();
                        inner.begin_call(CallKind::ReadSkill)?;
                    }
                    read_skill_impl(&session, &shared, argv)
                })
            },
        )?;
        uare.set("read_skill", func)?;
    }

    // uare.fetch_url(url)
    {
        let shared = shared.clone();
        let handle = handle.clone();
        let func = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> rquickjs::Result<JsValue<'js>> {
                call_result(&ctx, &args, |argv| fetch_url_impl(&shared, &handle, argv))
            },
        )?;
        uare.set("fetch_url", func)?;
    }

    // Object.freeze(uare)
    let freeze: Function = ctx.eval("Object.freeze")?;
    let frozen: Object = freeze.call((uare.clone(),))?;
    ctx.globals().set("uare", frozen)?;

    // console.log(...)
    let console = Object::new(ctx.clone())?;
    {
        let shared = shared.clone();
        let log_fn = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> rquickjs::Result<()> {
                let mut pieces: Vec<String> = Vec::new();
                for arg in args.iter() {
                    pieces.push(format_js_arg(&ctx, arg));
                }
                let line = pieces.join(" ");
                shared.borrow_mut().push_log(line);
                Ok(())
            },
        )?;
        console.set("log", log_fn)?;
    }
    ctx.globals().set("console", console)?;
    Ok(())
}

fn call_result<'js, F>(
    ctx: &Ctx<'js>,
    args: &Rest<JsValue<'js>>,
    f: F,
) -> rquickjs::Result<JsValue<'js>>
where
    F: FnOnce(&[Value]) -> Result<Value, String>,
{
    let argv = js_args(ctx, args).map_err(|msg| Exception::throw_message(ctx, &msg))?;
    let value = f(&argv).map_err(|msg| Exception::throw_message(ctx, &msg))?;
    ctx.json_parse(value.to_string())
        .map_err(|err| Exception::throw_message(ctx, &err.to_string()))
}

fn js_args<'js>(ctx: &Ctx<'js>, args: &Rest<JsValue<'js>>) -> Result<Vec<Value>, String> {
    args.iter().map(|value| js_to_json(ctx, value, 0)).collect()
}

fn js_to_json<'js>(ctx: &Ctx<'js>, value: &JsValue<'js>, depth: usize) -> Result<Value, String> {
    if depth > 8 {
        return Err("参数嵌套太深，请简化后再试。".to_string());
    }
    if value.is_undefined() || value.is_null() {
        return Ok(Value::Null);
    }
    if let Some(flag) = value.as_bool() {
        return Ok(Value::Bool(flag));
    }
    if let Some(int) = value.as_int() {
        return Ok(Value::from(int));
    }
    if let Some(float) = value.as_float() {
        if float.is_finite() {
            return Ok(Value::from(float));
        }
        return Ok(Value::Null);
    }
    if value.is_string() {
        let text: rquickjs::String = value.get().map_err(|err| err.to_string())?;
        return Ok(Value::String(
            text.to_string().map_err(|err| err.to_string())?,
        ));
    }
    if value.is_array() {
        let arr = value
            .as_array()
            .ok_or_else(|| "参数转换失败。".to_string())?;
        let mut out: Vec<Value> = Vec::new();
        for idx in 0..arr.len() {
            let item: JsValue = arr.get(idx).map_err(|err| err.to_string())?;
            out.push(js_to_json(ctx, &item, depth + 1)?);
        }
        return Ok(Value::Array(out));
    }
    if value.is_object() && !value.is_function() {
        let obj = value
            .as_object()
            .ok_or_else(|| "参数转换失败。".to_string())?;
        let mut map = serde_json::Map::new();
        for key in obj.keys::<String>() {
            let key = key.map_err(|err| err.to_string())?;
            let item: JsValue = obj.get(key.as_str()).map_err(|err| err.to_string())?;
            if item.is_undefined() || item.is_function() {
                continue;
            }
            map.insert(key, js_to_json(ctx, &item, depth + 1)?);
        }
        return Ok(Value::Object(map));
    }
    Ok(Value::Null)
}

fn format_js_arg<'js>(ctx: &Ctx<'js>, value: &JsValue<'js>) -> String {
    if value.is_undefined() {
        return "undefined".to_string();
    }
    if value.is_null() {
        return "null".to_string();
    }
    if value.is_string() {
        if let Some(text) = value.as_string() {
            return text.to_string().unwrap_or_default();
        }
    }
    if value.is_bool() || value.is_number() {
        if let Some(flag) = value.as_bool() {
            return flag.to_string();
        }
        if let Some(float) = value.as_float() {
            return float.to_string();
        }
    }
    match ctx.json_stringify(value.clone()) {
        Ok(Some(text)) => text.to_string().unwrap_or_default(),
        _ => String::new(),
    }
}

fn render_result<'js>(ctx: &Ctx<'js>, value: &JsValue<'js>) -> Result<Option<String>, String> {
    if value.is_undefined() {
        return Ok(None);
    }
    if value.is_string() {
        let text: rquickjs::String = value.get().map_err(|err| err.to_string())?;
        return Ok(Some(text.to_string().map_err(|err| err.to_string())?));
    }
    match ctx.json_stringify(value.clone()) {
        Ok(Some(text)) => Ok(Some(text.to_string().map_err(|err| err.to_string())?)),
        Ok(None) => Ok(None),
        Err(err) => Err(format!("结果序列化失败：{err}")),
    }
}

fn extract_error<'js>(ctx: &Ctx<'js>, shared: &Shared, err: &rquickjs::Error) -> String {
    if let Some(msg) = shared.borrow().fatal.clone() {
        return msg;
    }
    let mut detail = match err {
        rquickjs::Error::Exception => {
            let caught = ctx.catch();
            caught
                .as_exception()
                .and_then(|exc| exc.message())
                .unwrap_or_default()
        }
        other => other.to_string(),
    };
    if detail.contains("out of memory") {
        return "脚本内存占用超过 32 MB 上限，请缩小处理范围。".to_string();
    }
    detail = detail.trim().to_string();
    if detail.is_empty() {
        format!("脚本运行出错：{err}")
    } else {
        format!("脚本运行出错：{detail}")
    }
}

fn resolve_ptc_path(session: &ToolSession, raw: Option<&str>) -> Result<PathBuf, String> {
    session.ptc_resolve_path(raw).map_err(|err| {
        if err == PROTECTED_MARKER {
            PROTECTED_TEXT.to_string()
        } else {
            err
        }
    })
}

const PROTECTED_MARKER: &str = "__PTC_PROTECTED_DATA_PATH__";

/// 扫描中每处理一个目录项前：检查取消与超时，命中即整段中断。
fn scan_interrupted(shared: &Shared) -> Result<(), String> {
    let mut inner = shared.borrow_mut();
    if inner.cancel.is_cancelled() {
        return Err(inner.fail(CANCEL_TEXT));
    }
    if Instant::now() >= inner.deadline {
        return Err(inner.fail(TIMEOUT_TEXT));
    }
    Ok(())
}

/// 核心数据防穿透：直接路径或 realpath（符号链接/父目录别名）任一命中受保护子树即跳过。
fn is_protected_entry(data_dir: &Path, path: &Path) -> bool {
    is_protected_data_path(data_dir, path)
        || fs::canonicalize(path).is_ok_and(|real| is_protected_data_path(data_dir, &real))
}

fn collect_list(
    shared: &Shared,
    data_dir: &Path,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<Value>,
) -> Result<(), String> {
    if out.len() >= tools::MAX_LIST_ENTRIES {
        return Ok(());
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    let mut items: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    items.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    for path in items {
        scan_interrupted(shared)?;
        if out.len() >= tools::MAX_LIST_ENTRIES {
            return Ok(());
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        if tools::ignored_name(&name) {
            continue;
        }
        if is_protected_entry(data_dir, &path) {
            continue;
        }
        let is_dir = path.is_dir();
        let size = if is_dir {
            0
        } else {
            fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0)
        };
        out.push(json!({
            "name": name,
            "path": display_path(&path),
            "is_dir": is_dir,
            "size": size,
        }));
        if is_dir && depth < max_depth {
            collect_list(shared, data_dir, &path, depth + 1, max_depth, out)?;
        }
    }
    Ok(())
}

fn read_file_impl(session: &ToolSession, shared: &Shared, argv: &[Value]) -> Result<Value, String> {
    let raw = argv
        .first()
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let path = resolve_ptc_path(session, raw.as_deref())?;
    if !path.is_file() {
        return Err("找不到这个文件，或者它不是普通文件。".to_string());
    }
    let size = fs::metadata(&path)
        .map_err(|err| format!("读取文件失败：{err}"))?
        .len() as usize;
    {
        let mut inner = shared.borrow_mut();
        inner.charge_bytes(size)?;
    }
    let bytes = fs::read(&path).map_err(|err| format!("读取文件失败：{err}"))?;
    let text =
        String::from_utf8(bytes).map_err(|_| "这个文件不是文本，暂时没法读取。".to_string())?;
    let start = argv
        .get(1)
        .and_then(|value| value.as_i64())
        .filter(|line| *line >= 1);
    let end = argv
        .get(2)
        .and_then(|value| value.as_i64())
        .filter(|line| *line >= 1);
    if start.is_none() && end.is_none() {
        return Ok(Value::String(text));
    }
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let start_idx = start.unwrap_or(1).max(1) as usize - 1;
    let end_idx = end
        .map(|line| line.max(1) as usize)
        .unwrap_or(total)
        .min(total);
    if start_idx >= total || start_idx >= end_idx {
        return Ok(Value::String(String::new()));
    }
    Ok(Value::String(lines[start_idx..end_idx].join("\n")))
}

fn collect_search(
    shared: &Shared,
    data_dir: &Path,
    dir: &Path,
    query_lower: &str,
    hits: &mut Vec<Value>,
) -> Result<(), String> {
    if hits.len() >= tools::MAX_SEARCH_HITS {
        return Ok(());
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    let mut items: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    items.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    for path in items {
        scan_interrupted(shared)?;
        if hits.len() >= tools::MAX_SEARCH_HITS {
            return Ok(());
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        if tools::ignored_name(&name) {
            continue;
        }
        if is_protected_entry(data_dir, &path) {
            continue;
        }
        if path.is_dir() {
            collect_search(shared, data_dir, &path, query_lower, hits)?;
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.len() > tools::MAX_SEARCH_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.iter().take(8192).any(|byte| *byte == 0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let display = display_path(&path);
        for (idx, line) in text.lines().enumerate() {
            if !line.to_lowercase().contains(query_lower) {
                continue;
            }
            if hits.len() >= tools::MAX_SEARCH_HITS {
                return Ok(());
            }
            let trimmed: String = line.trim().chars().take(200).collect();
            hits.push(json!({
                "file": display,
                "line": idx + 1,
                "text": trimmed,
            }));
        }
    }
    Ok(())
}

fn ms_to_date(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d")
                .to_string()
        })
        .unwrap_or_default()
}

fn recall_impl(session: &ToolSession, argv: &[Value]) -> Result<Value, String> {
    let query = argv
        .first()
        .and_then(|value| value.as_str())
        .map(|text| text.trim().to_string())
        .unwrap_or_default();
    let scope = argv
        .get(1)
        .and_then(|value| value.as_str())
        .map(|text| text.trim().to_ascii_lowercase())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "all".to_string());
    if !matches!(
        scope.as_str(),
        "all" | "history" | "journal" | "lessons" | "ideas"
    ) {
        return Err("scope 只能是 all / history / journal / lessons / ideas。".to_string());
    }
    let limit = argv
        .get(2)
        .and_then(|value| value.as_i64())
        .unwrap_or(tools::RECALL_DEFAULT_LIMIT as i64)
        .clamp(1, tools::RECALL_MAX_LIMIT as i64) as usize;

    let notes_hits = if scope == "history" {
        Vec::new()
    } else {
        notes::search_notes(
            session.ptc_data_dir(),
            session.ptc_agent_id(),
            &scope,
            &query,
            limit,
        )
        .map_err(|err| err.to_string())?
    };
    let mut history_hits = Vec::new();
    if (scope == "all" || scope == "history") && !query.is_empty() {
        if let (Some(db), Some(conversation_id)) = session.ptc_memory_context() {
            history_hits = db
                .search_agent_history(session.ptc_agent_id(), &conversation_id, &query, limit)
                .map_err(|err| err.to_string())?;
        }
    }
    let notes_json: Vec<Value> = notes_hits
        .iter()
        .map(|hit| {
            json!({
                "kind": hit.kind,
                "date": hit.date,
                "text": hit.text,
            })
        })
        .collect();
    let history_json: Vec<Value> = history_hits
        .iter()
        .map(|hit| {
            json!({
                "conversation_title": hit.conversation_title,
                "date": ms_to_date(hit.created_at),
                "role": hit.role,
                "snippet": hit.snippet,
            })
        })
        .collect();
    Ok(json!({
        "notes": notes_json,
        "history": history_json,
    }))
}

fn read_skill_impl(
    session: &ToolSession,
    shared: &Shared,
    argv: &[Value],
) -> Result<Value, String> {
    let name = argv
        .first()
        .and_then(|value| value.as_str())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "请提供要查阅的技能名字。".to_string())?;
    if !session.ptc_allows_skill(&name) {
        return Err("这个技能还没有启用，不能在当前脚本里查阅。".to_string());
    }
    let full = skills::read_skill(session.ptc_data_dir(), &name).map_err(|err| err.to_string())?;
    {
        let mut inner = shared.borrow_mut();
        inner.charge_bytes(full.len())?;
    }
    let limit = skills::MAX_SKILL_READ_CHARS;
    let (text, truncated) = if full.chars().count() > limit {
        (full.chars().take(limit).collect::<String>(), true)
    } else {
        (full, false)
    };
    if truncated {
        Ok(Value::String(format!("{text}\n（内容过长，已截断）")))
    } else {
        Ok(Value::String(text))
    }
}

enum FetchError {
    Timeout { overall: bool },
    Failed(String),
}

fn fetch_url_impl(
    shared: &Shared,
    handle: &tokio::runtime::Handle,
    argv: &[Value],
) -> Result<Value, String> {
    let (remaining, cancel) = {
        let mut inner = shared.borrow_mut();
        inner.begin_call(CallKind::FetchUrl)?;
        let remaining = inner.deadline.saturating_duration_since(Instant::now());
        (remaining, inner.cancel.clone())
    };
    if remaining.is_zero() {
        let msg = shared.borrow_mut().fail(TIMEOUT_TEXT);
        return Err(msg);
    }
    let raw = argv
        .first()
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "请提供要查看的网页地址。".to_string())?;
    let url = web::validate_url(raw)?;
    let url = url.to_string();
    let net_cap = Duration::from_secs(web::FETCH_TIMEOUT_SECS);
    let cap = remaining.min(net_cap);
    let outcome: Result<web::FetchedPage, FetchError> = handle.block_on(async {
        match tokio::time::timeout(cap, web::fetch_url(&url, Some(&cancel))).await {
            Ok(Ok(page)) => Ok(page),
            Ok(Err(msg)) => Err(FetchError::Failed(msg)),
            Err(_) => Err(FetchError::Timeout {
                overall: remaining <= net_cap,
            }),
        }
    });
    let page = match outcome {
        Ok(page) => page,
        Err(FetchError::Timeout { overall: true }) => {
            let msg = shared.borrow_mut().fail(TIMEOUT_TEXT);
            return Err(msg);
        }
        Err(FetchError::Timeout { overall: false }) => {
            return Err("网页打开超时了，请稍后再试。".to_string());
        }
        Err(FetchError::Failed(msg)) => return Err(msg),
    };
    {
        let mut inner = shared.borrow_mut();
        inner.charge_bytes(page.text.len())?;
    }
    Ok(json!({
        "url": page.url,
        "host": page.host,
        "text": page.text,
        "truncated": page.truncated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use uare_storage::db::ChatDb;
    use uare_storage::policy::{AgentPolicy, PermissionScope};
    use uare_storage::workspace::workspace_dir;

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_data_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-ptc-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn session(data_dir: &Path, policy: AgentPolicy) -> ToolSession {
        uare_storage::workspace::ensure_workspace(data_dir, "xiaoman").unwrap();
        ToolSession::new(
            data_dir.to_path_buf(),
            "xiaoman",
            policy,
            Arc::new(tools::PathLocks::new()),
        )
    }

    fn write(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn run(session: &ToolSession, code: &str) -> Result<PtcOutcome, String> {
        block_on(execute_script(session.clone(), code.to_string()))
    }

    #[test]
    fn batches_multiple_files_and_reports_stats() {
        let data = temp_data_dir("batch");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "a.txt", "alpha 10\nbeta 20\n");
        write(&root, "b.txt", "alpha 30\ngamma 40\n");
        write(&root, "c.md", "alpha 50\n");
        let tool = session(&data, AgentPolicy::default());

        let code = r#"
            const names = ["a.txt", "b.txt", "c.md"];
            let total = 0;
            const counts = {};
            for (const name of names) {
                const text = uare.read_file(name);
                for (const line of text.split("\n")) {
                    const m = line.match(/^(\w+) (\d+)$/);
                    if (!m) continue;
                    total += Number(m[2]);
                    counts[m[1]] = (counts[m[1]] || 0) + 1;
                }
            }
            console.log("done");
            return { total, counts };
        "#;
        let outcome = run(&tool, code).unwrap();
        assert_eq!(outcome.stats.read_file, 3);
        assert_eq!(outcome.stats.total, 3);
        assert_eq!(outcome.summary, "已批量整理：读取 3 个文件");
        assert!(
            outcome.output.contains("\"total\":150"),
            "{}",
            outcome.output
        );
        assert!(outcome.output.contains("\"alpha\":3"), "{}", outcome.output);
        assert!(outcome.output.contains("done"));
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn pure_computation_reports_local_calc_summary() {
        let data = temp_data_dir("pure");
        let tool = session(&data, AgentPolicy::default());
        let outcome = run(
            &tool,
            "const xs = [1,2,3,4]; return xs.reduce((a,b)=>a+b,0);",
        )
        .unwrap();
        assert_eq!(outcome.stats.total, 0);
        assert_eq!(outcome.output, "10");
        assert_eq!(outcome.summary, "已完成本地计算");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn read_file_does_not_pollute_overwrite_hash_table() {
        let data = temp_data_dir("hash");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "note.txt", "原始内容");
        let tool = session(&data, AgentPolicy::default());
        let outcome = run(&tool, "return uare.read_file('note.txt');").unwrap();
        assert_eq!(outcome.output, "原始内容");
        let path = root.join("note.txt");
        assert!(tool.recorded_hash(&path).is_none());
        let plan = tool.plan(
            "write_file",
            &json!({"path": "note.txt", "content": "改写后的内容"}),
        );
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn workspace_mode_blocks_out_of_bounds_path() {
        let data = temp_data_dir("bounds");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "ok.txt", "inside");
        write(&data, "outside.txt", "outside");
        let tool = session(&data, AgentPolicy::default());
        let err = run(&tool, "return uare.read_file('../../outside.txt');").unwrap_err();
        assert!(err.contains("不在该伙伴的专属空间里"), "{err}");
        let ok = run(&tool, "return uare.read_file('ok.txt');").unwrap();
        assert_eq!(ok.output, "inside");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn global_mode_blocks_protected_core_data_files() {
        let data = temp_data_dir("protected");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "ok.txt", "inside");
        write(&data, "config.toml", "secret = true");
        write(&data, "agents/xiaoman/MEMORY.md", "核心记忆");
        let mut policy = AgentPolicy::default();
        policy.scope = PermissionScope::Global;
        let tool = session(&data, policy);
        let config_path = display_path(&data.join("config.toml"));
        let memory_path = display_path(&data.join("agents/xiaoman/MEMORY.md"));
        let err = run(&tool, &format!("return uare.read_file({config_path:?});")).unwrap_err();
        assert!(err.contains("核心数据文件"), "{err}");
        let err = run(&tool, &format!("return uare.read_file({memory_path:?});")).unwrap_err();
        assert!(err.contains("核心数据文件"), "{err}");
        let ok = run(&tool, "return uare.read_file('ok.txt');").unwrap();
        assert_eq!(ok.output, "inside");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn recursive_scan_cannot_pierce_protected_core_data() {
        // data_dir = outer/data_root；outer 在 data_dir 之外，Global 模式允许从 outer 发起，
        // 递归扫描绝不允许借父目录穿透进 data_root 的受保护子树。
        let outer = temp_data_dir("pierce");
        let data = outer.join("data_root");
        fs::create_dir_all(&data).unwrap();
        write(&outer, "public.txt", "普通关键词 tomato\n");
        write(&data, "config.toml", "PIERCED_CONFIG secret\n");
        write(&data, "agents/xiaoman/MEMORY.md", "PIERCED_MEMORY secret\n");
        write(&data, "notes/journal.md", "PIERCED_NOTES secret\n");
        let mut policy = AgentPolicy::default();
        policy.scope = PermissionScope::Global;
        let tool = session(&data, policy);
        let outer_arg = format!("{:?}", display_path(&outer));

        // list_dir(outer, 2)：不得列入或递归进入 data_root 内部任何受保护项。
        let outcome = run(&tool, &format!("return uare.list_dir({outer_arg}, 2);")).unwrap();
        assert!(
            !outcome.output.contains("config.toml")
                && !outcome.output.contains("MEMORY.md")
                && !outcome.output.contains("PIERCED")
                && !outcome.output.contains("data_root"),
            "{}",
            outcome.output
        );
        assert!(outcome.output.contains("public.txt"), "{}", outcome.output);

        // search_text(outer)：敏感标记命中 0 条核心数据。
        let outcome = run(
            &tool,
            &format!("return uare.search_text('PIERCED', {outer_arg});"),
        )
        .unwrap();
        assert!(!outcome.output.contains("PIERCED"), "{}", outcome.output);
        assert_eq!(outcome.output.trim(), "[]", "{}", outcome.output);

        // public.txt 里的普通关键词仍可正常命中。
        let outcome = run(
            &tool,
            &format!("return uare.search_text('tomato', {outer_arg});"),
        )
        .unwrap();
        assert!(outcome.output.contains("public.txt"), "{}", outcome.output);
        assert!(outcome.output.contains("tomato"), "{}", outcome.output);
        let _ = fs::remove_dir_all(&outer);
    }

    #[test]
    fn scan_responds_to_cancel_and_timeout_between_entries() {
        let data = temp_data_dir("scan-stop");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "a.txt", "hello\n");
        write(&root, "b.txt", "hello\n");
        let tool = session(&data, AgentPolicy::default());

        // 端到端：0 秒超时下调用 uare.search_text，立即返回超时文案。
        let started = Instant::now();
        let result = block_on(execute_script_with_timeouts(
            tool.clone(),
            "return uare.search_text('hello');".to_string(),
            Duration::ZERO,
            Duration::from_secs(30),
        ));
        let err = result.unwrap_err();
        assert_eq!(err, TIMEOUT_TEXT, "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));

        // 单元级：预取消 / 已到期，扫描在处理任何目录项前就整段中断。
        let make_shared = |cancel: CancellationToken, deadline: Instant| -> Shared {
            Rc::new(RefCell::new(PtcInner {
                cancel,
                deadline,
                net_deadline: deadline + Duration::from_secs(30),
                total_bytes: 0,
                stats: PtcStats::default(),
                logs: Vec::new(),
                logs_chars: 0,
                fatal: None,
            }))
        };
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let shared = make_shared(cancelled, Instant::now() + Duration::from_secs(30));
        let mut hits = Vec::new();
        let err = collect_search(&shared, &data, &root, "hello", &mut hits).unwrap_err();
        assert_eq!(err, CANCEL_TEXT);
        assert!(hits.is_empty());
        let mut out = Vec::new();
        let err = collect_list(&shared, &data, &root, 1, 2, &mut out).unwrap_err();
        assert_eq!(err, CANCEL_TEXT);
        assert!(out.is_empty());

        let shared = make_shared(CancellationToken::new(), Instant::now());
        let mut hits = Vec::new();
        let err = collect_search(&shared, &data, &root, "hello", &mut hits).unwrap_err();
        assert_eq!(err, TIMEOUT_TEXT);
        assert!(hits.is_empty());
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn read_skill_rejects_disabled_skill() {
        let data = temp_data_dir("skill");
        let tool = session(&data, AgentPolicy::default());
        let err = run(&tool, "return uare.read_skill('not-enabled');").unwrap_err();
        assert!(err.contains("还没有启用"), "{err}");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn fetch_url_blocks_private_host() {
        let data = temp_data_dir("fetch-local");
        let tool = session(&data, AgentPolicy::default());
        let err = run(&tool, "return uare.fetch_url('http://127.0.0.1:1');").unwrap_err();
        assert!(err.contains("本机或内网"), "{err}");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn call_quota_stops_runaway_loops() {
        let data = temp_data_dir("quota-calls");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "a.txt", "a");
        let tool = session(&data, AgentPolicy::default());
        let code = "for (let i = 0; i < 61; i++) { uare.list_dir('.'); } return 'ok';";
        let err = run(&tool, code).unwrap_err();
        assert!(err.contains("最多调用 60 次"), "{err}");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn fetch_quota_stops_sixth_fetch() {
        let data = temp_data_dir("quota-fetch");
        let tool = session(&data, AgentPolicy::default());
        let code = r#"
            for (let i = 0; i < 6; i++) {
                try { uare.fetch_url("http://127.0.0.1:1"); } catch (e) {}
            }
            return "ok";
        "#;
        let err = run(&tool, code).unwrap_err();
        assert!(err.contains("最多调用 5 次 fetch_url"), "{err}");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn total_byte_quota_blocks_runaway_reads() {
        let data = temp_data_dir("quota-bytes");
        let root = workspace_dir(&data, "xiaoman");
        let big = "a".repeat(1024 * 1024);
        write(&root, "big.txt", &big);
        let tool = session(&data, AgentPolicy::default());
        let code = "for (let i = 0; i < 5; i++) { uare.read_file('big.txt'); } return 'ok';";
        let err = run(&tool, code).unwrap_err();
        assert!(err.contains("4 MB 上限"), "{err}");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn oversized_output_is_truncated_with_marker() {
        let data = temp_data_dir("output");
        let tool = session(&data, AgentPolicy::default());
        let outcome = run(&tool, "return 'x'.repeat(9000);").unwrap();
        assert!(outcome.output.ends_with("\n（输出过长，已截断）"));
        let marker = "\n（输出过长，已截断）";
        assert_eq!(
            outcome.output.chars().count(),
            PTC_MAX_OUTPUT_CHARS + marker.chars().count()
        );
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn infinite_loop_is_interrupted_by_timeout() {
        let data = temp_data_dir("loop");
        let tool = session(&data, AgentPolicy::default());
        let started = Instant::now();
        let result = block_on(execute_script_with_timeouts(
            tool.clone(),
            "while (true) {}".to_string(),
            Duration::from_millis(300),
            Duration::from_secs(30),
        ));
        let err = result.unwrap_err();
        assert!(err.contains("脚本运行超时"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn cancel_token_stops_script_promptly() {
        let data = temp_data_dir("cancel");
        let token = CancellationToken::new();
        let tool = session(&data, AgentPolicy::default()).with_cancel(token.clone());
        let trigger = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            trigger.cancel();
        });
        let started = Instant::now();
        let err = run(&tool, "while (true) {}").unwrap_err();
        assert_eq!(err, "已停止运行脚本。");
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn memory_limit_stops_huge_allocation_without_crashing() {
        let data = temp_data_dir("memory");
        let tool = session(&data, AgentPolicy::default());
        let code = "const keep = []; for (;;) { keep.push(new Array(200000).fill(1)); }";
        let result = block_on(execute_script_with_timeouts(
            tool.clone(),
            code.to_string(),
            Duration::from_secs(5),
            Duration::from_secs(30),
        ));
        let err = result.unwrap_err();
        assert!(err.contains("内存"), "{err}");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn recall_aggregates_notes_and_other_conversations_only() {
        let data = temp_data_dir("recall");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "unused.txt", "x");
        let db = ChatDb::open(&data).unwrap();
        let current = db
            .create_conversation("xiaoman", "小满", "当前会话")
            .unwrap();
        let other = db
            .create_conversation("xiaoman", "小满", "另一个会话")
            .unwrap();
        db.add_user_message(&other.id, "离线番茄钟的配色方案", "小满")
            .unwrap();
        db.add_assistant_message(&other.id, "好的，用暖色系", false)
            .unwrap();
        db.add_user_message(&current.id, "当前会话里的离线番茄钟", "小满")
            .unwrap();
        let tool =
            session(&data, AgentPolicy::default()).with_memory_context(db.clone(), &current.id);
        let remembered = block_on(tool.execute(
            "remember",
            json!({"target": "journal", "op": "add", "text": "做离线番茄钟"}),
        ));
        assert_eq!(remembered.status, "ok", "{}", remembered.content);
        let outcome = run(
            &tool,
            "const r = uare.recall('番茄钟', 'all', 10); return r;",
        )
        .unwrap();
        assert_eq!(outcome.stats.recall, 1);
        // add_user_message 会把首个用户消息设为会话标题：这里应只翻到「另一个会话」。
        assert!(
            outcome.output.contains("离线番茄钟的配色方案"),
            "{}",
            outcome.output
        );
        assert!(
            !outcome.output.contains("当前会话里的"),
            "{}",
            outcome.output
        );
        assert!(outcome.output.contains("离线番茄钟"), "{}", outcome.output);
        assert!(outcome.output.contains("notes"), "{}", outcome.output);
        let _ = fs::remove_dir_all(&data);
    }
}
