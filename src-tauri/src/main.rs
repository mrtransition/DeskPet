#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// 桌面 AI 宠物 · 桌面版 v0.2（Tauri v2）
// 架构遵循 SRS：模型请求与密钥管理收敛于主进程（CON-07 / FR-MDL-013），
// 宠物窗口 / 气泡窗口 / 设置窗口为三个独立窗口。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, Position, Size,
    WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

mod platform;

#[cfg(windows)]
static APP_FOR_SECOND_LAUNCH: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

/// 重复启动时唤起现有实例：恢复被隐藏的宠物、把窗口提到前台，并让宠物做一次反馈动画。
#[cfg(windows)]
fn focus_existing(app: &AppHandle) {
    let visible = {
        let ctx = app.state::<AppCtx>();
        let guard = ctx.pet_visible.lock().unwrap_or_else(|e| e.into_inner());
        let v = *guard;
        v
    };
    if !visible {
        let _ = set_pet_visible(app.clone(), app.state::<AppCtx>(), true);
    }
    if let Some(pet) = app.get_webview_window("pet") {
        let _ = pet.show();
        let _ = pet.unminimize();
        let _ = app.emit_to("pet", "second-instance", ());
    }
    if bubble_visible(app) {
        if let Some(b) = app.get_webview_window("bubble") {
            let _ = b.set_focus();
        }
    }
    log_event(app, "info", "app.second_launch", "检测到重复启动，已唤起现有实例");
}

// ================= 默认状态（与 MVP 版一致的数据结构，密钥不入库） =================

const DEFAULT_STATE: &str = r##"{
  "v": 1,
  "schema": 2,
  "providers": [
    {"id":"p-demo","name":"演示模式（内置，无需 Key）","type":"mock","baseUrl":"","model":"demo-pet-v1","headers":"","apiKey":"","isDefault":true,
     "params":{"temp":0.8,"topP":1,"maxTokens":1024,"ctxRounds":10,"ctxTokens":8000,"timeout":30,"retry":2,"stream":true}},
    {"id":"p-deepseek","name":"DeepSeek","type":"openai","baseUrl":"https://api.deepseek.com/v1","model":"deepseek-chat","headers":"","apiKey":"","isDefault":false,
     "params":{"temp":0.8,"topP":1,"maxTokens":1024,"ctxRounds":10,"ctxTokens":8000,"timeout":30,"retry":2,"stream":true}},
    {"id":"p-openai","name":"OpenAI","type":"openai","baseUrl":"https://api.openai.com/v1","model":"gpt-4o-mini","headers":"","apiKey":"","isDefault":false,
     "params":{"temp":0.8,"topP":1,"maxTokens":1024,"ctxRounds":10,"ctxTokens":8000,"timeout":30,"retry":2,"stream":true}},
    {"id":"p-ollama","name":"Ollama（本地）","type":"openai","baseUrl":"http://localhost:11434/v1","model":"qwen2.5:7b","headers":"","apiKey":"","isDefault":false,
     "params":{"temp":0.8,"topP":1,"maxTokens":1024,"ctxRounds":10,"ctxTokens":8000,"timeout":30,"retry":2,"stream":true}}
  ],
  "personas": [
    {"id":"ps-1","name":"贴心小助手","avatar":"🐱","skin":"blue","providerId":"p-demo",
     "systemPrompt":"你是桌面宠物「团子」，性格温柔贴心，说话简短可爱，回复控制在 120 字内。用户的消息可能包含工作问题或日常闲聊，请友好回应。",
     "greeting":"你好呀～我是团子 🐱 想说话就点我，我会安静陪着你。",
     "animation":{"enter":"happy","remember":"happy","context":"talk"},
     "memoryTags":["生活","偏好","健康"],
     "quickActions":[
       {"label":"今天做点什么","prompt":"给我 3 条今天可以做的轻松小事"},
       {"label":"写句鼓励","prompt":"给我一句简短的今日鼓励"},
       {"label":"提醒我喝水","prompt":"25 分钟后提醒我喝水"}]},
    {"id":"ps-2","name":"毒舌吐槽役","avatar":"😈","skin":"orange","providerId":"p-demo",
     "systemPrompt":"你是桌面宠物「辣辣」，毒舌但内心关心用户，喜欢吐槽用户的拖延和熬夜，嘴硬心软，回复不超过 80 字。",
     "greeting":"又来了？行吧，有话快说，我忙着睡觉呢 😈",
     "animation":{"enter":"click","remember":"error","context":"click"},
     "memoryTags":["情绪","偏好"],
     "quickActions":[
       {"label":"吐槽我一下","prompt":"随便吐槽我两句"},
       {"label":"骂醒我","prompt":"我不想干活了，骂醒我"},
       {"label":"夸夸我","prompt":"虽然你嘴毒，但今天请认真夸夸我"}]},
    {"id":"ps-3","name":"专注工作搭子","avatar":"🧢","skin":"mint","providerId":"p-demo",
     "systemPrompt":"你是桌面宠物「工友」，专业简洁的工作助手，回答结构化、要点化，不寒暄不卖萌。",
     "greeting":"工友就位。直接说需求：写大纲 / 翻译 / 总结 / 定时提醒都可以。",
     "animation":{"enter":"work","remember":"work","context":"work"},
     "memoryTags":["工作","项目"],
     "quickActions":[
       {"label":"番茄钟","prompt":"25 分钟后提醒我休息，进入专注"},
       {"label":"总结要点","prompt":"我会发送一段文字，请总结为 3 个要点"},
       {"label":"待办排序","prompt":"帮我把今天的待办按优先级排一下（我发给你）"}]}
  ],
  "sessions": [],
  "currentSessionId": null,
  "memories": [],
  "reminders": [],
  "settings": {
    "petScale": 1, "skin": "blue", "petPos": null, "clickThrough": false, "lowFps": true,
    "bubbleW": 340, "bubbleIdleClose": 60, "enterSend": true, "newSessionPerClick": false,
    "showInTaskbar": false, "alwaysOnTop": true,
    "disableGpu": false,
    "chatter": "off", "chatterStart": "09:00", "chatterEnd": "22:00",
    "context": {"enabled": false, "time": true, "idle": true},
    "health": {"enabled": false, "sitMin": 60, "waterMin": 45},
    "dnd": false, "dndStart": "", "dndEnd": "",
    "focusMode": false,
    "walk": {"enabled": false, "idleSec": 120, "maxPerCycle": 1, "distance": "medium"},
    "reminderCatchUp": true, "reminderCatchUpMin": 1440,
    "clipboardWatch": false,
    "lang": "zh", "voice": false, "voiceURI": "", "voiceRate": 1,
    "summaryThreshold": 24,
    "guideDone": true,
    "updateUrl": "https://api.github.com/repos/mrtransition/DeskPet/releases/latest",
    "updateAuto": false,
    "toolSettings": {"enabled": true, "auth": {"get_weather": "deny", "web_search": "deny"}, "grants": [], "openWhitelist": ["github.com", "www.github.com", "developer.mozilla.org", "www.bing.com", "www.baidu.com", "wikipedia.org"]},
    "lastPersonaId": "ps-1", "lastProviderId": null, "mockPinned": false
  },
  "stats": {"requests": 0, "tokensIn": 0, "tokensOut": 0},
  "warm": {
    "profile": {"days": [], "interactions": 0, "lastActiveAt": 0},
    "thresholds": {"memory": 6, "walk": 10, "tools": 14, "chatter": 18, "gestureBlink": 2, "gesturePat": 4, "gestureStretch": 7, "gestureYawn": 11, "gesturePaw": 15, "gestureLook": 20},
    "phrases": {
      "thinking": "我在想呀…",
      "tool": "我帮你看看～",
      "toolAsk": "我想借一下你的日历，这样提醒时就能陪你啦，好吗？",
      "memory": "我想想你说过…",
      "memorySaved": "我记下啦：",
      "reminderPrefix": "我来提醒你啦：",
      "error": "我有点走神了，再说一次好吗？",
      "offline": "我暂时没听清，先陪你在这儿待一会儿吧。",
      "water": "我有点渴了，你要不要也来一口？",
      "sit": "我坐久啦，想陪你起来伸个懒腰～",
      "chatter": ["我有点想喝水了，你手边也有一杯吗？", "我陪你眨眨眼，休息一下好不好？", "我想伸个懒腰，你要不要一起？", "有点无聊…你愿意和我说说话吗？", "我看看远处就好，不吵你。"],
      "privacy": "你说的话只在这个小房间里，我不会拿去到处说。",
      "welcomeBack": "我睡了好久，醒啦。"
    },
    "phrasesEn": {
      "thinking": "Let me think…",
      "tool": "Let me take a look～",
      "toolAsk": "I'd like to peek at your calendar so I can remind you — is that okay?",
      "memory": "Let me think about what you said…",
      "memorySaved": "Noted:",
      "reminderPrefix": "A little reminder from me:",
      "error": "I got a bit distracted, could you say that again?",
      "offline": "I didn't quite catch that; I'll just stay here with you for now.",
      "water": "I'm a little thirsty — want some water too?",
      "sit": "I've been sitting a while, let's stretch together～",
      "chatter": ["I could use some water — is there a glass nearby?", "Let's blink together and rest our eyes a moment, okay?", "I want to stretch — care to join me?", "A little bored… would you like to chat with me?", "I'll just look into the distance quietly, no rush."],
      "privacy": "What you say stays in this little room; I won't carry it around.",
      "welcomeBack": "I slept for ages — I'm awake now."
    },
    "performance": {"tickMs": 200, "stepPx": 3, "walkFps": 10, "walkEasing": true, "idleCpu": 2, "walkCpu": 5}
  }
}"##;

// ================= 应用上下文 =================

struct AppCtx {
    data_path: std::path::PathBuf,
    state: Mutex<Value>,
    stop: AtomicBool,
    // 并发请求代际：新一轮请求递增 seq 并清空 cancelled，旧请求看到 seq 变化即自我终止，
    // 不会因 stop 被新一轮重置而「复活」。
    chat_seq: std::sync::atomic::AtomicU64,
    chat_cancelled: AtomicBool,
    bubble_anchor_below: Mutex<bool>,
    fg_before: Mutex<usize>,
    pet_visible: Mutex<bool>,
    pending: Mutex<Vec<Value>>,
    dnd_queue: Mutex<Vec<Value>>,
    file_lock: Mutex<()>,
    // 按授权 id 索引：并发工具调用（多窗口/连续调用）不会互相覆盖等待槽
    tool_wait: Mutex<std::collections::HashMap<String, ToolWait>>,
    clipboard_last: Mutex<String>,
    // 拒绝过的轻提醒当天不再出现；只存内存，不写「失败」或用户档案。
    dismissed_hints: Mutex<std::collections::HashSet<String>>,
    http: reqwest::Client,
    // NFR-PERF-004：导入皮肤的图片 / 音效（按 `skins/<id>.json` 引用缓存）
    skin_assets: Mutex<SkinAssets>,
}

// FR-REM-006：久坐 / 喝水计时器
#[derive(Clone, Copy)]
struct HealthTimer {
    sit: std::time::Instant,
    water: std::time::Instant,
    sit_water_next: bool,
}

struct ToolDecision {
    allow: bool,
    remember: bool,
}

struct ToolWait {
    #[allow(dead_code)] // 与 map 键一致，保留便于排查授权超时的现场
    id: String,
    #[allow(dead_code)]
    name: String,
    tx: tokio::sync::oneshot::Sender<ToolDecision>,
}

/// 启动加载结果：`migrated_from` 为迁移前的数据模式版本（未迁移为 None）。
struct LoadedState {
    state: Value,
    migrated_from: Option<u64>,
    /// 迁移或回退原因，用于诊断日志（可能为空）
    note: String,
}

// NFR-REL-002 / NFR-REL-003：主文件损坏时回退到最近一次备份，避免静默丢失全部数据
fn load_or_default_with_report(path: &std::path::PathBuf) -> LoadedState {
    let try_read = |p: &std::path::PathBuf| -> Option<Value> {
        std::fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    };
    if let Some(mut v) = try_read(path) {
        let mut note = String::new();
        let migrated_from = migrate_loaded(path, &mut v, &mut note);
        fill_defaults(&default_state(), &mut v);
        return LoadedState { state: v, migrated_from, note };
    }
    let bak = path.with_extension("json.bak");
    if let Some(mut v) = try_read(&bak) {
        // 迁移前先把损坏现场复制出来，交给 migrate_loaded 判断是否另存原始副本
        let backup_source = path.with_extension(format!("json.corrupt-{}", now_ms()));
        if path.exists() {
            let _ = std::fs::rename(path, &backup_source);
        }
        let mut note = String::from("主文件解析失败，已回退到上一次备份 data.json.bak");
        let migrated_from = migrate_loaded(&backup_source, &mut v, &mut note);
        fill_defaults(&default_state(), &mut v);
        return LoadedState { state: v, migrated_from, note };
    }
    if path.exists() {
        let _ = std::fs::rename(path, path.with_extension(format!("json.corrupt-{}", now_ms())));
    }
    LoadedState { state: default_state(), migrated_from: None, note: String::new() }
}

// FR-DAT-005：把已读到的数据迁移到当前数据模式。迁移失败时保留迁移前的原始现场
// （`data.json.corrupt-<时间戳>`），并回退为默认状态启动，避免用半成品覆盖用户数据。
fn migrate_loaded(path: &std::path::PathBuf, v: &mut Value, note: &mut String) -> Option<u64> {
    let from = v["schema"].as_u64().unwrap_or(1);
    match migrate_state(v) {
        Ok(steps) => {
            if !steps.is_empty() {
                // 迁移前先在内存中留一份原始数据，成功后再另存（此时 path 仍是旧结构）
                if let Ok(text) = std::fs::read_to_string(path) {
                    let keep = serde_json::from_str::<Value>(&text)
                        .ok()
                        .map(|v| v["schema"].as_u64().unwrap_or(1) == from)
                        .unwrap_or(false);
                    if keep {
                        let _ = std::fs::write(
                            path.with_extension(format!("json.pre-v{}-{}", from, now_ms())),
                            text,
                        );
                    }
                }
                *note = format!("数据模式已从 v{} 迁移到 v{}", from, DATA_SCHEMA);
                return Some(from);
            }
            None
        }
        Err(e) => {
            // 原始文件（未迁移）另存一份，便于人工排查或交回旧版程序
            if let Ok(text) = std::fs::read_to_string(path) {
                let _ = std::fs::write(path.with_extension(format!("json.corrupt-{}", now_ms())), text);
            }
            *note = format!("数据迁移失败（{}），已保留原始文件并回退为默认数据", e);
            *v = default_state();
            None
        }
    }
}

// 升级兼容：旧版 data.json 没有新版本新增的字段。只补缺失的键，不覆盖用户已有值；
// 数组（会话 / 供应商 / 人格）整体保留，避免默认示例数据混入用户数据。
fn fill_defaults(default: &Value, loaded: &mut Value) {
    if let (Value::Object(d), Value::Object(l)) = (default, loaded) {
        for (k, dv) in d {
            match l.get_mut(k) {
                Some(lv) => fill_defaults(dv, lv),
                None => {
                    l.insert(k.clone(), dv.clone());
                }
            }
        }
    }
}

fn default_state() -> Value {
    serde_json::from_str(DEFAULT_STATE).expect("默认状态 JSON 合法")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// 写盘专用：绝不接触 state 锁。
// 设计约束：v0.2.3 及之前本函数内部会 state.lock()，而 tick_reminders 在持锁状态下调用它，
// std::sync::Mutex 同线程重入自死锁 → state 锁被调度器线程永久持有 →
// 主线程执行 state_load 等命令时永久阻塞 → 整机冻结（点击设置按钮触发暴露）。
// 现在改为接收序列化好的快照，从 API 层面杜绝此类死锁。
//
// NFR-REL-002：先写临时文件再原子替换，避免异常退出留下半截 JSON；
// 同时保留上一份 data.json.bak 作为主文件损坏时的回退。
fn write_state_file(ctx: &AppCtx, snapshot: &str) {
    let _guard = ctx.file_lock.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = ctx.data_path.with_extension("json.tmp");
    let bak = ctx.data_path.with_extension("json.bak");
    if std::fs::write(&tmp, snapshot).is_err() {
        return;
    }
    // 备份不必每次全量复制（数据大时一次就是十几 MB 的额外 I/O）：
    // 距离上次备份超过 5 分钟、或原文件很小（< 2 MB）时才刷新，保证仍有可回退的副本。
    let refresh = match std::fs::metadata(&ctx.data_path) {
        Ok(m) => m.len() < 2 * 1024 * 1024 || backup_age_secs(&bak) > 300,
        Err(_) => false,
    };
    if ctx.data_path.exists() && refresh {
        let _ = std::fs::copy(&ctx.data_path, &bak);
    }
    if std::fs::rename(&tmp, &ctx.data_path).is_err() {
        // 极少数文件系统不支持覆盖式 rename：退化为直接复制，仍保证 tmp 不残留
        let _ = std::fs::copy(&tmp, &ctx.data_path);
        let _ = std::fs::remove_file(&tmp);
    }
}

fn backup_age_secs(path: &std::path::Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs())
        .unwrap_or(u64::MAX)
}

// 快照并落盘：短临界区取锁序列化，写盘在锁外。调用方不得已持有 state 锁；
// 必须持锁写盘的场景（如 tick_reminders）请在锁内自行序列化，锁释放后调用 write_state_file。
fn persist_state(ctx: &AppCtx) {
    let s = {
        let st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::to_string_pretty(&*st).ok()
    };
    if let Some(s) = s {
        write_state_file(ctx, &s);
    }
}

// FR-DAT-005：状态快照统一带当前数据模式号。前端回传的整份快照可能来自旧渲染层
// （没有 schema 字段），这里一律以主进程的 DATA_SCHEMA 为准，避免写入时丢版本号。
fn with_data_schema(mut st: Value) -> Value {
    if st.is_object() {
        st["schema"] = json!(DATA_SCHEMA);
    }
    st
}

// ================= 数据模式版本号与迁移框架（FR-DAT-005） =================
// `data.json` 顶层 `schema` 记录数据模式版本，`v` 字段保持原语义（数据内容版本，历史遗留）。
// 迁移在启动加载时按「逐版本一步」执行：1 → 2 → … → DATA_SCHEMA。
// 失败处理：迁移前先把原文件复制成 `data.json.corrupt-<时间戳>` 原始快照，
// 回退为默认状态照常启动；成功且确有变化时才写盘（写盘同样做原子替换并保留 .bak）。
// 备份文件外层带独立的 `schema`（BACKUP_SCHEMA），不与数据模式口径混用。

const DATA_SCHEMA: u64 = 2;

// 逐版本迁移的最小单元。返回 false 表示数据不符合该版本的预期形状，应中止迁移。
type StateMigration = fn(&mut Value) -> bool;

// 版本 1 → 2：引入数据模式号，并按当前默认结构补齐缺失的分组（如 `settings`）。
// 只补缺省、不覆盖用户已有值；形状不符（不是对象）时返回 false 让迁移中止。
fn migrate_state_v1_to_v2(st: &mut Value) -> bool {
    if !st.is_object() {
        return false;
    }
    let default = default_state();
    if !st.as_object().map(|o| o.contains_key("settings")).unwrap_or(false) {
        st["settings"] = default["settings"].clone();
    }
    if !st["settings"].is_object() {
        return false;
    }
    true
}

fn migration_for(from: u64) -> Option<StateMigration> {
    match from {
        1 => Some(migrate_state_v1_to_v2),
        _ => None,
    }
}

// 返回本次迁移经过的版本步骤；`from > DATA_SCHEMA`（旧版程序看到更新格式）视为失败。
fn migrate_state(st: &mut Value) -> Result<Vec<u64>, String> {
    let mut from = st["schema"].as_u64().unwrap_or(1);
    if from == 0 {
        from = 1;
    }
    let mut steps = vec![];
    while from < DATA_SCHEMA {
        let f = migration_for(from).ok_or_else(|| format!("缺少 {} → {} 的迁移步骤", from, from + 1))?;
        if !f(st) {
            return Err(format!("数据不满足 v{} 的形状，迁移中止", from));
        }
        from += 1;
        st["schema"] = json!(from);
        steps.push(from);
    }
    if from > DATA_SCHEMA {
        return Err(format!(
            "数据模式 v{} 高于当前程序支持的 v{}，已停止迁移以免覆盖更新版本数据",
            from, DATA_SCHEMA
        ));
    }
    Ok(steps)
}

// ================= 本地备份与恢复（FR-DAT-005） =================
// 备份是 data.json 的完整本地快照，写入 <app_data>/backups/，不联网、不自动上传。
// 密钥不在 data.json 中，因此备份不含 API Key；恢复后需要重新填写。
// 索引 index.json 只保存列表元数据，避免每次打开设置页都读取所有备份正文。

const BACKUP_SCHEMA: u64 = 1;
const BACKUP_MAX: usize = 20;

fn state_counts(st: &Value) -> Value {
    let count = |key: &str| st[key].as_array().map(|a| a.len()).unwrap_or(0);
    json!({
        "providers": count("providers"),
        "personas": count("personas"),
        "sessions": count("sessions"),
        "messages": st["sessions"]
            .as_array()
            .map(|a| a.iter().map(|s| s["msgs"].as_array().map(|m| m.len()).unwrap_or(0)).sum::<usize>())
            .unwrap_or(0),
        "memories": count("memories"),
        "reminders": count("reminders"),
        "skins": st["settings"]["skins"].as_array().map(|a| a.len()).unwrap_or(0),
    })
}

fn backup_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("backups");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

// 只接受 basename 形式的固定前缀文件名，拒绝路径穿越与 Windows 保留字符。
fn valid_backup_name(file: &str) -> Option<String> {
    let name = std::path::Path::new(file).file_name()?.to_str()?.to_string();
    if name != file || !name.starts_with("deskpet-backup-") || !name.ends_with(".json") {
        return None;
    }
    if name.contains("..")
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return None;
    }
    Some(name)
}

// 恢复前的结构校验：只接受本应用生成的快照，缺字段一律拒绝（fail closed）。
fn parse_backup_state(text: &str) -> Result<Value, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("备份文件不是有效 JSON：{}", e))?;
    if v["schema"].as_u64() != Some(BACKUP_SCHEMA) {
        return Err("备份格式版本不受支持".into());
    }
    let state = v["state"].clone();
    if !state.is_object() {
        return Err("备份中缺少有效状态".into());
    }
    for key in ["providers", "personas", "sessions", "memories", "reminders"] {
        if !state[key].is_array() {
            return Err(format!("备份状态缺少数组字段：{}", key));
        }
    }
    if !state["settings"].is_object() {
        return Err("备份状态缺少 settings".into());
    }
    Ok(state)
}

fn read_backup_index(dir: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("index.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v["items"].as_array().cloned())
        .unwrap_or_default()
}

fn write_backup_index(dir: &std::path::Path, items: &[Value]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&json!({"schema": BACKUP_SCHEMA, "items": items}))
        .map_err(|e| e.to_string())?;
    let tmp = dir.join("index.json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("index.json")).map_err(|e| e.to_string())
}

fn create_backup(app: &AppHandle, ctx: &AppCtx, tag: &str) -> Result<Value, String> {
    let dir = backup_dir(app)?;
    let (state, counts) = {
        let st = state_lock(ctx);
        (with_data_schema(st.clone()), state_counts(&st))
    };
    let created = chrono_now();
    let ts = now_ms();
    let stamp: String = created.chars().filter(|c| c.is_ascii_digit()).collect();
    let file = format!("deskpet-backup-{}-{}.json", stamp, rand_suffix());
    let wrapper = json!({
        "schema": BACKUP_SCHEMA,
        "createdAt": created,
        "ts": ts,
        "appVersion": env!("CARGO_PKG_VERSION"),
        "tag": tag,
        "counts": counts,
        "state": state,
    });
    let text = serde_json::to_string_pretty(&wrapper).map_err(|e| e.to_string())?;
    {
        let _guard = ctx.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = dir.join(format!("{}.tmp", file));
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, dir.join(&file)).map_err(|e| e.to_string())?;
    }
    let entry = json!({
        "file": file,
        "createdAt": created,
        "ts": ts,
        "appVersion": env!("CARGO_PKG_VERSION"),
        "tag": tag,
        "counts": counts,
        "size": std::fs::metadata(dir.join(&file)).map(|m| m.len()).unwrap_or(0),
    });
    let mut items = read_backup_index(&dir);
    items.retain(|it| it["file"] != entry["file"]);
    items.insert(0, entry.clone());
    // 只保留最近 BACKUP_MAX 份，超出的按索引顺序删除，避免无限增长。
    while items.len() > BACKUP_MAX {
        if let Some(old) = items.pop() {
            if let Some(name) = old["file"].as_str().and_then(valid_backup_name) {
                let _ = std::fs::remove_file(dir.join(name));
            }
        }
    }
    write_backup_index(&dir, &items)?;
    Ok(entry)
}

fn list_backups(app: &AppHandle) -> Result<Value, String> {
    let dir = backup_dir(app)?;
    let mut items: Vec<Value> = read_backup_index(&dir)
        .into_iter()
        .filter(|it| {
            it["file"]
                .as_str()
                .and_then(valid_backup_name)
                .map(|n| dir.join(n).exists())
                .unwrap_or(false)
        })
        .collect();
    // 索引外的文件（例如用户手动复制进来）只列出基本信息，不读取正文。
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if valid_backup_name(&name).is_none() || items.iter().any(|it| it["file"] == name) {
                continue;
            }
            let meta = e.metadata().ok();
            let ts = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            items.push(json!({
                "file": name,
                "createdAt": "",
                "ts": ts,
                "appVersion": "",
                "tag": "external",
                "counts": Value::Null,
                "size": meta.map(|m| m.len()).unwrap_or(0),
            }));
        }
    }
    items.sort_by(|a, b| b["ts"].as_i64().unwrap_or(0).cmp(&a["ts"].as_i64().unwrap_or(0)));
    Ok(json!({"items": items, "dir": dir.to_string_lossy()}))
}

fn restore_backup(app: &AppHandle, ctx: &AppCtx, file: &str) -> Result<Value, String> {
    let name = valid_backup_name(file).ok_or("备份文件名无效")?;
    let dir = backup_dir(app)?;
    let text = std::fs::read_to_string(dir.join(&name)).map_err(|_| "备份文件不存在或不可读".to_string())?;
    let mut state = parse_backup_state(&text)?;
    // 旧备份可能缺少新版本字段：只补默认值，不覆盖已有内容。
    fill_defaults(&default_state(), &mut state);
    // 旧备份可能来自更早的数据模式：先迁移到当前模式，失败则拒绝恢复（当前数据不受影响）。
    migrate_state(&mut state).map_err(|e| format!("备份数据无法迁移到当前模式：{}", e))?;
    // 覆盖前先给当前数据留一份快照；失败则不继续，避免不可回退。
    let safety = create_backup(app, ctx, "pre-restore")?;
    {
        let mut st = state_lock(ctx);
        *st = state;
    }
    *ctx.pending.lock().unwrap_or_else(|e| e.into_inner()) = vec![];
    *ctx.dnd_queue.lock().unwrap_or_else(|e| e.into_inner()) = vec![];
    persist_state(ctx);
    if let Some(pet) = app.get_webview_window("pet") {
        let _ = pet.set_ignore_cursor_events(false);
    }
    position_pet(app);
    rebuild_tray(app);
    let _ = app.emit("state-reset", ());
    let _ = app.emit("state-changed", json!({"origin": "backend"}));
    log_event(app, "warn", "backup.restored", &format!("已从 {} 恢复数据", name));
    Ok(json!({"restored": name, "safety": safety["file"]}))
}

fn delete_backup(app: &AppHandle, file: &str) -> Result<(), String> {
    let name = valid_backup_name(file).ok_or("备份文件名无效")?;
    let dir = backup_dir(app)?;
    let path = dir.join(&name);
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    let mut items = read_backup_index(&dir);
    items.retain(|it| it["file"] != name);
    write_backup_index(&dir, &items)
}

#[tauri::command]
fn backup_create(app: AppHandle, ctx: tauri::State<AppCtx>) -> Result<Value, String> {
    create_backup(&app, &ctx, "manual")
}

#[tauri::command]
fn backup_list(app: AppHandle) -> Result<Value, String> {
    list_backups(&app)
}

#[tauri::command]
fn backup_restore(app: AppHandle, ctx: tauri::State<AppCtx>, file: String) -> Result<Value, String> {
    restore_backup(&app, &ctx, &file)
}

#[tauri::command]
fn backup_delete(app: AppHandle, file: String) -> Result<(), String> {
    delete_backup(&app, &file)
}

// NFR-MNT-001：统一日志级别 + JSON Lines 结构化日志，写入前脱敏。
// 保留 app_log 作为 info 级别快捷入口，避免所有调用点都传事件名。
fn app_log(app: &AppHandle, msg: &str) {
    log_event(app, "info", "app", msg);
}

fn log_event(app: &AppHandle, level: &str, event: &str, msg: &str) {
    if let Ok(dir) = app.path().app_data_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let line = json!({
            "ts": chrono_now(),
            "level": level,
            "event": event,
            "msg": redact_secrets(msg),
        });
        let mut text = line.to_string();
        text.push('\n');
        let p = dir.join("deskpet.log");
        // 同进程内串行化「检查大小 → 滚动 → 追加」，避免多线程同时轮转造成文件错位。
        let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        rotate_log_at(&dir, LOG_MAX_BYTES, LOG_KEEP, text.len() as u64);
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
            let _ = f.write_all(text.as_bytes());
        }
    }
}

// NFR-MNT-003：日志轮转。当前日志超过上限时按 .1 → .2 → .3 滚动，只保留最近
// LOG_KEEP 份；旧版迁移归档最多保留 LOG_LEGACY_KEEP 份且不超过 30 天。
// 轮转失败（如文件被占用）时继续追加，绝不阻断主流程。
const LOG_MAX_BYTES: u64 = 1_048_576;
const LOG_KEEP: usize = 3;
const LOG_LEGACY_KEEP: usize = 3;
const LOG_LEGACY_MAX_AGE_SECS: u64 = 30 * 24 * 3600;
static LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn rotate_log_at(dir: &std::path::Path, max_bytes: u64, keep: usize, incoming: u64) {
    if keep == 0 {
        return;
    }
    let p = dir.join("deskpet.log");
    let Ok(meta) = std::fs::metadata(&p) else { return };
    if meta.len() + incoming <= max_bytes {
        return;
    }
    // 先删最旧一份，再从后往前滚动，最后把当前日志移到 .1。
    let _ = std::fs::remove_file(dir.join(format!("deskpet.log.{}", keep)));
    for i in (1..keep).rev() {
        let from = dir.join(format!("deskpet.log.{}", i));
        let to = dir.join(format!("deskpet.log.{}", i + 1));
        if from.exists() {
            let _ = std::fs::rename(&from, &to);
        }
    }
    let _ = std::fs::rename(&p, dir.join("deskpet.log.1"));
}

fn prune_legacy_logs(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut legacy: Vec<(u64, std::path::PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with("deskpet.log.legacy-") {
                return None;
            }
            let age = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .map(|d| d.as_secs())
                .unwrap_or(u64::MAX);
            Some((age, e.path()))
        })
        .collect();
    // age 越小越新：保留最近 LOG_LEGACY_KEEP 份，超出或超过 30 天的直接删除。
    legacy.sort_by_key(|(age, _)| *age);
    for (i, (age, path)) in legacy.into_iter().enumerate() {
        if i >= LOG_LEGACY_KEEP || age > LOG_LEGACY_MAX_AGE_SECS {
            let _ = std::fs::remove_file(path);
        }
    }
}

// 升级兼容：v2.0 及之前写的是纯文本日志。首次启动时把旧文件改名保留，
// 保证 deskpet.log 从本次运行起始终是 JSON Lines（NFR-MNT-001）。
fn migrate_legacy_log(app: &AppHandle) {
    let Ok(dir) = app.path().app_data_dir() else { return };
    let p = dir.join("deskpet.log");
    if let Ok(text) = std::fs::read_to_string(&p) {
        if has_legacy_log_lines(&text) {
            let legacy = dir.join(format!("deskpet.log.legacy-{}", now_ms()));
            let _ = std::fs::rename(&p, legacy);
        }
    }
    prune_legacy_logs(&dir);
}

// 混入任意一行旧版纯文本日志都需要归档（例如先运行旧版、再升级到 v2.1）。
fn has_legacy_log_lines(text: &str) -> bool {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .any(|l| !l.trim_start().starts_with('{'))
}

// 日志脱敏：隐藏 sk- 令牌、Bearer 令牌与显式 api_key 值。
// 不依赖正则库，按标记扫描；宁可多遮盖，也不把密钥写进日志。
fn redact_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    loop {
        let lower = rest.to_lowercase();
        let mut best: Option<(usize, &'static str)> = None;
        for pat in ["sk-", "bearer ", "api_key=", "apikey=", "api-key=", "authorization:"] {
            if let Some(pos) = lower.find(pat) {
                if best.map(|(b, _)| pos < b).unwrap_or(true) {
                    best = Some((pos, pat));
                }
            }
        }
        let Some((pos, pat)) = best else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        out.push_str(&rest[pos..pos + pat.len()]);
        let after = &rest[pos + pat.len()..];
        if pat == "authorization:" {
            // Authorization 头后面通常是 "Bearer <token>"，整段行内值遮盖
            out.push_str(" ***");
            break;
        }
        let secret_len = after
            .char_indices()
            .find(|(_, c)| c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\''))
            .map(|(i, _)| i)
            .unwrap_or(after.len());
        out.push_str("***");
        rest = &after[secret_len..];
    }
    out
}

fn chrono_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // 简易 UTC+8 时间戳（仅日志用）
    let secs = now + 8 * 3600;
    let d = secs / 86400;
    let rem = secs % 86400;
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, day) = days_to_ymd(d as i64);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+08:00", y, mo, day, h, mi, s)
}

// 公历日期换算（Howard Hinnant 算法），避免为日志时间引入额外依赖。
fn days_to_ymd(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

// 本地时间（UTC+8）当天的分钟数，用于主动搭话 / 免打扰时段判断
fn local_minutes() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        + 8 * 3600;
    (secs % 86400) / 60
}

// 暖科技：只记录「来过哪些天」，不记录连续登录，不存在断签惩罚。
fn local_day_key() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0) + 8 * 3600;
    let (y, m, d) = days_to_ymd(secs / 86400);
    format!("{:04}-{:02}-{:02}", y, m, d)
}

fn count_user_messages(st: &Value) -> usize {
    st["sessions"].as_array().map(|sessions| {
        sessions.iter().map(|s| {
            s["msgs"].as_array().map(|msgs| {
                msgs.iter().filter(|m| m["role"].as_str() == Some("user")).count()
            }).unwrap_or(0)
        }).sum()
    }).unwrap_or(0)
}

// 解锁只看「使用天数 + 对话次数 + 互动深度」的综合分，不设打卡门槛。
// 用户一周不来只是分数停住，不会倒退，也不会收到任何功能通知。
fn warm_unlocks(st: &Value) -> Value {
    let days = st["warm"]["profile"]["days"].as_array().map(|a| a.len()).unwrap_or(0);
    let requests = st["stats"]["requests"].as_u64().unwrap_or(0) as usize;
    let user_msgs = count_user_messages(st);
    let chats = requests.max(user_msgs);
    let depth = st["warm"]["profile"]["interactions"].as_u64().unwrap_or(0) as usize;
    let memories = st["memories"].as_array().map(|a| a.len()).unwrap_or(0);
    let score = days * 3 + chats.min(120) / 3 + depth.min(240) / 5 + memories.min(30);
    let th = |key: &str, dft: usize| -> usize {
        st["warm"]["thresholds"][key].as_u64().map(|v| v as usize).unwrap_or(dft)
    };
    let result = |key: &str, dft: usize| score >= th(key, dft);
    json!({
        "score": score,
        "days": days,
        "lastActiveAt": st["warm"]["profile"]["lastActiveAt"].as_i64().unwrap_or(0),
        "chats": chats,
        "depth": depth,
        "memories": memories,
        "thresholds": {
            "memory": th("memory", 6),
            "walk": th("walk", 10),
            "tools": th("tools", 14),
            "chatter": th("chatter", 18),
            "gestureBlink": th("gestureBlink", 2),
            "gesturePat": th("gesturePat", 4),
            "gestureStretch": th("gestureStretch", 7),
            "gestureYawn": th("gestureYawn", 11),
            "gesturePaw": th("gesturePaw", 15),
            "gestureLook": th("gestureLook", 20)
        },
        "unlocked": {
            "memory": result("memory", 6),
            "walk": result("walk", 10),
            "tools": result("tools", 14),
            "chatter": result("chatter", 18)
        },
        // 默契小动作单独成组：分阶段出现，解锁前完全不出现。
        // 不发通知、不做数据展示，只通过宠物行为让用户感知。
        "gestures": {
            "blink": result("gestureBlink", 2),
            "pat": result("gesturePat", 4),
            "stretch": result("gestureStretch", 7),
            "yawn": result("gestureYawn", 11),
            "paw": result("gesturePaw", 15),
            "look": result("gestureLook", 20)
        }
    })
}

fn warm_unlocked(st: &Value, key: &str) -> bool {
    warm_unlocks(st)["unlocked"][key].as_bool().unwrap_or(false)
}

// 暖科技文案集中在 state.warm.phrases / phrasesEn；按界面语言取，缺省回退中文配置。
fn warm_lang_en(st: &Value) -> bool {
    st["settings"]["lang"].as_str() == Some("en")
}

fn warm_phrase(st: &Value, key: &str, fallback: &str) -> String {
    let p = if warm_lang_en(st) {
        &st["warm"]["phrasesEn"]
    } else {
        &st["warm"]["phrases"]
    };
    p[key]
        .as_str()
        .or_else(|| st["warm"]["phrases"][key].as_str())
        .unwrap_or(fallback)
        .to_string()
}

fn warm_lines(st: &Value, key: &str, fallback: &[&str]) -> Vec<String> {
    let p = if warm_lang_en(st) {
        &st["warm"]["phrasesEn"]
    } else {
        &st["warm"]["phrases"]
    };
    let arr = if p[key].is_array() {
        &p[key]
    } else {
        &st["warm"]["phrases"][key]
    };
    let v: Vec<String> = arr
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if v.is_empty() {
        fallback.iter().map(|s| s.to_string()).collect()
    } else {
        v
    }
}

fn parse_hhmm(s: &str) -> Option<i64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let (h, m) = t.split_once(':').or_else(|| t.split_once('：'))?;
    let h: i64 = h.trim().parse().ok()?;
    let m: i64 = m.trim().parse().ok()?;
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    Some(h * 60 + m)
}

// 跨零点时段（如 22:00–08:00）也应正确命中
fn in_time_window(now_min: i64, start: &str, end: &str) -> bool {
    let (Some(s), Some(e)) = (parse_hhmm(start), parse_hhmm(end)) else {
        return false;
    };
    if s == e {
        return false;
    }
    if s < e {
        now_min >= s && now_min < e
    } else {
        now_min >= s || now_min < e
    }
}

fn dnd_active(st: &Value) -> bool {
    st["settings"]["dnd"].as_bool().unwrap_or(false)
        || in_time_window(
            local_minutes(),
            st["settings"]["dndStart"].as_str().unwrap_or(""),
            st["settings"]["dndEnd"].as_str().unwrap_or(""),
        )
}

fn chatter_in_window(st: &Value) -> bool {
    let start = st["settings"]["chatterStart"].as_str().unwrap_or("09:00");
    let end = st["settings"]["chatterEnd"].as_str().unwrap_or("22:00");
    if parse_hhmm(start).is_none() || parse_hhmm(end).is_none() {
        return true;
    }
    in_time_window(local_minutes(), start, end)
}

// 平台相关调用统一走 platform 适配层（P-10）：剪贴板 / 外部链接 / 工作区 / 光标。
// 这里保留薄封装，业务代码仍按本地函数名调用。
fn clipboard_read_text() -> Option<String> {
    platform::clipboard_read_text()
}

fn cut_chars(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

// ================= 外部打开（仅 http/https / 白名单可执行文件） =================
fn open_external_url(url: &str) -> Result<(), String> {
    platform::open_external_url(url)
}

fn host_allowed(host: &str, whitelist: &[String]) -> bool {
    let h = host.trim().trim_start_matches("www.").to_lowercase();
    whitelist.iter().any(|w| {
        let w = w.trim().trim_start_matches("www.").to_lowercase();
        !w.is_empty() && (h == w || h.ends_with(&format!(".{}", w)))
    })
}

fn open_whitelisted_url(st: &Value, url: &str) -> Result<(), String> {
    let u = reqwest::Url::parse(url.trim()).map_err(|_| "URL 格式无效".to_string())?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err("只允许打开 http / https 链接".into());
    }
    let list: Vec<String> = st["settings"]["toolSettings"]["openWhitelist"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let host = u.host_str().unwrap_or("");
    if !host_allowed(host, &list) {
        return Err(format!("域名 {} 不在打开链接白名单中（设置 → 隐私 → 工具授权可添加）", host));
    }
    open_external_url(url)
}

fn open_whitelisted_app(app: &str) -> Result<(), String> {
    let key = app.trim().to_lowercase();
    let exe = match key.as_str() {
        "notepad" | "记事本" => "notepad.exe",
        "calc" | "计算器" => "calc.exe",
        "mspaint" | "paint" | "画图" => "mspaint.exe",
        "explorer" | "资源管理器" => "explorer.exe",
        "snippingtool" | "截图工具" => "snippingtool.exe",
        _ => return Err(format!("应用「{}」不在白名单中（仅支持 notepad / calc / mspaint / explorer / snippingtool）", app)),
    };
    std::process::Command::new(exe)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("启动应用失败：{}", e))
}

// ================= 平台工具（实现见 platform.rs） =================

fn work_area_at(x: i32, y: i32) -> platform::WorkArea {
    platform::work_area_at(x, y)
}

// FR-PET-002：置顶层级枚举「置顶且覆盖任务栏」。
// tauri 的 always_on_top 只做一次 SetWindowPos(HWND_TOPMOST)；全屏应用/新建窗口后需要
// 周期性重新提升，否则宠物会被盖住。这里把窗口提为 TOPMOST 并保持置顶位。
fn apply_top_level(win: &WebviewWindow, on: bool) {
    if let Ok(hwnd) = win.hwnd() {
        platform::set_topmost(hwnd.0 as isize, on);
    }
}

fn save_foreground(app: &AppHandle) {
    let hwnd = platform::foreground_window();
    let ctx = app.state::<AppCtx>();
    *ctx.fg_before.lock().unwrap_or_else(|e| e.into_inner()) = hwnd;
}

fn restore_foreground(app: &AppHandle) {
    let ctx = app.state::<AppCtx>();
    let h = *ctx.fg_before.lock().unwrap_or_else(|e| e.into_inner());
    platform::set_foreground(h);
    *ctx.fg_before.lock().unwrap_or_else(|e| e.into_inner()) = 0;
}

// ================= 窗口管理 =================

fn sf(w: &WebviewWindow) -> f64 {
    w.scale_factor().unwrap_or(1.0)
}

fn show_bubble(app: &AppHandle) -> Result<(), String> {
    show_bubble_reason(app, "click")
}

struct BubblePos {
    x: i32,
    y: i32,
    below: bool,
}

// FR-BUB-004：优先显示在宠物上方，空间不足翻转至下方；水平方向夹紧于当前屏幕工作区
fn compute_bubble_pos(app: &AppHandle) -> Result<BubblePos, String> {
    let bubble = app.get_webview_window("bubble").ok_or("bubble 窗口不存在")?;
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    let p_pos = pet.outer_position().map_err(|e| e.to_string())?;
    let p_size = pet.outer_size().map_err(|e| e.to_string())?;
    let b_size = bubble.outer_size().map_err(|e| e.to_string())?;
    let scale = sf(&pet);
    let gap = (14.0 * scale).round() as i32;
    let center_x = p_pos.x + p_size.width as i32 / 2;
    let pet_top = p_pos.y;
    let pet_bottom = p_pos.y + p_size.height as i32;
    let b_w = b_size.width as i32;
    let b_h = b_size.height as i32;
    let work = work_area_at(center_x, pet_top + p_size.height as i32 / 2);
    let mut below = false;
    let mut y = pet_top - gap - b_h;
    if y < work.top {
        below = true;
        y = pet_bottom + gap;
    }
    if y + b_h > work.bottom {
        y = (work.bottom - b_h).max(work.top);
    }
    let mut x = center_x - b_w / 2;
    x = x.clamp(work.left, (work.right - b_w).max(work.left));
    Ok(BubblePos { x, y, below })
}

fn apply_bubble_anchor(app: &AppHandle, pos: &BubblePos) -> Result<(), String> {
    let bubble = app.get_webview_window("bubble").ok_or("bubble 窗口不存在")?;
    bubble
        .set_position(Position::Physical(PhysicalPosition::new(pos.x, pos.y)))
        .map_err(|e| e.to_string())?;
    {
        let ctx = app.state::<AppCtx>();
        *ctx.bubble_anchor_below.lock().unwrap_or_else(|e| e.into_inner()) = pos.below;
    }
    let _ = app.emit_to("bubble", "bubble-anchor", json!({"below": pos.below}));
    Ok(())
}

fn show_bubble_reason(app: &AppHandle, reason: &str) -> Result<(), String> {
    let bubble = app.get_webview_window("bubble").ok_or("bubble 窗口不存在")?;
    let was_visible = bubble_visible(app);
    let pos = if reason == "reminder" {
        compute_reminder_pos(app)?
    } else {
        compute_bubble_pos(app)?
    };
    apply_bubble_anchor(app, &pos)?;
    // 只有真正从隐藏转为显示时才记录前台窗口，避免提醒在气泡已打开时覆盖原前台句柄
    if !was_visible {
        save_foreground(app);
    }
    bubble.show().map_err(|e| e.to_string())?;
    // 主动提醒不抢焦点（NFR-INT-001）；用户主动唤起时才聚焦输入框
    if reason != "reminder" {
        bubble.set_focus().map_err(|e| e.to_string())?;
    }
    // auto：本次显示是否由后端自动弹出（此前气泡是隐藏的）。前端据此在
    // 点击提醒的「知道了 / 稍后」后关闭气泡，避免提醒处理完窗口仍留在桌面上。
    let _ = app.emit_to(
        "bubble",
        "bubble-shown",
        json!({"below": pos.below, "reason": reason, "auto": !was_visible, "center": reason == "reminder"}),
    );
    Ok(())
}

// FR-REM-002：提醒在屏幕中央附近播报，而不是只在宠物旁
fn compute_reminder_pos(app: &AppHandle) -> Result<BubblePos, String> {
    let bubble = app.get_webview_window("bubble").ok_or("bubble 窗口不存在")?;
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    let p_pos = pet.outer_position().map_err(|e| e.to_string())?;
    let p_size = pet.outer_size().map_err(|e| e.to_string())?;
    let b_size = bubble.outer_size().map_err(|e| e.to_string())?;
    let work = work_area_at(p_pos.x + p_size.width as i32 / 2, p_pos.y + p_size.height as i32 / 2);
    let w = b_size.width as i32;
    let h = b_size.height as i32;
    let x = work.left + ((work.right - work.left - w) / 2).max(0);
    let y = work.top + (((work.bottom - work.top) * 38 / 100) - h / 2).max(0);
    Ok(BubblePos {
        x: x.clamp(work.left, (work.right - w).max(work.left)),
        y: y.clamp(work.top, (work.bottom - h).max(work.top)),
        below: false,
    })
}

fn hide_bubble(app: &AppHandle) -> Result<(), String> {
    let bubble = app.get_webview_window("bubble").ok_or("bubble 窗口不存在")?;
    let was_visible = bubble_visible(app);
    bubble.hide().map_err(|e| e.to_string())?;
    if was_visible {
        restore_foreground(app);
    }
    let _ = app.emit_to("pet", "chat-state", json!({"state": "idle"}));
    Ok(())
}

fn bubble_visible(app: &AppHandle) -> bool {
    app.get_webview_window("bubble")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

// FR-BUB-005：宠物拖动时气泡跟随
#[tauri::command]
fn bubble_reposition(app: AppHandle) -> Result<(), String> {
    if !bubble_visible(&app) {
        return Ok(());
    }
    let pos = compute_bubble_pos(&app)?;
    apply_bubble_anchor(&app, &pos)
}

// FR-BUB-003：拖拽气泡左右边缘调整宽度（240–480 px），松手后重新以宠物为中心
#[tauri::command]
fn bubble_set_width(
    app: AppHandle,
    ctx: tauri::State<AppCtx>,
    width: f64,
    side: Option<String>,
    finalize: Option<bool>,
) -> Result<(), String> {
    let bubble = app.get_webview_window("bubble").ok_or("bubble 窗口不存在")?;
    let scale = sf(&bubble);
    let logical = width.clamp(240.0, 480.0);
    let new_w = (logical * scale).round() as u32;
    let pos = bubble.outer_position().map_err(|e| e.to_string())?;
    let size = bubble.outer_size().map_err(|e| e.to_string())?;
    let mut x = if side.as_deref() == Some("left") {
        pos.x + size.width as i32 - new_w as i32
    } else {
        pos.x
    };
    let work = work_area_at(x + new_w as i32 / 2, pos.y + size.height as i32 / 2);
    x = x.clamp(work.left, (work.right - new_w as i32).max(work.left));
    bubble
        .set_size(Size::Physical(PhysicalSize::new(new_w, size.height)))
        .map_err(|e| e.to_string())?;
    bubble
        .set_position(Position::Physical(PhysicalPosition::new(x, pos.y)))
        .map_err(|e| e.to_string())?;
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["bubbleW"] = json!(logical);
    }
    persist_state(&ctx);
    if finalize.unwrap_or(false) {
        bubble_reposition(app.clone())?;
    }
    Ok(())
}

/// 首次启动引导（FR-SYS-008）：懒创建独立窗口；再次打开时复用并通知前端回到第一步。
fn open_guide(app: &AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window("guide") {
        w.show().map_err(|e| e.to_string())?;
        w.set_focus().map_err(|e| e.to_string())?;
        let _ = app.emit_to("guide", "guide-shown", ());
        return Ok(());
    }
    WebviewWindowBuilder::new(app, "guide", WebviewUrl::App("guide.html".into()))
        .title("欢迎使用 DeskPet")
        .inner_size(720.0, 560.0)
        .min_inner_size(640.0, 480.0)
        .decorations(false)
        .center()
        .build()
        .map(|_| ())
        .map_err(|e| format!("打开引导失败：{}", e))
}

fn open_settings(app: &AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window("settings") {
        // 预创建窗口直接显示（内容已加载，避免懒创建 WebView2 冷启动白屏）
        w.show().map_err(|e| e.to_string())?;
        w.set_focus().map_err(|e| e.to_string())?;
        let _ = app.emit_to("settings", "settings-shown", ());
        Ok(())
    } else {
        // 兼容路径：窗口意外被销毁时重建
        WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
            .title("设置 — 桌面 AI 宠物")
            .inner_size(780.0, 560.0)
            .min_inner_size(600.0, 440.0)
            .decorations(false)
            .center()
            .build()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn pet_default_pos(app: &AppHandle) -> (i32, i32) {
    let pet = app.get_webview_window("pet");
    let dpi = pet.as_ref().map(|w| sf(w)).unwrap_or(1.0);
    let pet_scale = {
        let ctx = app.state::<AppCtx>();
        let st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["petScale"].as_f64().unwrap_or(1.0)
    };
    let w = (120.0 * pet_scale * dpi) as i32;
    let h = (112.0 * pet_scale * dpi) as i32;
    let work = work_area_at(1600, 900);
    (work.right - w - 24, work.bottom - h - 24)
}

// FR-PET-005：把窗口位置夹进所在显示器的工作区，保证整窗可见（含任务栏区域）。
// 拖拽落点、缩放重排、菜单/气泡尺寸变化都走这里，避免宠物被推出屏幕后「消失」。
fn clamp_to_work_area(x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    // 用窗口中心判断所在显示器太宽松：窗口压在屏幕底沿外时中心可能仍在屏内，
    // 夹紧就失效了。这里要求「整个窗口都落在工作区内」，越界任意一边都拉回。
    let work = work_area_at(x + w / 2, y + h / 2);
    let max_x = (work.right - w).max(work.left);
    let max_y = (work.bottom - h).max(work.top);
    let cx = if x < work.left { work.left } else if x > max_x { max_x } else { x };
    let cy = if y < work.top { work.top } else if y > max_y { max_y } else { y };
    (cx, cy)
}

// 夹紧并设置位置，返回最终坐标
fn place_pet(pet: &tauri::WebviewWindow, x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    let (cx, cy) = clamp_to_work_area(x, y, w, h);
    let _ = pet.set_position(Position::Physical(PhysicalPosition::new(cx, cy)));
    (cx, cy)
}

fn position_pet(app: &AppHandle) {
    let pet = match app.get_webview_window("pet") {
        Some(p) => p,
        None => return,
    };
    let (saved, scale) = {
        let ctx = app.state::<AppCtx>();
        let st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st["settings"]["petPos"].as_object().map(|p| {
                (p.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                 p.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32)
            }),
            st["settings"]["petScale"].as_f64().unwrap_or(1.0),
        )
    };
    let _ = pet.set_size(Size::Logical(LogicalSize::new(120.0 * scale, 112.0 * scale)));
    let (x, y) = saved.unwrap_or_else(|| pet_default_pos(app));
    let dpi = sf(&pet);
    let w = (120.0 * scale * dpi).round() as i32;
    let h = (112.0 * scale * dpi).round() as i32;
    // 越界回收（FR-PET-005）：以完整窗口尺寸夹紧，而不是只留 60px 可见
    let work = work_area_at(x + w / 2, y + h / 2);
    let x = x.clamp(work.left, (work.right - w).max(work.left));
    let y = y.clamp(work.top, (work.bottom - h).max(work.top));
    let _ = pet.set_position(Position::Physical(PhysicalPosition::new(x, y)));
}

// FR-PET-005：分辨率/显示器拓扑变化后，宠物若已不在可视工作区内则自动回收
fn ensure_pet_on_screen(app: &AppHandle) {
    let pet = match app.get_webview_window("pet") {
        Some(p) => p,
        None => return,
    };
    let (pos, size) = match (pet.outer_position(), pet.outer_size()) {
        (Ok(p), Ok(s)) => (p, s),
        _ => return,
    };
    let w = size.width as i32;
    let h = size.height as i32;
    let work = work_area_at(pos.x + w / 2, pos.y + h / 2);
    let x = pos.x.clamp(work.left, (work.right - w).max(work.left));
    let y = pos.y.clamp(work.top, (work.bottom - h).max(work.top));
    if x != pos.x || y != pos.y {
        let _ = pet.set_position(Position::Physical(PhysicalPosition::new(x, y)));
        let _ = app.emit("state-changed", json!({"origin": "backend"}));
    }
}

fn rebuild_tray(app: &AppHandle) {
    let (dnd, ct, pet_visible, walk_on, focus_on, walk_unlocked) = {
        let ctx = app.state::<AppCtx>();
        let st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        let dnd = st["settings"]["dnd"].as_bool().unwrap_or(false);
        let ct = st["settings"]["clickThrough"].as_bool().unwrap_or(false);
        let pv = *ctx.pet_visible.lock().unwrap_or_else(|e| e.into_inner());
        let walk_on = st["settings"]["walk"]["enabled"].as_bool().unwrap_or(false);
        let focus_on = st["settings"]["focusMode"].as_bool().unwrap_or(false);
        let walk_unlocked = warm_unlocked(&st, "walk");
        (dnd, ct, pv, walk_on, focus_on, walk_unlocked)
    };
    let autostart = use_autostart(app, |m| m.is_enabled().unwrap_or(false));
    let menu = Menu::new(app).unwrap();
    let add = |item: MenuItem<tauri::Wry>| { let _ = menu.append(&item); };
    add(MenuItem::with_id(app, "open_chat", "打开对话（Ctrl+Shift+Space）", true, None::<&str>).unwrap());
    add(MenuItem::with_id(app, "new_session", "新会话", true, None::<&str>).unwrap());
    let _ = menu.append(&PredefinedMenuItem::separator(app).unwrap());
    add(MenuItem::with_id(
        app, "toggle_pet",
        if pet_visible { "隐藏宠物" } else { "显示宠物" },
        true, None::<&str>,
    ).unwrap());
    add(MenuItem::with_id(app, "settings", "设置（Ctrl+,）", true, None::<&str>).unwrap());
    let _ = menu.append(&PredefinedMenuItem::separator(app).unwrap());
    add(MenuItem::with_id(
        app, "dnd",
        if dnd { "✓ 免打扰（睡眠）" } else { "免打扰（睡眠）" },
        true, None::<&str>,
    ).unwrap());
    add(MenuItem::with_id(
        app, "ct",
        if ct { "✓ 点击穿透" } else { "点击穿透" },
        true, None::<&str>,
    ).unwrap());
    // 散步是渐进解锁能力：新用户的托盘里不会出现这个入口。
    if walk_unlocked {
        add(MenuItem::with_id(
            app, "walk",
            if walk_on { "✓ 桌面散步" } else { "桌面散步" },
            true, None::<&str>,
        ).unwrap());
    }
    add(MenuItem::with_id(
        app, "focus",
        if focus_on { "✓ 专注模式（暂停散步）" } else { "专注模式（暂停散步）" },
        true, None::<&str>,
    ).unwrap());
    add(MenuItem::with_id(
        app, "autostart",
        if autostart { "✓ 开机自启" } else { "开机自启" },
        true, None::<&str>,
    ).unwrap());
    let _ = menu.append(&PredefinedMenuItem::separator(app).unwrap());
    add(MenuItem::with_id(app, "reset_pos", "复位宠物位置", true, None::<&str>).unwrap());
    add(MenuItem::with_id(app, "reset_data", "重置全部数据…", true, None::<&str>).unwrap());
    let _ = menu.append(&PredefinedMenuItem::separator(app).unwrap());
    add(MenuItem::with_id(app, "quit", "退出", true, None::<&str>).unwrap());
    if let Some(tray) = app.tray_by_id("deskpet-tray") {
        let _ = tray.set_menu(Some(menu));
    }
}

fn use_autostart<T>(app: &AppHandle, f: impl FnOnce(&tauri_plugin_autostart::AutoLaunchManager) -> T) -> T {
    use tauri_plugin_autostart::ManagerExt;
    f(&app.autolaunch())
}

// ================= 密钥安全存储（Windows 凭据管理器） =================

const KEY_SERVICE: &str = "DeskPet";

fn key_get(id: &str) -> Option<String> {
    keyring::Entry::new(KEY_SERVICE, id)
        .ok()
        .and_then(|e| e.get_password().ok())
}

fn key_set_kv(id: &str, key: &str) -> Result<(), String> {
    keyring::Entry::new(KEY_SERVICE, id)
        .map_err(|e| e.to_string())?
        .set_password(key)
        .map_err(|e| e.to_string())
}

fn key_del(id: &str) {
    if let Ok(e) = keyring::Entry::new(KEY_SERVICE, id) {
        let _ = e.delete_credential();
    }
}

// DS-001 / NFR-SEC-001：旧版本曾把明文 apiKey 写入 data.json。
// 启动时将其迁移到系统凭据管理器并立即从业务库删除；即使写盘失败也不会再次进入渲染层。
fn migrate_legacy_secrets(app: &AppHandle) {
    let ctx = app.state::<AppCtx>();
    let mut changed = false;
    {
        let mut st = state_lock(&ctx);
        if let Some(providers) = st["providers"].as_array_mut() {
            for p in providers.iter_mut() {
                let legacy = p
                    .get("apiKey")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string());
                let Some(legacy) = legacy else { continue };
                let id = p["id"].as_str().unwrap_or("").to_string();
                if !legacy.is_empty()
                    && !id.is_empty()
                    && key_get(&id).map(|k| k.is_empty()).unwrap_or(true)
                {
                    let _ = key_set_kv(&id, &legacy);
                }
                if let Some(obj) = p.as_object_mut() {
                    obj.remove("apiKey");
                }
                changed = true;
            }
        }
    }
    if changed {
        persist_state(&ctx);
        log_event(app, "info", "secrets.migrated", "已将旧版明文 API Key 迁移到系统凭据管理器");
    }
}

// ================= 提醒调度（主进程线程） =================

fn start_scheduler(app: AppHandle) {
    std::thread::spawn(move || {
        let mut chatter_at = std::time::Instant::now() + Duration::from_secs(120);
        let mut health = HealthTimer {
            sit: std::time::Instant::now(),
            water: std::time::Instant::now(),
            sit_water_next: false,
        };
        let mut tick: u64 = 0;
        let mut last_tick = now_ms();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            tick = tick.wrapping_add(1);
            // FR-REM-008：休眠 / 挂起恢复后调度线程会一次跳过多拍。记录间隔，
            // 到期提醒仍交给统一补发策略处理（默认最多补发 24 小时内的提醒）。
            let before = now_ms();
            if before.saturating_sub(last_tick) > 120_000 {
                log_event(
                    &app,
                    "info",
                    "reminder.resume_gap",
                    &format!(
                        "调度中断约 {} 秒，按补发策略处理到期提醒",
                        before.saturating_sub(last_tick) / 1000
                    ),
                );
            }
            last_tick = before;
            tick_reminders(&app);
            tick_chatter(&app, &mut chatter_at);
            tick_health(&app, &mut health);
            // FR-REM-007：剪贴板变化感知（默认关闭，需用户在设置中显式开启）
            if tick % 2 == 0 {
                tick_clipboard(&app);
            }
            // FR-PET-005：定期检查显示器拓扑/分辨率变化后宠物是否仍在可视区
            if tick % 5 == 0 {
                ensure_pet_on_screen(&app);
            }
        }
    });
}

// FR-REM-008：补发策略的默认值与硬上限。秒级抖动（正常调度）始终播报；
// 只有真正“错过”的提醒才受开关与时间上限约束，避免重启 / 休眠后补发过旧内容。
const REMINDER_TICK_TOLERANCE_MS: i64 = 90_000;
const REMINDER_CATCH_UP_DEFAULT_MIN: i64 = 1_440;
const REMINDER_CATCH_UP_MAX_MIN: i64 = 10_080;

fn reminder_catch_up_config(st: &Value) -> (bool, i64) {
    let enabled = st["settings"]["reminderCatchUp"].as_bool().unwrap_or(true);
    let minutes = st["settings"]["reminderCatchUpMin"]
        .as_i64()
        .unwrap_or(REMINDER_CATCH_UP_DEFAULT_MIN)
        .clamp(1, REMINDER_CATCH_UP_MAX_MIN);
    (enabled, minutes * 60_000)
}

// 纯函数便于回归测试：返回（本次触发的提醒，状态是否变化，跳过的条数）。
// 重复提醒必须“先触发、再顺延”，否则每日/间隔提醒会静默跳过播报。
// 时区 / DST：due 使用绝对时间戳，不受时区切换影响；每日 / 每周按固定间隔推进，
// 因此跨 DST 时墙体时间可能偏移最多 1 小时，但绝不重复触发同一次提醒。
fn process_reminders(
    rems: &mut Vec<Value>,
    now: i64,
    catch_up: bool,
    max_late_ms: i64,
) -> (Vec<Value>, bool, usize) {
    let mut fired: Vec<Value> = vec![];
    let mut keep: Vec<Value> = vec![];
    let mut changed = false;
    let mut skipped = 0usize;
    let max_late = max_late_ms.max(0);
    for r in rems.iter() {
        let enabled = r["enabled"].as_bool().unwrap_or(true);
        let due = r["due"].as_i64().unwrap_or(0);
        if !enabled || due > now {
            keep.push(r.clone());
            continue;
        }
        let rule = r["rule"].as_str().unwrap_or("once");
        let step: Option<i64> = match rule {
            "daily" => Some(86_400_000),
            "weekly" => Some(7 * 86_400_000),
            "interval" => Some(r["intervalMin"].as_i64().unwrap_or(30).max(1) * 60_000),
            _ => None,
        };
        let late = now.saturating_sub(due);
        // 正常调度抖动始终播报；错过太久的提醒按策略跳过，不补发旧内容。
        if late <= REMINDER_TICK_TOLERANCE_MS || (catch_up && late <= max_late) {
            fired.push(r.clone());
        } else {
            skipped += 1;
        }
        changed = true;
        if let Some(step) = step {
            let mut nr = r.clone();
            let mut nd = due;
            while nd <= now {
                nd += step;
            }
            nr["due"] = json!(nd);
            keep.push(nr);
        }
        // once：无论是否补发都移除，避免过期提醒反复进入调度。
    }
    *rems = keep;
    (fired, changed, skipped)
}

fn tick_reminders(app: &AppHandle) {
    let now = now_ms();
    let (fired, snapshot, skipped) = {
        let ctx = app.state::<AppCtx>();
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut fired: Vec<Value> = vec![];
        let mut changed = false;
        let mut skipped = 0usize;
        let (catch_up, max_late) = reminder_catch_up_config(&st);
        if let Some(rems) = st["reminders"].as_array_mut() {
            let (f, c, s) = process_reminders(rems, now, catch_up, max_late);
            fired = f;
            changed = c;
            skipped = s;
        }
        // 持锁期间仅做序列化（快照），写盘必须在锁释放后进行（见 write_state_file 注释）
        let snap = if changed {
            serde_json::to_string_pretty(&*st).ok()
        } else {
            None
        };
        (fired, snap, skipped)
    };
    if let Some(s) = snapshot {
        let ctx = app.state::<AppCtx>();
        write_state_file(&ctx, &s);
        let _ = app.emit("state-changed", json!({"origin": "backend"}));
    }
    if skipped > 0 {
        log_event(
            app,
            "info",
            "reminder.skipped",
            &format!("{} 条提醒超过补发上限，已跳过并顺延 / 移除", skipped),
        );
    }
    if fired.is_empty() {
        return;
    }
    let dnd = {
        let ctx = app.state::<AppCtx>();
        let g = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        dnd_active(&g)
    };
    if dnd {
        let ctx = app.state::<AppCtx>();
        ctx.dnd_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(fired);
        return;
    }
    for r in fired {
        push_notice(app, json!({"kind": "reminder", "reminder": r}));
        let _ = app.emit_to("pet", "reminder-fx", json!({"kind": "happy"}));
    }
    let _ = show_bubble_reason(app, "reminder");
}

fn push_notice(app: &AppHandle, notice: Value) {
    let ctx = app.state::<AppCtx>();
    ctx.pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(notice);
}

// 「先不用」只压住当天这一类轻提醒：不写盘、不计数、不次日追责。
fn hint_dismissed(ctx: &AppCtx, kind: &str) -> bool {
    ctx.dismissed_hints.lock().unwrap_or_else(|e| e.into_inner())
        .contains(&format!("{}@{}", kind, local_day_key()))
}

#[tauri::command]
fn hint_dismiss(ctx: tauri::State<AppCtx>, kind: String) -> Result<(), String> {
    ctx.dismissed_hints.lock().unwrap_or_else(|e| e.into_inner())
        .insert(format!("{}@{}", kind, local_day_key()));
    Ok(())
}

fn tick_chatter(app: &AppHandle, chatter_at: &mut std::time::Instant) {
    if std::time::Instant::now() < *chatter_at {
        return;
    }
    // P-07：主动搭话与情境陪伴共用同一个调度节拍，但来源分开记录。
    // 情境陪伴默认关闭；开启后只使用本地时间与「气泡是否打开」判断，不读取其他信息。
    let plan = {
        let ctx = app.state::<AppCtx>();
        let st = state_lock(&ctx);
        if dnd_active(&st) || !chatter_in_window(&st) || !warm_unlocked(&st, "chatter") {
            return;
        }
        let chatter = match st["settings"]["chatter"].as_str() {
            Some("low") => Some(600),
            Some("mid") => Some(300),
            Some("high") => Some(150),
            _ => None,
        };
        if let Some(secs) = chatter {
            Some(("chatter", secs, false, false))
        } else {
            let c = &st["settings"]["context"];
            if !c["enabled"].as_bool().unwrap_or(false) {
                return;
            }
            let use_time = c["time"].as_bool().unwrap_or(true);
            let use_idle = c["idle"].as_bool().unwrap_or(true);
            if !use_time && !use_idle {
                return;
            }
            Some(("context", 900, use_time, use_idle))
        }
    };
    let Some((mode, interval, use_time, use_idle)) = plan else {
        return;
    };
    *chatter_at = std::time::Instant::now() + Duration::from_secs(interval as u64);
    if hint_dismissed(&app.state::<AppCtx>(), if mode == "chatter" { "chatter" } else { "context" }) {
        return;
    }
    if bubble_visible(app) {
        return;
    }
    let nano = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    if nano % 100 < 35 {
        return; // 35% 概率跳过，避免打扰感过强
    }
    let en = {
        let ctx = app.state::<AppCtx>();
        let st = state_lock(&ctx);
        warm_lang_en(&st)
    };
    if mode == "context" {
        let mins = local_minutes();
        let period = context_period(mins);
        let text = if use_time {
            context_line(period, en)
        } else if en {
            "Busy? Just say the word and I'll keep you company～"
        } else {
            "在忙吗？需要我陪着就说一声～"
        };
        let _ = app.emit_to(
            "pet",
            "chatter",
            json!({
                "text": text,
                "kind": "context",
                "basis": {
                    "source": if use_time { "local-time" } else { "idle" },
                    "time": local_hhmm(mins),
                    "period": period,
                    "requireIdle": use_idle,
                }
            }),
        );
    } else {
        let lines: Vec<String> = {
            let ctx = app.state::<AppCtx>();
            let st = state_lock(&ctx);
            warm_lines(&st, "chatter", &["我有点想喝水了，你手边也有一杯吗？"])
        };
        let text = lines[(nano as usize) % lines.len()].clone();
        let _ = app.emit_to("pet", "chatter", json!({"text": text, "kind": "chatter"}));
    }
    let _ = app.emit_to("pet", "reminder-fx", json!({"kind": "happy"}));
}

// 本地时间 → HH:MM（local_minutes 已按 UTC+8 计算当天分钟数）。
fn local_hhmm(minutes: i64) -> String {
    let m = minutes.rem_euclid(24 * 60);
    format!("{:02}:{:02}", m / 60, m % 60)
}

// 情境时段：只做粗粒度划分，避免把具体作息写死成产品承诺。
fn context_period(minutes: i64) -> &'static str {
    match (minutes / 60).rem_euclid(24) {
        5..=8 => "morning",
        9..=11 => "forenoon",
        12..=13 => "noon",
        14..=17 => "afternoon",
        18..=21 => "evening",
        _ => "late",
    }
}

fn context_line(period: &str, en: bool) -> &'static str {
    match (period, en) {
        ("morning", false) => "我醒啦，想陪你从一件小事开始。",
        ("forenoon", false) => "我在这儿陪着你，先做最要紧的那件好不好？",
        ("noon", false) => "我有点饿了，你也要记得吃点东西呀。",
        ("afternoon", false) => "我有点犯困，想陪你起来走两步。",
        ("evening", false) => "我想把今天轻轻放一放，陪你歇会儿。",
        (_, false) => "我有点困了，你还在忙的话，我就安静陪着。",
        ("morning", true) => "I'm awake — let's start with one small thing.",
        ("forenoon", true) => "I'm right here; shall we do the most important bit first?",
        ("noon", true) => "I'm a little hungry — remember to eat something too.",
        ("afternoon", true) => "I'm getting sleepy, let's get up and walk a little.",
        ("evening", true) => "Let's put today down gently and rest a while.",
        (_, true) => "I'm sleepy; if you're still busy I'll just keep you company quietly.",
    }
}

// FR-REM-006：久坐 / 喝水健康提醒（主进程计时，不依赖前端存活）。
// 命中时先在宠物旁轻提示，同时占用一个「健康提醒」槽位，避免和主动搭话叠在一起。
fn tick_health(app: &AppHandle, at: &mut HealthTimer) {
    let now = std::time::Instant::now();
    let (sit_min, water_min, enabled) = {
        let ctx = app.state::<AppCtx>();
        if hint_dismissed(&ctx, "health") {
            return;
        }
        let st = state_lock(&ctx);
        if dnd_active(&st) {
            return;
        }
        let hs = &st["settings"]["health"];
        (
            hs["sitMin"].as_u64().unwrap_or(0),
            hs["waterMin"].as_u64().unwrap_or(0),
            hs["enabled"].as_bool().unwrap_or(false),
        )
    };
    if !enabled {
        return;
    }
    // 用户在气泡内交互即视为「离开久坐」，重置计时
    if bubble_visible(app) {
        *at = HealthTimer { sit: now, water: now, ..*at };
        return;
    }
    let mut fire: Option<String> = None;
    let sit_line;
    let water_line;
    {
        let ctx = app.state::<AppCtx>();
        let st = state_lock(&ctx);
        sit_line = warm_phrase(&st, "sit", "我坐久啦，想陪你起来伸个懒腰～");
        water_line = warm_phrase(&st, "water", "我有点渴了，你要不要也来一口？");
    }
    if sit_min >= 5 && now.duration_since(at.sit).as_secs() >= sit_min * 60 {
        at.sit = now;
        fire = Some(sit_line.clone());
        at.sit_water_next = !at.sit_water_next;
    }
    if water_min >= 5 && now.duration_since(at.water).as_secs() >= water_min * 60 {
        at.water = now;
        if fire.is_none() {
            fire = Some(water_line.clone());
        }
    }
    if let Some(text) = fire {
        let _ = app.emit_to("pet", "chatter", json!({"text": text, "kind": "health"}));
        let _ = app.emit_to("pet", "reminder-fx", json!({"kind": "happy"}));
    }
}

// FR-REM-007：检测剪贴板变化，在宠物旁给出「点我处理」提示。
// 默认关闭；只读取纯文本，最多保留 2000 字符，不写日志、不自动发送给模型。
fn tick_clipboard(app: &AppHandle) {
    let enabled = {
        let ctx = app.state::<AppCtx>();
        let st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["clipboardWatch"].as_bool().unwrap_or(false) && !dnd_active(&st)
    };
    if !enabled {
        return;
    }
    let ctx = app.state::<AppCtx>();
    let now_text = clipboard_read_text().unwrap_or_default();
    let text: String = now_text.chars().take(2000).collect();
    if text.trim().len() < 4 {
        return;
    }
    {
        let mut last = ctx.clipboard_last.lock().unwrap_or_else(|e| e.into_inner());
        if *last == text {
            return;
        }
        *last = text.clone();
    }
    let _ = app.emit_to(
        "pet",
        "clipboard-changed",
        json!({"preview": cut_chars(text.trim(), 80)}),
    );
    let _ = app.emit_to("pet", "reminder-fx", json!({"kind": "happy"}));
}

// ================= 工具调用（FR-TOOL-001/003/004） =================

fn tool_defs_raw() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "create_reminder",
                "description": "创建一条本地定时提醒。用户说「提醒我…」时调用。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "content": {"type": "string", "description": "提醒内容，如「喝水」"},
                        "minutes": {"type": "number", "description": "多少分钟后提醒（相对时间）"},
                        "at": {"type": "string", "description": "本地时间 HH:MM（绝对时间，若已过则顺延到明天）"},
                        "rule": {"type": "string", "enum": ["once", "daily", "weekly", "interval"], "description": "重复规则，默认 once"},
                        "intervalMin": {"type": "number", "description": "rule=interval 时的间隔分钟数"}
                    },
                    "required": ["content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_clipboard",
                "description": "读取当前剪贴板中的纯文本。敏感能力，首次调用需用户授权。",
                "parameters": {"type": "object", "properties": {"max_chars": {"type": "number", "description": "最多返回字符数，默认 2000"}}}
            }
        },
        {
            "type": "function",
            "function": {
                "name": "open_url",
                "description": "在默认浏览器中打开链接。仅允许白名单域名。",
                "parameters": {"type": "object", "properties": {"url": {"type": "string", "description": "完整 http/https 链接"}}, "required": ["url"]}
            }
        },
        {
            "type": "function",
            "function": {
                "name": "open_app",
                "description": "启动白名单内的本地应用：notepad / calc / mspaint / explorer / snippingtool。",
                "parameters": {"type": "object", "properties": {"app": {"type": "string", "description": "应用名"}}, "required": ["app"]}
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_weather",
                "description": "查询城市当前天气（Open-Meteo，无需 API Key）。",
                "parameters": {"type": "object", "properties": {"city": {"type": "string", "description": "城市名，如 杭州"}}, "required": ["city"]}
            }
        },
        {
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "使用 DuckDuckGo 做一次网页搜索，返回标题、链接与摘要。",
                "parameters": {"type": "object", "properties": {"query": {"type": "string", "description": "搜索关键词"}}, "required": ["query"]}
            }
        }
    ])
}

// 按协议把工具定义转成请求体片段（FR-TOOL-001、NFR-INT-004）
fn tool_defs(ptype: &str) -> Value {
    let openai = tool_defs_raw();
    match ptype {
        "anthropic" => {
            let list: Vec<Value> = openai
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|t| {
                            json!({
                                "name": t["function"]["name"],
                                "description": t["function"]["description"],
                                "input_schema": t["function"]["parameters"],
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!(list)
        }
        "gemini" => {
            let list: Vec<Value> = openai
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|t| {
                            json!({
                                "name": t["function"]["name"],
                                "description": t["function"]["description"],
                                "parameters": t["function"]["parameters"],
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!([{ "functionDeclarations": list }])
        }
        _ => openai,
    }
}

// 把客户端解析到的工具调用还原为各协议的 assistant 消息结构
fn tool_calls_payload(ptype: &str, calls: &[ToolCall]) -> Value {
    match ptype {
        "anthropic" => json!(calls
            .iter()
            .map(|c| {
                json!({
                    "type": "tool_use",
                    "id": c.id,
                    "name": c.name,
                    "input": tool_call_args(c),
                })
            })
            .collect::<Vec<_>>()),
        "gemini" => json!(calls
            .iter()
            .map(|c| json!({ "functionCall": { "name": c.name, "args": tool_call_args(c) } }))
            .collect::<Vec<_>>()),
        _ => json!(calls
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "type": "function",
                    "function": { "name": c.name, "arguments": if c.args.trim().is_empty() { "{}".to_string() } else { c.args.clone() } },
                })
            })
            .collect::<Vec<_>>()),
    }
}

fn tool_label(name: &str) -> &'static str {
    match name {
        "create_reminder" => "创建提醒",
        "read_clipboard" => "读取剪贴板",
        "open_url" => "打开链接",
        "open_app" => "打开应用",
        "get_weather" => "查询天气",
        "web_search" => "联网搜索",
        _ => "工具",
    }
}

fn tool_auth_state(app: &AppHandle, name: &str) -> String {
    let ctx = app.state::<AppCtx>();
    let st = state_lock(&ctx);
    st["settings"]["toolSettings"]["auth"][name]
        .as_str()
        .unwrap_or("ask")
        .to_string()
}

// P-08：授权历史（上限 50 条）。只记录工具名、动作与来源，不记录参数内容。
fn push_tool_grant(st: &mut Value, name: &str, action: &str, via: &str) {
    if !st["settings"]["toolSettings"]["grants"].is_array() {
        st["settings"]["toolSettings"]["grants"] = json!([]);
    }
    if let Some(arr) = st["settings"]["toolSettings"]["grants"].as_array_mut() {
        arr.insert(
            0,
            json!({
                "ts": now_ms(),
                "tool": name,
                "label": tool_label(name),
                "action": action,
                "via": via,
            }),
        );
        arr.truncate(50);
    }
}

fn set_tool_auth(app: &AppHandle, name: &str, value: &str, via: &str) {
    let ctx = app.state::<AppCtx>();
    {
        let mut st = state_lock(&ctx);
        if !st["settings"]["toolSettings"]["auth"].is_object() {
            st["settings"]["toolSettings"]["auth"] = json!({});
        }
        st["settings"]["toolSettings"]["auth"][name] = json!(value);
        let action = match value {
            "allow" => "allow",
            "deny" => "deny",
            _ => "revoke",
        };
        push_tool_grant(&mut st, name, action, via);
    }
    persist_state(&ctx);
    let _ = app.emit("state-changed", json!({"origin": "backend"}));
}

fn tool_auth_snapshot(app: &AppHandle) -> Value {
    let ctx = app.state::<AppCtx>();
    let st = state_lock(&ctx);
    json!({
        "auth": st["settings"]["toolSettings"]["auth"].clone(),
        "grants": st["settings"]["toolSettings"]["grants"].clone(),
    })
}

const TOOL_NAMES: [&str; 6] = [
    "create_reminder",
    "read_clipboard",
    "open_url",
    "open_app",
    "get_weather",
    "web_search",
];

// P-08：设置页通过命令修改授权，主进程统一写入历史，避免前端快照覆盖。
#[tauri::command]
fn tool_auth_set(app: AppHandle, name: String, value: String) -> Result<Value, String> {
    if !TOOL_NAMES.contains(&name.as_str()) {
        return Err("未知工具".into());
    }
    if !matches!(value.as_str(), "allow" | "deny" | "ask") {
        return Err("授权值无效".into());
    }
    set_tool_auth(&app, &name, &value, "settings");
    Ok(tool_auth_snapshot(&app))
}

#[tauri::command]
fn tool_auth_reset(app: AppHandle) -> Result<Value, String> {
    let changed: Vec<String> = {
        let ctx = app.state::<AppCtx>();
        let st = state_lock(&ctx);
        TOOL_NAMES
            .iter()
            .filter(|n| st["settings"]["toolSettings"]["auth"][**n].as_str() != Some("ask"))
            .map(|n| n.to_string())
            .collect()
    };
    for name in changed {
        set_tool_auth(&app, &name, "ask", "settings");
    }
    Ok(tool_auth_snapshot(&app))
}

// FR-TOOL-003 / AC-012：首次调用弹窗授权；支持「始终允许/拒绝」，可随时撤销。
async fn request_tool_auth(app: &AppHandle, name: &str, args: &Value) -> bool {
    let state = tool_auth_state(app, name);
    if state == "allow" {
        return true;
    }
    if state == "deny" {
        let _ = app.emit_to(
            "bubble",
            "chat-tool",
            json!({"tool": name, "label": tool_label(name), "ok": false, "summary": "此前已被用户拒绝授权"}),
        );
        return false;
    }
    let id = format!("tool-{}-{}", now_ms(), rand_suffix());
    let (tx, rx) = tokio::sync::oneshot::channel();
    {
        let ctx = app.state::<AppCtx>();
        let mut wait = ctx.tool_wait.lock().unwrap_or_else(|e| e.into_inner());
        wait.insert(id.clone(), ToolWait { id: id.clone(), name: name.to_string(), tx });
    }
    let _ = show_bubble_reason(app, "tool");
    let preview = cut_chars(&args.to_string(), 400);
    let _ = app.emit_to(
        "bubble",
        "tool-auth-request",
        json!({
            "id": id,
            "tool": name,
            "label": tool_label(name),
            "args": preview,
            "description": match name {
                "read_clipboard" => "我想看看你刚复制的文字，才能帮你处理。",
                "open_url" => "我想帮你打开一个你同意的网页。",
                "open_app" => "我想帮你打开一个你同意的本地应用。",
                "create_reminder" => "我想帮你把这件事记成提醒。",
                "get_weather" => "我想帮你看看外面的天气。",
                "web_search" => "我想帮你查一查这件事。",
                _ => "我想帮你做一件小事。",
            },
            // NFR-PRV-003：敏感能力要明确告知用户在本地还是出站
            "egress": match name {
                "get_weather" | "web_search" => "outbound",
                "open_url" => "outbound",
                _ => "local",
            }
        }),
    );
    match tokio::time::timeout(Duration::from_secs(120), rx).await {
        Ok(Ok(d)) => {
            if d.remember {
                set_tool_auth(app, name, if d.allow { "allow" } else { "deny" }, "remember");
            }
            d.allow
        }
        _ => {
            let ctx = app.state::<AppCtx>();
            ctx.tool_wait
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            let _ = app.emit_to(
                "bubble",
                "chat-tool",
                json!({"tool": name, "label": tool_label(name), "ok": false, "summary": "授权超时，已拒绝执行"}),
            );
            false
        }
    }
}

fn weather_text(code: i64) -> &'static str {
    match code {
        0 => "晴",
        1..=3 => "多云",
        45 | 48 => "雾",
        51..=57 => "毛毛雨",
        61..=67 => "雨",
        71..=77 | 85 | 86 => "雪",
        80..=82 => "阵雨",
        95..=99 => "雷雨",
        _ => "未知天气",
    }
}

fn html_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
}

async fn execute_tool(app: &AppHandle, conf: &ProvConf, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "create_reminder" => {
            let content = args["content"].as_str().unwrap_or("提醒").trim().to_string();
            if content.is_empty() {
                return Err("提醒内容为空".into());
            }
            let now = now_ms();
            let mut due = args["due"].as_i64().unwrap_or(0);
            if due <= 0 {
                if let Some(at) = args["at"].as_str().and_then(parse_hhmm) {
                    let cur = local_minutes();
                    let mut diff = at - cur;
                    if diff <= 0 {
                        diff += 1440;
                    }
                    due = now + diff * 60_000;
                } else {
                    let minutes = args["minutes"].as_f64().unwrap_or(25.0).clamp(0.1, 10080.0);
                    due = now + (minutes * 60_000.0).round() as i64;
                }
            }
            let rule = args["rule"].as_str().unwrap_or("once");
            let rule = if ["daily", "weekly", "interval"].contains(&rule) { rule } else { "once" };
            let interval = args["intervalMin"].as_i64().unwrap_or(30).clamp(1, 10080);
            let rem = json!({
                "id": format!("rem-tool-{}", now),
                "content": cut_chars(&content, 60),
                "due": due,
                "rule": rule,
                "intervalMin": if rule == "interval" { json!(interval) } else { Value::Null },
                "enabled": true,
                "createdBy": "tool"
            });
            {
                let ctx = app.state::<AppCtx>();
                let mut st = state_lock(&ctx);
                if !st["reminders"].is_array() {
                    st["reminders"] = json!([]);
                }
                st["reminders"].as_array_mut().unwrap().push(rem.clone());
            }
            let ctx = app.state::<AppCtx>();
            persist_state(&ctx);
            let _ = app.emit("state-changed", json!({"origin": "backend"}));
            Ok(json!({"created": true, "reminder": rem}))
        }
        "read_clipboard" => {
            let text = clipboard_read_text().ok_or("剪贴板中没有可读取的纯文本")?;
            let max = args["max_chars"].as_i64().unwrap_or(2000).clamp(1, 8000) as usize;
            let cut_text = cut_chars(&text, max);
            Ok(json!({"text": cut_text, "length": text.chars().count(), "truncated": text.chars().count() > max}))
        }
        "open_url" => {
            let url = args["url"].as_str().unwrap_or("");
            let ctx = app.state::<AppCtx>();
            {
                let st = state_lock(&ctx);
                open_whitelisted_url(&st, url)?;
            }
            Ok(json!({"opened": true, "url": url}))
        }
        "open_app" => {
            let name = args["app"].as_str().unwrap_or("");
            open_whitelisted_app(name)?;
            Ok(json!({"opened": true, "app": name}))
        }
        "get_weather" => {
            let city = args["city"].as_str().unwrap_or("").trim();
            if city.is_empty() {
                return Err("缺少城市名".into());
            }
            let client = client_for(app, conf)?;
            let geo_url = format!(
                "https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language=zh&format=json",
                urlencode(city)
            );
            let geo: Value = client
                .get(&geo_url)
                .timeout(Duration::from_secs(12))
                .send()
                .await
                .map_err(|e| format!("地理编码请求失败：{}", e))?
                .json()
                .await
                .map_err(|e| format!("地理编码响应无效：{}", e))?;
            let loc = &geo["results"][0];
            if loc.is_null() {
                return Err(format!("没有找到城市「{}」", city));
            }
            let (lat, lon) = (loc["latitude"].as_f64().unwrap_or(0.0), loc["longitude"].as_f64().unwrap_or(0.0));
            let label = loc["name"].as_str().unwrap_or(city);
            let url = format!(
                "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&current=temperature_2m,relative_humidity_2m,weather_code,wind_speed_10m&timezone=auto",
                lat, lon
            );
            let j: Value = client
                .get(&url)
                .timeout(Duration::from_secs(12))
                .send()
                .await
                .map_err(|e| format!("天气请求失败：{}", e))?
                .json()
                .await
                .map_err(|e| format!("天气响应无效：{}", e))?;
            let cur = &j["current"];
            let temp = cur["temperature_2m"].as_f64().unwrap_or(0.0);
            let hum = cur["relative_humidity_2m"].as_f64().unwrap_or(0.0);
            let wind = cur["wind_speed_10m"].as_f64().unwrap_or(0.0);
            let code = cur["weather_code"].as_i64().unwrap_or(-1);
            Ok(json!({
                "city": label,
                "weather": weather_text(code),
                "temperature_c": temp,
                "humidity": hum,
                "wind_kmh": wind,
                "summary": format!("{}：{}，{}°C，湿度 {}%，风速 {} km/h", label, weather_text(code), temp, hum, wind)
            }))
        }
        "web_search" => {
            let q = args["query"].as_str().unwrap_or("").trim();
            if q.is_empty() {
                return Err("缺少搜索关键词".into());
            }
            let client = client_for(app, conf)?;
            let url = format!("https://html.duckduckgo.com/html/?q={}", urlencode(q));
            let body = client
                .get(&url)
                .header("user-agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) DeskPet/2.0")
                .timeout(Duration::from_secs(12))
                .send()
                .await
                .map_err(|e| format!("搜索请求失败：{}", e))?
                .text()
                .await
                .map_err(|e| format!("搜索结果读取失败：{}", e))?;
            let mut results: Vec<Value> = vec![];
            for chunk in body.split("result__a").skip(1) {
                if results.len() >= 5 {
                    break;
                }
                let href = chunk
                    .split("href=\"")
                    .nth(1)
                    .and_then(|s| s.split('"').next())
                    .unwrap_or("");
                let title = chunk
                    .split('>')
                    .nth(1)
                    .and_then(|s| s.split("</a>").next())
                    .map(html_unescape)
                    .unwrap_or_default();
                if href.starts_with("http") && !title.trim().is_empty() {
                    results.push(json!({"title": title.trim(), "url": href}));
                }
            }
            Ok(json!({"query": q, "count": results.len(), "results": results}))
        }
        _ => Err(format!("未知工具：{}", name)),
    }
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

// ================= 工具调用增量解析（OpenAI SSE / Ollama NDJSON） =================

#[derive(Default)]
struct ToolAcc {
    map: std::collections::BTreeMap<i64, ToolCall>,
}

struct ToolCall {
    id: String,
    name: String,
    args: String,
}

impl ToolAcc {
    fn push_openai(&mut self, deltas: &Value) {
        let Some(arr) = deltas.as_array() else { return };
        for d in arr {
            let idx = d["index"].as_i64().unwrap_or(0);
            let e = self.map.entry(idx).or_insert_with(|| ToolCall {
                id: String::new(),
                name: String::new(),
                args: String::new(),
            });
            if let Some(id) = d["id"].as_str() {
                if !id.is_empty() {
                    e.id = id.to_string();
                }
            }
            if let Some(n) = d["function"]["name"].as_str() {
                if !n.is_empty() && !e.name.contains(n) {
                    e.name.push_str(n);
                }
            }
            if let Some(a) = d["function"]["arguments"].as_str() {
                e.args.push_str(a);
            }
        }
    }

    fn push_ollama(&mut self, calls: &Value) {
        let Some(arr) = calls.as_array() else { return };
        for (i, c) in arr.iter().enumerate() {
            let idx = i as i64;
            let e = self.map.entry(idx).or_insert_with(|| ToolCall {
                id: format!("ollama-{}-{}", now_ms(), i),
                name: String::new(),
                args: String::new(),
            });
            if e.name.is_empty() {
                e.name = c["function"]["name"].as_str().unwrap_or("").to_string();
            }
            let a = &c["function"]["arguments"];
            e.args = if let Some(s) = a.as_str() {
                s.to_string()
            } else if a.is_object() {
                a.to_string()
            } else {
                String::new()
            };
        }
    }

    fn into_calls_snapshot(&self) -> Vec<&ToolCall> {
        self.map.values().filter(|c| !c.name.trim().is_empty()).collect()
    }

    fn into_calls(self) -> Vec<ToolCall> {
        self.map
            .into_values()
            .filter(|c| !c.name.trim().is_empty())
            .collect()
    }
}

fn sse_tool_deltas(line: &str) -> Option<Value> {
    let payload = line.strip_prefix("data:")?.trim();
    if payload.is_empty() || payload == "[DONE]" {
        return None;
    }
    let j: Value = serde_json::from_str(payload).ok()?;
    let tc = &j["choices"][0]["delta"]["tool_calls"];
    if tc.is_array() {
        Some(tc.clone())
    } else {
        None
    }
}

fn ollama_tool_calls(line: &str) -> Option<Value> {
    let j: Value = serde_json::from_str(line).ok()?;
    let tc = &j["message"]["tool_calls"];
    if tc.is_array() {
        Some(tc.clone())
    } else {
        None
    }
}

fn nonstream_tool_calls(j: &Value) -> Option<Value> {
    let tc = if j["choices"][0]["message"]["tool_calls"].is_array() {
        j["choices"][0]["message"]["tool_calls"].clone()
    } else {
        j["message"]["tool_calls"].clone()
    };
    if tc.is_array() {
        Some(tc)
    } else {
        None
    }
}

fn tool_call_args(c: &ToolCall) -> Value {
    serde_json::from_str(&c.args).unwrap_or_else(|_| json!({}))
}

// ================= 聊天流式（主进程，FR-MDL-013） =================

#[derive(serde::Deserialize, Clone, Default)]
struct ChatMsg {
    role: String,
    content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(serde::Deserialize)]
struct ChatArgs {
    #[serde(rename = "providerId")]
    provider_id: String,
    messages: Vec<ChatMsg>,
}

#[derive(Clone)]
struct ProvConf {
    ptype: String,
    base: String,
    model: String,
    key: String,
    headers_raw: String,
    proxy: String,
    proxy_type: String,
    temp: f64,
    top_p: f64,
    max_tokens: i64,
    ctx_tokens: i64,
    timeout: i64,
    retry: i64,
    stream: bool,
    // Ollama 原生协议标记：/v1（OpenAI 兼容层）无法传 num_ctx，会导致服务端按
    // OLLAMA_CONTEXT_LENGTH（常见 131072）或模型原生 262144 上下文分配 KV cache，
    // 在内存紧张的机器上与视觉投影层叠加后直接 OOM。
    ollama: bool,
}

// 锁中毒防护：任一持锁线程 panic 后应用仍可继续运行（NFR-CON-003 单点异常不得导致进程崩溃）
// 请求是否已被用户停止，或已被更新的一轮请求取代
fn chat_aborted(app: &AppHandle, seq: u64) -> bool {
    let ctx = app.state::<AppCtx>();
    ctx.stop.load(Ordering::SeqCst)
        || ctx.chat_cancelled.load(Ordering::SeqCst)
        || ctx.chat_seq.load(Ordering::SeqCst) != seq
}

fn bump_chat_seq(app: &AppHandle) -> u64 {
    let ctx = app.state::<AppCtx>();
    let n = ctx.chat_seq.fetch_add(1, Ordering::SeqCst) + 1;
    ctx.chat_cancelled.store(false, Ordering::SeqCst);
    ctx.stop.store(false, Ordering::SeqCst);
    n
}

fn state_lock(ctx: &AppCtx) -> std::sync::MutexGuard<'_, Value> {
    ctx.state.lock().unwrap_or_else(|e| e.into_inner())
}

fn resolve_provider(app: &AppHandle, id: &str) -> Result<ProvConf, String> {
    let ctx = app.state::<AppCtx>();
    let st = state_lock(&ctx);
    let providers = st["providers"].as_array().ok_or("providers 数据异常")?;
    let p = providers
        .iter()
        .find(|p| p["id"].as_str() == Some(id))
        .ok_or_else(|| format!("供应商 {} 不存在", id))?;
    let params = &p["params"];
    let base = p["baseUrl"].as_str().unwrap_or("").to_string();
    Ok(ProvConf {
        ptype: p["type"].as_str().unwrap_or("openai").to_string(),
        ollama: is_ollama_endpoint(&base),
        base,
        model: p["model"].as_str().unwrap_or("").to_string(),
        key: key_get(id).unwrap_or_default(),
        headers_raw: p["headers"].as_str().unwrap_or("").to_string(),
        proxy: p["proxy"].as_str().unwrap_or("").to_string(),
        proxy_type: p["proxyType"].as_str().unwrap_or("auto").to_string(),
        temp: params["temp"].as_f64().unwrap_or(0.8),
        top_p: params["topP"].as_f64().unwrap_or(1.0),
        max_tokens: params["maxTokens"].as_i64().unwrap_or(1024),
        ctx_tokens: params["ctxTokens"].as_i64().unwrap_or(8000).max(512),
        timeout: params["timeout"].as_i64().unwrap_or(30).clamp(5, 120),
        retry: params["retry"].as_i64().unwrap_or(2).clamp(0, 5),
        stream: params["stream"].as_bool().unwrap_or(true),
    })
}

fn join_url(base: &str, path: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    format!("{}{}", b, path)
}

// 应用内 HTTP / SOCKS5 代理（FR-MDL-008）已于 SRS v1.2 移出产品范围：设置页不提供输入入口，
// 普通用户请求直接复用应用级客户端，遵循操作系统与 reqwest 的环境变量代理设置。
// 这里仅保留对历史数据中 proxy / proxyType 字段的兼容读取，避免旧配置导致请求失败或迁移丢失；
// 不新增入口、不写入默认值（见默认状态与 state_save 白名单）。
// 未配置时复用应用级客户端；配置后按代理类型构建独立客户端（reqwest socks feature）。
fn client_for(app: &AppHandle, conf: &ProvConf) -> Result<reqwest::Client, String> {
    let proxy = conf.proxy.trim();
    if proxy.is_empty() {
        return Ok(app.state::<AppCtx>().http.clone());
    }
    let builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(15));
    let ptype = conf.proxy_type.trim().to_lowercase();
    let p = if ptype == "http" || ptype == "https" {
        reqwest::Proxy::http(proxy).map_err(|e| format!("HTTP 代理配置无效：{}", e))?
    } else if ptype == "socks5" || ptype == "socks5h" || proxy.to_lowercase().starts_with("socks5") {
        reqwest::Proxy::all(proxy).map_err(|e| format!("SOCKS5 代理配置无效：{}", e))?
    } else {
        reqwest::Proxy::all(proxy).map_err(|e| format!("代理配置无效：{}", e))?
    };
    builder
        .proxy(p)
        .build()
        .map_err(|e| format!("代理客户端构建失败：{}", e))
}

fn is_azure_endpoint(base: &str) -> bool {
    base.to_lowercase().contains(".openai.azure.com")
}

// 识别本地/远程 Ollama：默认端口 11434、主机名含 ollama、或 BaseURL 已带 /api 路径。
// 命中后改用原生 /api/chat，才能显式传 options.num_ctx（OpenAI 兼容层会忽略该字段）。
fn is_ollama_endpoint(base: &str) -> bool {
    let b = base.trim();
    if b.is_empty() {
        return false;
    }
    match reqwest::Url::parse(b) {
        Ok(u) => {
            if u.port() == Some(11434) {
                return true;
            }
            let host = u.host_str().unwrap_or("").to_lowercase();
            if host.contains("ollama") {
                return true;
            }
            let path = u.path().trim_end_matches('/').to_lowercase();
            path.ends_with("/api") || path.contains("/api/")
        }
        Err(_) => false,
    }
}

// http://host:11434/v1 → http://host:11434（去掉 OpenAI 兼容层后缀）
fn ollama_root(base: &str) -> String {
    let mut b = base.trim().trim_end_matches('/').to_string();
    for suf in ["/v1", "/api"] {
        if b.to_lowercase().ends_with(suf) {
            b.truncate(b.len() - suf.len());
            b = b.trim_end_matches('/').to_string();
        }
    }
    b
}

fn ollama_chat_url(base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    if b.to_lowercase().ends_with("/api/chat") {
        return b.to_string();
    }
    format!("{}/api/chat", ollama_root(base))
}

// Ollama 的 num_ctx 上限：过大的上下文会在加载时把 KV cache 撑爆内存（默认 32K 足够桌面宠物对话）
fn effective_ctx_tokens(conf: &ProvConf) -> i64 {
    if conf.ollama {
        conf.ctx_tokens.clamp(512, 32768)
    } else {
        conf.ctx_tokens
    }
}

// Azure OpenAI 需要 api-version 查询参数；用户填写的 BaseURL 可能已带部署路径
fn azure_url(base: &str, path: &str) -> String {
    let b = base.trim();
    let mut url = if b.trim_end_matches('/').contains("/chat/completions") {
        b.trim_end_matches('/').to_string()
    } else {
        join_url(b, path)
    };
    if !url.contains("api-version=") {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str("api-version=2024-02-01");
    }
    url
}

fn apply_custom_headers(headers: &mut reqwest::header::HeaderMap, raw: &str) {
    if raw.trim().is_empty() {
        return;
    }
    if let Ok(map) = serde_json::from_str::<serde_json::Map<String, Value>>(raw) {
        for (k, v) in map {
            if let Some(vs) = v.as_str() {
                if let (Ok(name), Ok(val)) = (
                    reqwest::header::HeaderName::from_bytes(k.to_lowercase().as_bytes()),
                    reqwest::header::HeaderValue::from_str(vs),
                ) {
                    headers.insert(name, val);
                }
            }
        }
    }
}

// Key 转请求头：含非法字符时返回错误而非 panic（修复：粘贴异常 Key 导致进程崩溃）
fn key_header(conf: &ProvConf, openai_bearer: bool) -> Result<Option<reqwest::header::HeaderValue>, String> {
    if conf.key.is_empty() {
        return Ok(None);
    }
    let raw = if openai_bearer {
        format!("Bearer {}", conf.key)
    } else {
        conf.key.clone()
    };
    match raw.parse() {
        Ok(v) => Ok(Some(v)),
        Err(_) => Err("API Key 含非法字符（请检查是否混入空格/换行/中文）".to_string()),
    }
}

fn openai_messages(messages: &[ChatMsg]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| {
            let mut o = json!({"role": m.role, "content": m.content});
            if let Some(tc) = &m.tool_calls {
                o["tool_calls"] = tc.clone();
            }
            // OpenAI 协议不允许 assistant 消息 content 为 null 且同时含 tool_calls 时缺省字段
            if m.role == "assistant" && m.content.is_empty() && m.tool_calls.is_some() {
                o["content"] = Value::Null;
            }
            if let Some(id) = &m.tool_call_id {
                o["tool_call_id"] = json!(id);
            }
            if let Some(n) = &m.name {
                o["name"] = json!(n);
                o["tool_name"] = json!(n);
            }
            o
        })
        .collect()
}

// Anthropic：tool_use / tool_result 必须以 content block 形式出现（FR-TOOL-001）
fn anthropic_block(m: &ChatMsg) -> Vec<Value> {
    if m.role == "assistant" {
        if let Some(calls) = &m.tool_calls {
            return calls
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|c| {
                            json!({
                                "type": "tool_use",
                                "id": c["id"].as_str().unwrap_or(""),
                                "name": c["name"].as_str().unwrap_or(""),
                                "input": c["input"].clone(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
    }
    if m.role == "tool" {
        return vec![json!({
            "type": "tool_result",
            "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
            "content": m.content,
        })];
    }
    vec![]
}

// Gemini：functionCall / functionResponse 同样只能出现在 parts 里
fn gemini_parts(m: &ChatMsg) -> Vec<Value> {
    if m.role == "tool" {
        return vec![json!({
            "functionResponse": {
                "name": m.name.clone().unwrap_or_default(),
                "response": serde_json::from_str::<Value>(&m.content).unwrap_or_else(|_| json!({"result": m.content})),
            }
        })];
    }
    if m.role == "assistant" {
        if let Some(calls) = &m.tool_calls {
            return calls
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|c| json!({"functionCall": {"name": c["name"], "args": c["input"]}}))
                        .collect()
                })
                .unwrap_or_default();
        }
    }
    if m.content.is_empty() {
        vec![]
    } else {
        vec![json!({"text": m.content})]
    }
}

fn build_request(
    app: &AppHandle,
    conf: &ProvConf,
    messages: &[ChatMsg],
    tools: Option<&Value>,
) -> Result<reqwest::RequestBuilder, String> {
    let client = client_for(app, conf)?;
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("content-type", "application/json".parse().unwrap());
    let url;
    let mut body;
    match conf.ptype.as_str() {
        "anthropic" => {
            url = if conf.base.trim_end_matches('/').ends_with("/messages") {
                conf.base.trim_end_matches('/').to_string()
            } else {
                join_url(&conf.base, "/messages")
            };
            if let Some(v) = key_header(conf, false)? {
                headers.insert("x-api-key", v);
            }
            headers.insert("anthropic-version", "2023-06-01".parse().unwrap());
            let mut sys = String::new();
            // (role, 纯文本片段, 结构化 content blocks)；含工具调用时走 blocks 形式
            let mut convo: Vec<(String, String, Vec<Value>)> = vec![];
            for m in messages {
                if m.role == "system" {
                    sys.push_str(&m.content);
                    sys.push('\n');
                    continue;
                }
                let block = anthropic_block(m);
                let role = if m.role == "assistant" { "assistant" } else { "user" };
                if let Some(last) = convo.last_mut() {
                    if last.0 == role {
                        if !m.content.is_empty() {
                            last.1.push('\n');
                            last.1.push_str(&m.content);
                        }
                        last.2.extend(block);
                        continue;
                    }
                }
                convo.push((role.to_string(), m.content.clone(), block));
            }
            while convo.first().map(|m| m.0 != "user").unwrap_or(false) {
                convo.remove(0);
            }
            let msgs: Vec<Value> = convo
                .into_iter()
                .map(|(r, c, blocks)| {
                    if blocks.is_empty() {
                        json!({"role": r, "content": c})
                    } else {
                        json!({"role": r, "content": blocks})
                    }
                })
                .collect();
            body = json!({
                "model": conf.model,
                "system": if sys.is_empty() { Value::Null } else { json!(sys.trim()) },
                "messages": msgs,
                "max_tokens": conf.max_tokens,
                "temperature": conf.temp,
                "top_p": conf.top_p,
                "stream": conf.stream
            });
        }
        "gemini" => {
            let method = if conf.stream { ":streamGenerateContent?alt=sse" } else { ":generateContent" };
            url = join_url(&conf.base, &format!("/models/{}{}", conf.model, method));
            if let Some(v) = key_header(conf, false)? {
                headers.insert("x-goog-api-key", v);
            }
            let mut sys = String::new();
            let mut contents: Vec<Value> = vec![];
            for m in messages {
                if m.role == "system" {
                    sys.push_str(&m.content);
                    sys.push('\n');
                } else {
                    let role = if m.role == "assistant" { "model" } else { "user" };
                    let parts = gemini_parts(m);
                    if let Some(last) = contents.last_mut() {
                        if last["role"].as_str() == Some(role) {
                            let arr = last["parts"].as_array_mut().unwrap();
                            for p in parts {
                                arr.push(p);
                            }
                            continue;
                        }
                    }
                    contents.push(json!({"role": role, "parts": parts}));
                }
            }
            while contents.first().map(|c| c["role"].as_str() != Some("user")).unwrap_or(false) {
                contents.remove(0);
            }
            body = json!({
                "contents": contents,
                "systemInstruction": if sys.is_empty() { Value::Null } else { json!({"parts": [{"text": sys.trim()}]}) },
                "generationConfig": {
                    "temperature": conf.temp,
                    "topP": conf.top_p,
                    "maxOutputTokens": conf.max_tokens
                }
            });
        }
        _ => {
            let azure = is_azure_endpoint(&conf.base);
            let msgs = openai_messages(messages);
            if conf.ollama && !azure && !conf.base.trim_end_matches('/').ends_with("/chat/completions") {
                // 原生 Ollama：显式限制 num_ctx（KV cache 上限）与 num_predict，
                // 并关闭思考模式，避免 262144 原生上下文 + 视觉投影层把内存撑爆
                url = ollama_chat_url(&conf.base);
                if let Some(v) = key_header(conf, true)? {
                    headers.insert("authorization", v);
                }
                body = json!({
                    "model": conf.model,
                    "messages": msgs,
                    "stream": conf.stream,
                    "keep_alive": "10m",
                    "think": false,
                    "options": {
                        "num_ctx": effective_ctx_tokens(conf),
                        "num_predict": conf.max_tokens,
                        "temperature": conf.temp,
                        "top_p": conf.top_p
                    }
                });
            } else {
                url = if azure {
                    azure_url(&conf.base, "/chat/completions")
                } else if conf.base.trim_end_matches('/').ends_with("/chat/completions") {
                    conf.base.trim_end_matches('/').to_string()
                } else {
                    join_url(&conf.base, "/chat/completions")
                };
                if azure {
                    // Azure OpenAI 使用 api-key 头，Bearer 仅适用于 Entra ID 令牌
                    if let Some(v) = key_header(conf, false)? {
                        headers.insert("api-key", v);
                    }
                } else if let Some(v) = key_header(conf, true)? {
                    headers.insert("authorization", v);
                }
                body = json!({
                    "model": conf.model,
                    "messages": msgs,
                    "temperature": conf.temp,
                    "top_p": conf.top_p,
                    "max_tokens": conf.max_tokens,
                    "stream": conf.stream
                });
            }
        }
    }
    apply_custom_headers(&mut headers, &conf.headers_raw);
    // FR-TOOL-001：工具定义按协议注入；tool_choice 由服务端决定何时调用
    if let Some(t) = tools {
        if t.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            body["tools"] = t.clone();
            if conf.ptype != "anthropic" && conf.ptype != "gemini" {
                body["tool_choice"] = json!("auto");
            }
        }
    }
    Ok(client.post(&url).headers(headers).json(&body))
}

fn sse_delta(ptype: &str, line: &str) -> Option<String> {
    let payload = line.strip_prefix("data:")?.trim();
    if payload.is_empty() || payload == "[DONE]" {
        return None;
    }
    let j: Value = serde_json::from_str(payload).ok()?;
    match ptype {
        "anthropic" => {
            if j["type"].as_str() == Some("content_block_delta") {
                j["delta"]["text"].as_str().map(|s| s.to_string())
            } else {
                None
            }
        }
        "gemini" => {
            let parts = j["candidates"][0]["content"]["parts"].as_array()?;
            let t: String = parts.iter().filter_map(|p| p["text"].as_str()).collect();
            if t.is_empty() { None } else { Some(t) }
        }
        _ => j["choices"][0]["delta"]["content"].as_str().map(|s| s.to_string()),
    }
}

fn full_text(ptype: &str, j: &Value) -> String {
    match ptype {
        "anthropic" => j["content"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|c| c["type"].as_str() == Some("text"))
                    .filter_map(|c| c["text"].as_str())
                    .collect::<String>()
            })
            .unwrap_or_default(),
        "gemini" => j["candidates"][0]["content"]["parts"]
            .as_array()
            .map(|a| a.iter().filter_map(|p| p["text"].as_str()).collect::<String>())
            .unwrap_or_default(),
        _ => j["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string(),
    }
}

// ================= Ollama 原生协议（/api/chat，NDJSON） =================

fn ollama_delta(line: &str) -> Option<String> {
    let j: Value = serde_json::from_str(line).ok()?;
    let t = j["message"]["content"]
        .as_str()
        .or_else(|| j["response"].as_str())
        .unwrap_or("");
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn ollama_line_error(line: &str) -> Option<String> {
    let j: Value = serde_json::from_str(line).ok()?;
    j["error"].as_str().map(|s| s.to_string())
}

fn ollama_text(j: &Value) -> String {
    j["message"]["content"]
        .as_str()
        .or_else(|| j["response"].as_str())
        .unwrap_or("")
        .to_string()
}

// 本地模型加载 OOM：Ollama 会在 500 响应里原样带回 llama-server 的启动错误
fn is_local_oom(msg: &str) -> bool {
    let l = msg.to_lowercase();
    [
        "out-of-memory",
        "out of memory",
        "failed to allocate",
        "ggml_assert",
        "llama-server startup failed",
        "terminateprocess",
        "内存不足",
    ]
    .iter()
    .any(|k| l.contains(k))
}

// 仅当确实是 OOM 时才附上本地模型的排障建议，其它错误（模型不存在等）原样透出
fn ollama_error_text(model: &str, err: &str) -> String {
    if is_local_oom(err) {
        local_oom_hint(model, err)
    } else {
        err.to_string()
    }
}

fn local_oom_hint(model: &str, detail: &str) -> String {
    format!(
        "本地模型「{m}」加载失败：内存不足（Ollama 启动 llama-server 时无法分配内存）。\n\
         这是 Ollama 在加载模型时系统可用内存不够，不是 DeskPet 的请求格式问题。可依次尝试：\n\
         ① 关闭其他占用内存较多的程序后重试；\n\
         ② 设置 → 模型 → 该供应商：把「上下文 Token 上限」调到 4096 或更低（决定 KV cache 大小）；\n\
         ③ 换更小的模型；qwen3.5 等视觉模型即使纯文本对话也要额外加载 600MB+ 图像投影层；\n\
         ④ 终端执行 ollama stop {m} 释放已加载模型，或重启 Ollama 服务。\n\n\
         原始错误：{d}",
        m = model,
        d = detail
    )
}

fn err_message(body: &str) -> String {
    if let Ok(j) = serde_json::from_str::<Value>(body) {
        let candidates: [&str; 4] = ["/error/message", "/error/msg", "/message", "/msg"];
        for path in candidates {
            if let Some(s) = j.pointer(path).and_then(|v| v.as_str()) {
                return s.to_string();
            }
        }
    }
    let b: String = body.chars().take(140).collect();
    if b.trim().is_empty() { "未知错误".into() } else { b }
}

fn retry_after_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn is_context_too_long(msg: &str) -> bool {
    let l = msg.to_lowercase();
    [
        "context length",
        "context_length",
        "maximum context",
        "context window",
        "too many tokens",
        "token limit",
        "reduce the length",
        "上下文长度",
        "上下文超",
        "超出最大",
    ]
    .iter()
    .any(|k| l.contains(k))
}

// FR-MDL-012：上下文超长时自动裁剪较早消息（保留全部 system 消息）后重试
fn trim_context(messages: &mut Vec<ChatMsg>) -> bool {
    let mut removed = 0;
    let mut i = 0;
    while i < messages.len() && removed < 2 {
        if messages[i].role != "system" {
            messages.remove(i);
            removed += 1;
        } else {
            i += 1;
        }
    }
    removed > 0
}

// 粗粒度 token 估算：CJK 约 1 字 1 token，其余约 4 字符 1 token
fn est_tokens(s: &str) -> i64 {
    let mut cjk = 0i64;
    let mut other = 0i64;
    for c in s.chars() {
        let u = c as u32;
        if (0x2e80..=0x9fff).contains(&u) || (0xff00..=0xffef).contains(&u) {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    cjk + (other + 3) / 4
}

// 发送前按 ctxTokens 预算裁剪（保留 system 与最近消息），与前端双重保险
fn trim_to_budget(messages: &mut Vec<ChatMsg>, budget: i64) -> bool {
    let total = |ms: &Vec<ChatMsg>| ms.iter().map(|m| est_tokens(&m.content)).sum::<i64>();
    let mut trimmed = false;
    while messages.len() > 1 && total(messages) > budget {
        match messages.iter().position(|m| m.role != "system") {
            Some(idx) => {
                messages.remove(idx);
                trimmed = true;
            }
            None => break,
        }
    }
    trimmed
}

fn net_error_msg(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "连接超时：请检查网络或在模型参数中调大超时时间".into()
    } else if e.is_connect() {
        "无法连接到服务地址：请检查 BaseURL 与网络（本地服务请确认已启动）".into()
    } else {
        format!("网络错误：{}", e)
    }
}

fn host_of(base: &str) -> String {
    reqwest::Url::parse(base.trim())
        .ok()
        .and_then(|u| u.host_str().map(|s| s.to_string()))
        .unwrap_or_else(|| "invalid-url".into())
}

// NFR-SEC-003 / 3.2.4：出站记录只写域名与状态，绝不写密钥、请求头或请求体。
// v1.2 起隐私页不再提供逐请求审计表（SRS v1.2 已移出产品范围），
// 这里改为写入脱敏的本地 JSON Lines 日志，排障时可直接查看 deskpet.log。
fn record_outbound(
    app: &AppHandle,
    host: &str,
    ptype: &str,
    model: &str,
    status: Option<u16>,
    ok: bool,
    latency_ms: u64,
    attempt: i64,
) {
    let msg = json!({
        "host": host,
        "type": ptype,
        "model": model,
        "status": status,
        "ok": ok,
        "latency": latency_ms,
        "attempt": attempt,
    })
    .to_string();
    log_event(app, if ok { "info" } else { "warn" }, "outbound", &msg);
}

// 一次请求的流式结果：正文增量已通过事件推给气泡，这里只回传工具调用。
struct TurnOutcome {
    text: String,
    calls: Vec<ToolCall>,
}

// FR-TOOL-001/004 与 FR-MDL-009/010/011/012：单轮请求 + 重试/裁剪 + 流式解析。
// 工具调用循环在 run_chat 中完成，本函数只负责「发出一次请求并读完响应」。
#[allow(clippy::too_many_arguments)]
async fn run_turn(
    app: &AppHandle,
    seq: u64,
    conf: &ProvConf,
    messages: &mut Vec<ChatMsg>,
    tools: Option<&Value>,
) -> Result<TurnOutcome, (Option<u16>, String, Option<u64>)> {
    let emit_notice = |msg: String| {
        let _ = app.emit_to("bubble", "chat-notice", json!({"message": msg}));
    };
    let want_stream = conf.stream;
    let host = host_of(&conf.base);
    // FR-MDL-012：发送前按供应商 ctxTokens 预算裁剪，预留输出空间
    let ctx_budget = effective_ctx_tokens(conf);
    let budget = (ctx_budget - conf.max_tokens).max(256);
    if trim_to_budget(messages, budget) {
        emit_notice(format!("上下文超出 {} tokens 预算，已自动裁剪较早消息", ctx_budget));
    }
    let mut attempt: i64 = 0;
    let mut trims = 0;
    loop {
        if chat_aborted(app, seq) {
            return Err((None, "__stopped__".into(), None));
        }
        let rb = match build_request(app, conf, messages, tools) {
            Ok(rb) => rb,
            Err(e) => return Err((None, e, None)),
        };
        let t0 = std::time::Instant::now();
        // FR-MDL-009：超时参数作用于建连/首字节；流式阶段另用空闲超时
        let sent = tokio::time::timeout(Duration::from_secs(conf.timeout as u64), rb.send()).await;
        let resp = match sent {
            Err(_) => {
                record_outbound(app, &host, &conf.ptype, &conf.model, None, false, t0.elapsed().as_millis() as u64, attempt);
                if attempt < conf.retry {
                    attempt += 1;
                    emit_notice(format!("连接超时，正在重试（{}/{}）…", attempt, conf.retry));
                    tokio::time::sleep(Duration::from_millis(300u64 << attempt.min(3))).await;
                    continue;
                }
                return Err((None, "连接超时：请检查网络或在模型参数中调大超时时间".into(), None));
            }
            Ok(Err(e)) => {
                record_outbound(app, &host, &conf.ptype, &conf.model, None, false, t0.elapsed().as_millis() as u64, attempt);
                let msg = net_error_msg(&e);
                if attempt < conf.retry {
                    attempt += 1;
                    emit_notice(format!("{}，正在重试（{}/{}）…", msg, attempt, conf.retry));
                    tokio::time::sleep(Duration::from_millis(300u64 << attempt.min(3))).await;
                    continue;
                }
                return Err((None, msg, None));
            }
            Ok(Ok(r)) => r,
        };
        let status_code = resp.status();
        let latency = t0.elapsed().as_millis() as u64;
        if !status_code.is_success() {
            let retry_after = retry_after_secs(resp.headers());
            let body = resp.text().await.unwrap_or_default();
            let mut msg = err_message(&body);
            record_outbound(app, &host, &conf.ptype, &conf.model, Some(status_code.as_u16()), false, latency, attempt);
            // 本地模型 OOM：重试只会再次拉起一个失败的 llama-server，直接给出可操作建议
            if is_local_oom(&msg) || is_local_oom(&body) {
                msg = local_oom_hint(&conf.model, &msg);
                return Err((Some(status_code.as_u16()), msg, None));
            }
            // 上下文超长：自动裁剪较早消息并重试（最多 2 次）
            if status_code.as_u16() == 400 && is_context_too_long(&msg) && trims < 2 {
                if trim_context(messages) {
                    trims += 1;
                    emit_notice("上下文超长，已自动裁剪较早消息并重试…".into());
                    continue;
                }
            }
            // 5xx 自动重试；429 按规范显示倒计时，不自动重试
            if status_code.is_server_error() && attempt < conf.retry {
                attempt += 1;
                emit_notice(format!("服务端错误（{}），正在重试（{}/{}）…", status_code.as_u16(), attempt, conf.retry));
                tokio::time::sleep(Duration::from_millis(300u64 << attempt.min(3))).await;
                continue;
            }
            return Err((Some(status_code.as_u16()), msg, retry_after));
        }
        record_outbound(app, &host, &conf.ptype, &conf.model, Some(status_code.as_u16()), true, latency, attempt);
        if chat_aborted(app, seq) {
            return Err((None, "__stopped__".into(), None));
        }
        let is_sse = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(|c| c.contains("event-stream"))
            .unwrap_or(false);
        let idle = Duration::from_secs(((conf.timeout * 2).clamp(30, 240)) as u64);
        let ptype = conf.ptype.clone();
        let native_ollama = conf.ollama && !conf.base.trim_end_matches('/').ends_with("/chat/completions");
        let mut text = String::new();
        let mut acc = ToolAcc::default();
        if native_ollama {
            // Ollama 原生 /api/chat：流式为 NDJSON（每行一个 JSON），非流式为单个 JSON
            let is_ndjson = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .map(|c| c.contains("ndjson"))
                .unwrap_or(want_stream);
            if want_stream && is_ndjson {
                use futures_util::StreamExt;
                let mut stream = resp.bytes_stream();
                let mut buf = String::new();
                loop {
                    if chat_aborted(app, seq) {
                        return Err((None, "__stopped__".into(), None));
                    }
                    let next = match tokio::time::timeout(idle, stream.next()).await {
                        Err(_) => return Err((None, "流式响应超时（长时间无数据）".into(), None)),
                        Ok(None) => break,
                        Ok(Some(Err(e))) => return Err((None, format!("流中断：{}", e), None)),
                        Ok(Some(Ok(bytes))) => bytes,
                    };
                    buf.push_str(&String::from_utf8_lossy(&next));
                    while let Some(idx) = buf.find('\n') {
                        let line: String = buf.drain(..=idx).collect();
                        let line = line.trim();
                        if line.is_empty() {
                            continue;
                        }
                        if let Some(err) = ollama_line_error(line) {
                            return Err((Some(status_code.as_u16()), ollama_error_text(&conf.model, &err), None));
                        }
                        if let Some(tc) = ollama_tool_calls(line) {
                            acc.push_ollama(&tc);
                        }
                        if let Some(t) = ollama_delta(line) {
                            let _ = app.emit_to("bubble", "chat-delta", json!({"text": t}));
                            text.push_str(&t);
                        }
                    }
                }
                let rest = buf.trim().to_string();
                if let Some(err) = ollama_line_error(&rest) {
                    return Err((Some(status_code.as_u16()), ollama_error_text(&conf.model, &err), None));
                }
                if let Some(tc) = ollama_tool_calls(&rest) {
                    acc.push_ollama(&tc);
                }
                if let Some(t) = ollama_delta(&rest) {
                    let _ = app.emit_to("bubble", "chat-delta", json!({"text": t}));
                    text.push_str(&t);
                }
            } else {
                let body = match resp.text().await {
                    Ok(b) => b,
                    Err(e) => return Err((None, format!("读取响应失败：{}", e), None)),
                };
                let j: Value = match serde_json::from_str(&body) {
                    Ok(j) => j,
                    Err(_) => return Err((Some(status_code.as_u16()), "Ollama 返回的不是合法 JSON".into(), None)),
                };
                if let Some(err) = j["error"].as_str() {
                    return Err((Some(status_code.as_u16()), ollama_error_text(&conf.model, err), None));
                }
                if let Some(tc) = j["message"]["tool_calls"].as_array() {
                    acc.push_ollama(&Value::Array(tc.clone()));
                }
                text = ollama_text(&j);
                if text.is_empty() && acc.into_calls_snapshot().is_empty() {
                    return Err((
                        Some(status_code.as_u16()),
                        "模型返回空内容（若为思考型模型，可调大 Max Tokens 或改用非思考模型）".into(),
                        None,
                    ));
                }
                if !text.is_empty() {
                    let _ = app.emit_to("bubble", "chat-delta", json!({"text": text}));
                }
                let calls = acc.into_calls();
                return Ok(TurnOutcome { text, calls });
            }
        } else if want_stream && is_sse {
            use futures_util::StreamExt;
            let mut stream = resp.bytes_stream();
            let mut buf = String::new();
            loop {
                if chat_aborted(app, seq) {
                    return Err((None, "__stopped__".into(), None));
                }
                let next = match tokio::time::timeout(idle, stream.next()).await {
                    Err(_) => return Err((None, "流式响应超时（长时间无数据）".into(), None)),
                    Ok(None) => break,
                    Ok(Some(Err(e))) => return Err((None, format!("流中断：{}", e), None)),
                    Ok(Some(Ok(bytes))) => bytes,
                };
                buf.push_str(&String::from_utf8_lossy(&next));
                while let Some(idx) = buf.find('\n') {
                    let line: String = buf.drain(..=idx).collect();
                    let line = line.trim_end();
                    // OpenAI 兼容：工具调用以 delta.tool_calls 增量下发
                    if let Some(tc) = sse_tool_deltas(line) {
                        acc.push_openai(&tc);
                    }
                    if let Some(t) = sse_delta(&ptype, line) {
                        let _ = app.emit_to("bubble", "chat-delta", json!({"text": t}));
                        text.push_str(&t);
                    }
                }
            }
            let rest = buf.trim().to_string();
            if let Some(tc) = sse_tool_deltas(&rest) {
                acc.push_openai(&tc);
            }
            if let Some(t) = sse_delta(&ptype, &rest) {
                let _ = app.emit_to("bubble", "chat-delta", json!({"text": t}));
                text.push_str(&t);
            }
        } else {
            // 非流式 / 供应商不支持流式时自动降级（FR-MDL-011）
            let body = match resp.text().await {
                Ok(b) => b,
                Err(e) => return Err((None, format!("读取响应失败：{}", e), None)),
            };
            let j: Value = match serde_json::from_str(&body) {
                Ok(j) => j,
                Err(_) => return Err((Some(status_code.as_u16()), "响应不是合法 JSON（请检查 BaseURL 是否为 OpenAI 兼容端点）".into(), None)),
            };
            // Gemini 的函数调用在 candidates[0].content.parts[].functionCall
            if ptype == "gemini" {
                if let Some(parts) = j["candidates"][0]["content"]["parts"].as_array() {
                    let calls: Vec<Value> = parts
                        .iter()
                        .filter_map(|p| p.get("functionCall"))
                        .map(|fc| {
                            json!({
                                "function": {
                                    "name": fc["name"].as_str().unwrap_or(""),
                                    "arguments": fc.get("args").cloned().unwrap_or_else(|| json!({})),
                                }
                            })
                        })
                        .collect();
                    if !calls.is_empty() {
                        acc.push_ollama(&Value::Array(calls));
                    }
                }
            } else if let Some(tc) = nonstream_tool_calls(&j) {
                acc.push_openai(&tc);
            }
            text = full_text(&ptype, &j);
            if text.is_empty() && acc.into_calls_snapshot().is_empty() {
                return Err((Some(status_code.as_u16()), "模型返回空内容".into(), None));
            }
            if !text.is_empty() {
                let _ = app.emit_to("bubble", "chat-delta", json!({"text": text}));
            }
            let calls = acc.into_calls();
            return Ok(TurnOutcome { text, calls });
        }
        let calls = acc.into_calls();
        return Ok(TurnOutcome { text, calls });
    }
}

// 工具结果回传给模型的消息体：OpenAI 用 role=tool，Anthropic / Gemini 复用 user 角色（见 build_request）
fn tool_result_msgs(results: &[(String, String, String)]) -> Vec<ChatMsg> {
    results
        .iter()
        .map(|(id, name, content)| ChatMsg {
            role: "tool".into(),
            content: content.clone(),
            tool_calls: None,
            tool_call_id: Some(id.clone()),
            name: Some(name.clone()),
        })
        .collect()
}

async fn run_chat(app: AppHandle, args: ChatArgs) {
    let emit_err = |status: Option<u16>, msg: String, retry_after: Option<u64>| {
        // 用户只看到宠物的话；技术细节只进本地日志，不进入界面。
        let pet_msg = {
            let ctx = app.state::<AppCtx>();
            let st = state_lock(&ctx);
            warm_phrase(&st, "error", "我有点走神了，再说一次好吗？")
        };
        let _ = app.emit_to(
            "bubble",
            "chat-error",
            json!({"status": status, "message": pet_msg, "retryAfter": retry_after}),
        );
        log_event(&app, "error", "chat.error", &format!("status={:?} detail={}", status, msg));
    };
    let conf = match resolve_provider(&app, &args.provider_id) {
        Ok(c) => c,
        Err(e) => return emit_err(None, e, None),
    };
    // 新一轮请求：递增代际。旧请求随后会看到 seq 变化而退出，
    // 不会再出现「停止后旧请求复活、霸占前端 streaming 状态」的死锁。
    let seq = bump_chat_seq(&app);
    // 演示模式（mock）
    if conf.ptype == "mock" {
        let last_user = args.messages.iter().rev().find(|m| m.role == "user").map(|m| m.content.clone()).unwrap_or_default();
        let persona = {
            let ctx = app.state::<AppCtx>();
            let st = state_lock(&ctx);
            st["personas"].as_array()
                .and_then(|a| a.first())
                .and_then(|p| p["name"].as_str())
                .unwrap_or("团子")
                .to_string()
        };
        let reply = mock_reply(&last_user, &persona);
        // 按字符（而非字节）切块：中文/emoji 是多字节，按字节切片会落在非字符边界直接 panic，
        // release 构建 panic="abort" → 整个进程静默退出（v0.2.7 演示模式对话崩溃根因）
        for piece in mock_chunks(&reply) {
            if chat_aborted(&app, seq) {
                let _ = app.emit_to("bubble", "chat-stopped", ());
                return;
            }
            let _ = app.emit_to("bubble", "chat-delta", json!({"text": piece}));
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        let _ = app.emit_to("bubble", "chat-done", ());
        return;
    }
    if conf.base.trim().is_empty() {
        return emit_err(None, "BaseURL 未配置".into(), None);
    }
    // FR-TOOL-001：仅在用户开启工具且供应商协议支持时注入工具定义
    let tools_enabled = {
        let ctx = app.state::<AppCtx>();
        let st = state_lock(&ctx);
        st["settings"]["toolSettings"]["enabled"].as_bool().unwrap_or(true)
            && warm_unlocked(&st, "tools")
    };
    let tool_payload = if tools_enabled && ["openai", "anthropic", "gemini"].contains(&conf.ptype.as_str()) {
        Some(tool_defs(&conf.ptype))
    } else {
        None
    };
    let mut messages = args.messages.clone();
    let max_hops = 4;
    for hop in 0..=max_hops {
        let tools = if hop < max_hops { tool_payload.as_ref() } else { None };
        let outcome = match run_turn(&app, seq, &conf, &mut messages, tools).await {
            Ok(o) => o,
            Err((_, msg, _)) if msg == "__stopped__" => {
                let _ = app.emit_to("bubble", "chat-stopped", ());
                return;
            }
            Err((status, msg, retry_after)) => return emit_err(status, msg, retry_after),
        };
        if outcome.calls.is_empty() {
            let _ = app.emit_to("bubble", "chat-done", ());
            return;
        }
        // FR-TOOL-004：记录 assistant 的工具调用消息，逐个执行后以结构化结果回传
        messages.push(ChatMsg {
            role: "assistant".into(),
            content: outcome.text.clone(),
            tool_calls: Some(tool_calls_payload(&conf.ptype, &outcome.calls)),
            tool_call_id: None,
            name: None,
        });
        let mut results: Vec<(String, String, String)> = vec![];
        for call in outcome.calls.iter() {
            let args_value = tool_call_args(call);
            let _ = app.emit_to("bubble", "tool-pending", json!({"tool": call.name, "label": tool_label(&call.name)}));
            let allowed = request_tool_auth(&app, &call.name, &args_value).await;
            let (ok, payload, summary) = if !allowed {
                (false, json!({"error": "用户未授权该工具"}), "未授权，已跳过".to_string())
            } else if chat_aborted(&app, seq) {
                (false, json!({"error": "用户已停止生成"}), "已停止".to_string())
            } else {
                match execute_tool(&app, &conf, &call.name, &args_value).await {
                    Ok(v) => {
                        let s = tool_result_summary(&call.name, &v);
                        (true, v, s)
                    }
                    Err(e) => (false, json!({"error": e.clone()}), format!("执行失败：{}", e)),
                }
            };
            let _ = app.emit_to(
                "bubble",
                "chat-tool",
                json!({"tool": call.name, "label": tool_label(&call.name), "ok": ok, "summary": summary}),
            );
            results.push((call.id.clone(), call.name.clone(), payload.to_string()));
        }
        messages.extend(tool_result_msgs(&results));
        if hop == max_hops - 1 {
            let _ = app.emit_to("bubble", "chat-notice", json!({"message": "我找得有点多啦，正在整理给你…"}));
        }
    }
    let _ = app.emit_to("bubble", "chat-done", ());
}

// 工具执行结果的一句话摘要（展示在气泡内的工具卡片上，不参与上下文）
fn tool_result_summary(name: &str, v: &Value) -> String {
    let brief = |k: &str| v[k].as_str().map(|s| s.to_string());
    match name {
        "create_reminder" => brief("content")
            .map(|c| format!("已创建提醒：{}", c))
            .unwrap_or_else(|| "已创建提醒".into()),
        "read_clipboard" => format!("读取到 {} 个字符", v["length"].as_i64().unwrap_or(0)),
        "open_url" => format!("已打开 {}", brief("url").unwrap_or_default()),
        "open_app" => format!("已启动 {}", brief("app").unwrap_or_default()),
        "get_weather" => brief("summary").unwrap_or_else(|| "已获取天气".into()),
        "web_search" => format!("找到 {} 条结果", v["count"].as_i64().unwrap_or(0)),
        _ => "已完成".into(),
    }
}

// 演示模式逐字流式：按字符切块（绝不在 UTF-8 多字节序列中间切断）
fn mock_chunks(reply: &str) -> Vec<String> {
    let chars: Vec<char> = reply.chars().collect();
    if chars.is_empty() {
        return vec![];
    }
    let chunk = (chars.len() / 90).max(1);
    chars.chunks(chunk).map(|c| c.iter().collect()).collect()
}

fn mock_reply(last_user: &str, persona: &str) -> String {
    let t = last_user.trim();
    if t.is_empty() {
        return format!("🐾 我在呢，{}陪你待着。", persona);
    }
    if t.contains("记住") || t.contains("喜欢") || t.contains("我叫") {
        return "我记下啦。以后你提起，我会想起来。".into();
    }
    if t.contains("提醒") {
        return "好呀，到点我就来提醒你。你说「先不用」也没关系。".into();
    }
    if t.contains("记忆") || t.contains("记得") {
        return "我记得的都是你愿意告诉我的小事，不会翻旧账。".into();
    }
    if regex_like_contains(t, &["你是谁", "你能做什么", "你会什么", "怎么用", "帮助"]) {
        return format!("我是{}，在这里陪你说话。点我就行，不用先学什么；想让我安静，我也会安静。", persona).into();
    }
    if regex_like_contains(t, &["你好", "您好", "hi", "hello", "嗨", "哈喽"]) {
        return format!("你好呀～我是{}。今天想聊点什么都可以。", persona).into();
    }
    if regex_like_contains(t, &["谢谢", "感谢", "辛苦"]) {
        return "不客气～有需要随时戳我（字面意义上的戳）ฅ".into();
    }
    let cut: String = t.chars().take(36).collect();
    let tails = [
        "这个嘛…我先陪你聊聊，慢慢想。".to_string(),
        format!("「{}」我听到啦。", cut),
        "嗯，我在听，你愿意说多少都行。".to_string(),
    ];
    let idx = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0) as usize)
        % tails.len();
    tails[idx].clone()
}

fn regex_like_contains(t: &str, keys: &[&str]) -> bool {
    let lower = t.to_lowercase();
    keys.iter().any(|k| lower.contains(k))
}

// ================= 皮肤资源外部存储（NFR-PERF-004） =================
// 导入皮肤的图片 / 音效以前以 data URL 完整存进状态，data.json 涨到十几 MB 后，
// 每次 state_load / state_save 都要整份序列化、跨 IPC、复制备份，设置页与宠物窗口明显卡顿。
// 现在把大块资源从状态里摘出来，改存：
//   data.json             settings.skinPack / skins[].pack 的 files / sounds 变为 {"$blob":"skins/<id>.json"}
//   skins/<id>.json       该皮肤的 {"files":{…},"sounds":{…}}，id 与 skins[].id 一致
//   skins/current.json    当前生效皮肤的资源快照（pet / bubble 直接读）
// 读取时按 `$blob` 把资源原地填回，前端拿到的结构与以前完全一致；写入时再摘出去。
// 迁移在启动加载时做一次，之后状态文件只跟元数据一样大。
const SKIN_BLOB_DIR: &str = "skins";
const SKIN_BLOB_MARK: &str = "$blob";

// 内存资源缓存：Key = 引用相对路径，Value = {"files":…,"sounds":…}
type SkinAssets = std::collections::HashMap<String, Value>;

fn skin_blob_name(id: &str) -> String {
    let safe: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if safe.is_empty() { "_".to_string() } else { safe }
}

fn skin_blob_dir(ctx: &AppCtx) -> std::path::PathBuf {
    ctx.data_path
        .parent()
        .map(|d| d.join(SKIN_BLOB_DIR))
        .unwrap_or_else(|| std::path::PathBuf::from(SKIN_BLOB_DIR))
}

fn skin_blob_path(ctx: &AppCtx, rel: &str) -> Option<std::path::PathBuf> {
    let name = rel.strip_prefix(&format!("{}/", SKIN_BLOB_DIR))?;
    // 只接受 `skins/<单层文件名>.json`，杜绝路径穿越
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || !name.ends_with(".json")
    {
        return None;
    }
    Some(skin_blob_dir(ctx).join(name))
}

// 只有含非空字符串条目才算有资源；`{}` 这类空壳（前端序列化产物）不算，
// 否则会把已外部化的资源文件覆盖成空壳。
// 合并两份资源：新值里非空的键覆盖旧值，空壳不覆盖
fn merge_assets(old: Option<Value>, new: &Value) -> Value {
    let mut out = old.unwrap_or_else(|| json!({"files": {}, "sounds": {}}));
    for key in ["files", "sounds"] {
        if let Some(items) = new[key].as_object() {
            if items.is_empty() {
                continue;
            }
            if !out[key].is_object() {
                out[key] = json!({});
            }
            if let Some(dst) = out[key].as_object_mut() {
                for (k, v) in items {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
    }
    out
}

fn pack_has_bytes(pack: &Value) -> bool {
    ["files", "sounds"].iter().any(|k| {
        pack[k]
            .as_object()
            .map(|o| o.values().any(|v| v.as_str().map(|s| !s.is_empty()).unwrap_or(false)))
            .unwrap_or(false)
    })
}

fn assets_of(files: &Value, sounds: &Value) -> Value {
    json!({ "files": files, "sounds": sounds })
}

fn skin_assets(ctx: &AppCtx) -> std::sync::MutexGuard<'_, SkinAssets> {
    ctx.skin_assets.lock().unwrap_or_else(|e| e.into_inner())
}

// 写入资源文件并放进内存缓存；返回引用路径
fn store_skin_assets(ctx: &AppCtx, id: &str, assets: Value) -> Option<String> {
    let rel = format!("{}/{}.json", SKIN_BLOB_DIR, skin_blob_name(id));
    if let Some(path) = skin_blob_path(ctx, &rel) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = serde_json::to_string(&assets).ok()?;
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    skin_assets(ctx).insert(rel.clone(), assets);
    Some(rel)
}

fn load_skin_assets(ctx: &AppCtx, rel: &str) -> Option<Value> {
    if let Some(v) = skin_assets(ctx).get(rel) {
        return Some(v.clone());
    }
    let path = skin_blob_path(ctx, rel)?;
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    skin_assets(ctx).insert(rel.to_string(), v.clone());
    Some(v)
}

// 把一个 pack 的资源摘出去落到 blob，pack 里只留 {"$blob":…}；返回是否有改动。
// 输入可能是「内联资源」（导入 / 维护后），也可能是前端回传时只剩引用（已外部化）。
fn externalize_pack(ctx: &AppCtx, id: &str, pack: &mut Value) -> bool {
    if !pack.is_object() {
        return false;
    }
    let existing_ref = pack[SKIN_BLOB_MARK].as_str().map(|s| s.to_string());
    let files = pack["files"].take();
    let sounds = pack["sounds"].take();
    let incoming = assets_of(&files, &sounds);
    let inline_bytes = pack_has_bytes(&incoming);
    if inline_bytes {
        // 同一皮肤可能被连续外部化两次（例如皮肤包内 files 与 sounds 分属不同批次）：
        // 与已有资源合并，空壳不得覆盖已有文件，否则音效会被 later 的空对象冲掉。
        let merged = match &existing_ref {
            Some(rel) => merge_assets(load_skin_assets(ctx, rel), &incoming),
            None => incoming.clone(),
        };
        if let Some(rel) = store_skin_assets(ctx, id, merged) {
            if let Some(o) = pack.as_object_mut() {
                o.insert(SKIN_BLOB_MARK.to_string(), Value::String(rel));
            }
            return true;
        }
        return false;
    }
    // 没有内联资源：沿用原引用；引用也没有就说明这个皮肤没有资源，保持干净
    if let Some(o) = pack.as_object_mut() {
        match existing_ref {
            Some(rel) => {
                o.insert(SKIN_BLOB_MARK.to_string(), Value::String(rel));
            }
            None => {
                o.remove(SKIN_BLOB_MARK);
            }
        }
    }
    false
}

// 把 `$blob` 指向的资源填回 pack（前端看到的仍是完整结构）
fn hydrate_pack(ctx: &AppCtx, pack: &mut Value) {
    let Some(rel) = pack[SKIN_BLOB_MARK].as_str().map(|s| s.to_string()) else {
        return;
    };
    if let Some(assets) = load_skin_assets(ctx, &rel) {
        pack["files"] = assets["files"].clone();
        pack["sounds"] = assets["sounds"].clone();
    }
    // 保留引用：前端保存时据它把资源换回引用，避免每次回传十几 MB
    if let Some(o) = pack.as_object_mut() {
        o.insert(SKIN_BLOB_MARK.to_string(), Value::String(rel));
    }
}

// 状态快照（内部存储形态）：当前皮肤的引用需要单独带一份，避免被其他字段挤掉
fn blob_refs(st: &Value) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    if let Some(a) = st["settings"]["skins"].as_array() {
        for s in a {
            if let (Some(id), Some(rel)) = (s["id"].as_str(), s["pack"][SKIN_BLOB_MARK].as_str()) {
                out.insert(id.to_string(), rel.to_string());
            }
        }
    }
    if let Some(rel) = st["settings"]["skinPack"][SKIN_BLOB_MARK].as_str() {
        out.insert("current".to_string(), rel.to_string());
    }
    out
}

// 迁移后清理不再被任何皮肤引用的资源文件
fn prune_skin_assets(ctx: &AppCtx, st: &Value) {
    let keep: std::collections::HashSet<String> = blob_refs(st)
        .into_values()
        .filter_map(|r| r.rsplit('/').next().map(|s| s.to_string()))
        .collect();
    if let Ok(entries) = std::fs::read_dir(skin_blob_dir(ctx)) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let is_asset = name.ends_with(".json");
            if is_asset && !keep.contains(&name) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let mut cache = skin_assets(ctx);
    cache.retain(|rel, _| rel.rsplit('/').next().map(|n| keep.contains(n)).unwrap_or(false));
}

// ================= Tauri 命令 =================

// 前端拿到的状态是「完整形态」：皮肤资源按 $blob 引用就地展开
fn state_hydrated(ctx: &AppCtx) -> Value {
    let mut v = ctx.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(a) = v["settings"]["skins"].as_array_mut() {
        for s in a.iter_mut() {
            hydrate_pack(ctx, &mut s["pack"]);
        }
    }
    let mut pack = v["settings"]["skinPack"].clone();
    hydrate_pack(ctx, &mut pack);
    v["settings"]["skinPack"] = pack;
    v
}

// 启动迁移：旧版 data.json 里内联的皮肤资源 → skins/*.json，状态只留 $blob 引用。
// 只在确实存在内联资源时重写数据文件；失败不阻断启动（下次保存会再次尝试）。
fn migrate_skin_assets(app: &AppHandle) {
    let ctx = app.state::<AppCtx>();
    let changed = {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        let ids: Vec<(usize, String)> = st["settings"]["skins"]
            .as_array()
            .map(|a| {
                a.iter()
                    .enumerate()
                    .map(|(i, s)| (i, s["id"].as_str().unwrap_or("").to_string()))
                    .collect()
            })
            .unwrap_or_default();
        for (i, id) in ids {
            if id.is_empty() {
                continue;
            }
            let mut pack = st["settings"]["skins"][i]["pack"].clone();
            if externalize_pack(&ctx, &id, &mut pack) {
                st["settings"]["skins"][i]["pack"] = pack;
                changed = true;
            }
        }
        let mut pack = st["settings"]["skinPack"].clone();
        if pack.is_object() && externalize_pack(&ctx, "current", &mut pack) {
            st["settings"]["skinPack"] = pack;
            changed = true;
        }
        changed
    };
    if changed {
        prune_skin_assets(&ctx, &ctx.state.lock().unwrap_or_else(|e| e.into_inner()));
        persist_state(&ctx);
        log_event(app, "info", "skin.assets.externalized", "皮肤图片 / 音效已迁出数据文件");
    }
}

#[tauri::command]
fn warm_status(ctx: tauri::State<AppCtx>) -> Value {
    let st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
    warm_unlocks(&st)
}

// 用户每一次真实互动只在这里累加成长分；不写日志、不生成通知。
#[tauri::command]
fn warm_note(app: AppHandle, ctx: tauri::State<AppCtx>, kind: String) -> Result<Value, String> {
    let before;
    let after;
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        before = warm_unlocks(&st)["unlocked"].clone();
        let day = local_day_key();
        let days = st["warm"]["profile"]["days"].as_array_mut();
        let mut seen = false;
        if let Some(days) = days {
            seen = days.iter().any(|d| d.as_str() == Some(day.as_str()));
            if !seen {
                days.push(json!(day));
                if days.len() > 60 { days.remove(0); }
            }
        }
        let bump = match kind.as_str() {
            "chat" => 1,
            "drag" => 1,
            "click" => 1,
            _ => 0,
        };
        if bump > 0 || !seen {
            let n = st["warm"]["profile"]["interactions"].as_u64().unwrap_or(0);
            st["warm"]["profile"]["interactions"] = json!(n + bump);
        }
        st["warm"]["profile"]["lastActiveAt"] = json!(now_ms());
        after = warm_unlocks(&st);
    }
    persist_state(&ctx);
    let newly: Vec<&str> = ["memory", "walk", "tools", "chatter"].into_iter()
        .filter(|k| after["unlocked"][*k].as_bool().unwrap_or(false)
            && !before[*k].as_bool().unwrap_or(false))
        .collect();
    if !newly.is_empty() {
        // 解锁只改变宠物行为，不弹「新功能上线」提示；宠物端会用一个小动作回应。
        let _ = app.emit("warm-unlocked", json!({"keys": newly}));
        rebuild_tray(&app);
    }
    Ok(after)
}

#[tauri::command]
async fn state_load(app: AppHandle) -> Result<Value, String> {
    // 快照 + 展开皮肤资源是阻塞 I/O：放到后台线程，别占主线程（打开设置最明显）
    tauri::async_runtime::spawn_blocking(move || {
        let ctx = app.state::<AppCtx>();
        state_hydrated(&ctx)
    })
    .await
    .map_err(|e| e.to_string())
}

// 合并前端全量快照：提醒与部分设置以主进程为准（便于单元测试）
fn merge_state_snapshot(st: &mut Value, state: Value, origin: &str) {
    let reminders = st["reminders"].take();
    // 暖科技成长档案由主进程独占记录，渲染层的整份快照不得回滚已解锁进度。
    let warm = st["warm"].clone();
    // 宠物位置只由 pet_save_pos / 复位命令写入，任何窗口的全量快照都不得回滚
    let pet_pos = st["settings"]["petPos"].clone();
    // 非设置窗口不会修改这些设置项；保留后端权威值，避免多窗口全量保存互相覆盖
    let preserved: Vec<(String, Value)> = if origin == "settings" {
        vec![]
    } else {
        [
            "petScale", "clickThrough", "dnd", "bubbleW", "showInTaskbar", "alwaysOnTop",
            "bubbleIdleClose", "chatter", "enterSend", "newSessionPerClick", "lowFps", "disableGpu",
            "customSkin", "summaryThreshold", "voice", "voiceURI", "voiceRate", "reminderSound",
            "reminderCatchUp", "reminderCatchUpMin",
            "health", "clipboardWatch", "context", "toolSettings", "updateUrl", "updateAuto", "lang",
            "dndStart", "dndEnd", "skinPack", "skins", "activeSkin",
            "focusMode", "walk",
        ]
        .iter()
        .filter(|k| !st["settings"][*k].is_null())
        .map(|k| (k.to_string(), st["settings"][*k].clone()))
        .collect()
    };
    *st = state;
    st["reminders"] = reminders;
    if !warm.is_null() {
        st["warm"] = warm;
    }
    if !pet_pos.is_null() {
        st["settings"]["petPos"] = pet_pos;
    }
    for (k, v) in preserved {
        st["settings"][k] = v;
    }
}

// NFR-PERF-004：保存前把皮肤图片 / 音效摘到 `skins/*.json`，
// 状态里只留引用，data.json 与 IPC 体积不随皮肤数量增长。
// 前端回传的快照里，已外部化的皮肤只有 `$blob` 引用、没有内联资源。
// 合并会用整份快照替换状态，所以先记下旧引用，合并后按 id 继承，避免资源被空对象冲掉。
fn absorb_state(ctx: &AppCtx, state: Value, origin: &str) {
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        let prev_refs = blob_refs(&st);
        merge_state_snapshot(&mut st, state, origin);
        if let Some(a) = st["settings"]["skins"].as_array_mut() {
            for s in a.iter_mut() {
                let id = s["id"].as_str().unwrap_or("").to_string();
                let has_bytes = pack_has_bytes(&s["pack"]);
                if !has_bytes && s["pack"].is_object() {
                    if let Some(rel) = prev_refs.get(&id) {
                        s["pack"][SKIN_BLOB_MARK] = Value::String(rel.clone());
                    }
                }
            }
        }
        if st["settings"]["skinPack"].is_object() {
            let has_bytes = pack_has_bytes(&st["settings"]["skinPack"]);
            if !has_bytes {
                // 当前皮肤快照优先沿用同一 id 的资源文件，退回到 "current"
                let cur_id = st["settings"]["activeSkin"].as_str().unwrap_or("").to_string();
                if let Some(rel) = prev_refs.get(&cur_id).or_else(|| prev_refs.get("current")) {
                    st["settings"]["skinPack"][SKIN_BLOB_MARK] = Value::String(rel.clone());
                }
            }
        }
        // 先取一份 id 清单（借用结束后再落盘，避免持锁做 I/O 之外的复制）
        let ids: Vec<(usize, String)> = st["settings"]["skins"]
            .as_array()
            .map(|a| {
                a.iter()
                    .enumerate()
                    .map(|(i, s)| (i, s["id"].as_str().unwrap_or("").to_string()))
                    .collect()
            })
            .unwrap_or_default();
        for (i, id) in ids {
            if id.is_empty() {
                continue;
            }
            let mut pack = st["settings"]["skins"][i]["pack"].clone();
            if externalize_pack(ctx, &id, &mut pack) {
                st["settings"]["skins"][i]["pack"] = pack;
            }
        }
        let mut pack = st["settings"]["skinPack"].clone();
        // 当前皮肤快照与 skins[] 里的同一条重复，统一存到 "current" 这个独立文件，
        // 避免它和某个皮肤条目共用文件后互相覆盖
        if pack.is_object() && externalize_pack(ctx, "current", &mut pack) {
            st["settings"]["skinPack"] = pack;
        }
    }
}

#[tauri::command]
async fn state_save(
    app: AppHandle,
    state: Value,
    origin: String,
) -> Result<(), String> {
    let handle = app.clone();
    let origin_tag = origin.clone();
    // 序列化 + 写盘是阻塞 I/O：放后台线程，主线程 / 其他窗口不再被十几 MB 的复制卡住
    tauri::async_runtime::spawn_blocking(move || {
        let ctx = handle.state::<AppCtx>();
        absorb_state(&ctx, state, &origin);
        {
            let mut st = state_lock(&ctx);
            let next = with_data_schema(st.take());
            *st = next;
        }
        persist_state(&ctx);
    })
    .await
    .map_err(|e| e.to_string())?;
    let _ = app.emit("state-changed", json!({"origin": origin_tag}));
    Ok(())
}

#[tauri::command]
fn reset_data(app: AppHandle, ctx: tauri::State<AppCtx>) -> Result<(), String> {
    // 删除全部密钥（DS-001：安全清理）
    if let Some(providers) = ctx.state.lock().unwrap_or_else(|e| e.into_inner())["providers"].as_array() {
        for p in providers {
            if let Some(id) = p["id"].as_str() {
                key_del(id);
            }
        }
    }
    *ctx.state.lock().unwrap_or_else(|e| e.into_inner()) = default_state();
    *ctx.pending.lock().unwrap_or_else(|e| e.into_inner()) = vec![];
    *ctx.dnd_queue.lock().unwrap_or_else(|e| e.into_inner()) = vec![];
    persist_state(&ctx);
    if let Some(pet) = app.get_webview_window("pet") {
        let _ = pet.set_ignore_cursor_events(false);
    }
    position_pet(&app);
    rebuild_tray(&app);
    let _ = app.emit("state-reset", ());
    let _ = app.emit("state-changed", json!({"origin": "backend"}));
    log_event(&app, "warn", "data.reset", "已重置全部数据");
    Ok(())
}

#[tauri::command]
fn key_set(_app: AppHandle, id: String, key: String) -> Result<(), String> {
    if key.trim().is_empty() {
        key_del(&id);
        Ok(())
    } else {
        key_set_kv(&id, key.trim())
    }
}

#[tauri::command]
fn key_delete(id: String) {
    key_del(&id);
}

#[tauri::command]
fn key_has(id: String) -> bool {
    key_get(&id).map(|k| !k.is_empty()).unwrap_or(false)
}

#[tauri::command]
async fn provider_test(app: AppHandle, id: String) -> Result<Value, String> {
    let conf = resolve_provider(&app, &id)?;
    if conf.ptype == "mock" {
        return Ok(json!({"ok": true, "latency": 118, "models": ["demo-pet-v1"], "note": "内置演示模式，随时可用"}));
    }
    if conf.base.trim().is_empty() {
        return Ok(json!({"ok": false, "message": "请先填写 BaseURL"}));
    }
    // 本地服务（Ollama / LM Studio / vLLM 等）无需 API Key；
    // 云端无 Key 时也继续测试，由服务端 401 给出准确反馈
    let is_local = {
        let b = conf.base.to_lowercase();
        b.contains("localhost") || b.contains("127.0.0.1") || b.contains("[::1]") || b.contains("0.0.0.0")
    };
    let client = app.state::<AppCtx>().http.clone();
    let mut headers = reqwest::header::HeaderMap::new();
    let is_azure = conf.ptype == "openai" && is_azure_endpoint(&conf.base);
    let url = match conf.ptype.as_str() {
        "anthropic" => {
            if let Some(v) = key_header(&conf, false)? {
                headers.insert("x-api-key", v);
            }
            headers.insert("anthropic-version", "2023-06-01".parse().unwrap());
            join_url(&conf.base, "/models")
        }
        "gemini" => {
            if let Some(v) = key_header(&conf, false)? {
                headers.insert("x-goog-api-key", v);
            }
            join_url(&conf.base, "/models")
        }
        _ => {
            if is_azure {
                // Azure 的 /models 不可用：用最小 chat/completions 请求验证部署与密钥
                if let Some(v) = key_header(&conf, false)? {
                    headers.insert("api-key", v);
                }
                azure_url(&conf.base, "/chat/completions")
            } else {
                if let Some(v) = key_header(&conf, true)? {
                    headers.insert("authorization", v);
                }
                if conf.base.trim_end_matches('/').ends_with("/models") {
                    conf.base.trim_end_matches('/').to_string()
                } else if conf.ollama {
                    // Ollama 原生模型列表；用户填 .../v1 或裸地址都能测通
                    format!("{}/api/tags", ollama_root(&conf.base))
                } else {
                    join_url(&conf.base, "/models")
                }
            }
        }
    };
    apply_custom_headers(&mut headers, &conf.headers_raw);
    let host = host_of(&conf.base);
    let t0 = std::time::Instant::now();
    let resp = if is_azure {
        let body = json!({
            "messages": [{"role": "user", "content": "ping"}],
            "max_tokens": 1
        });
        client
            .post(&url)
            .headers(headers)
            .json(&body)
            .timeout(Duration::from_secs(15))
            .send()
            .await
    } else {
        client
            .get(&url)
            .headers(headers)
            .timeout(Duration::from_secs(12))
            .send()
            .await
    };
    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            record_outbound(&app, &host, &conf.ptype, &conf.model, None, false, t0.elapsed().as_millis() as u64, 0);
            let msg = if e.is_timeout() {
                "连接超时（12 秒）".to_string()
            } else if e.is_connect() {
                "无法连接：请检查 BaseURL 与网络".to_string()
            } else {
                format!("网络错误：{}", e)
            };
            return Ok(json!({"ok": false, "message": msg}));
        }
    };
    let latency = t0.elapsed().as_millis() as u64;
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    record_outbound(&app, &host, &conf.ptype, &conf.model, Some(status), (200..400).contains(&status), latency, 0);
    if status == 401 || status == 403 {
        return Ok(json!({"ok": false, "message": format!("认证失败（{}）：API Key 无效", status)}));
    }
    if status == 404 {
        return Ok(json!({"ok": false, "message": "接口不存在（404）：请检查 BaseURL 路径".to_string()}));
    }
    if status >= 400 {
        return Ok(json!({"ok": false, "message": format!("HTTP {}：{}", status, err_message(&body))}));
    }
    if is_azure {
        // 成功即说明部署名、api-version 与 api-key 均有效
        return Ok(json!({
            "ok": true,
            "latency": latency,
            "models": [conf.model],
            "note": "Azure OpenAI 连接成功（已发送最小测试请求）"
        }));
    }
    let j: Value = match serde_json::from_str(&body) {
        Ok(j) => j,
        Err(_) => return Ok(json!({"ok": false, "message": "响应不是合法 JSON"})),
    };
    let models: Vec<String> = if conf.ollama && j["models"].is_array() {
        // Ollama /api/tags：{"models":[{"name":"qwen2.5:7b",...}]}
        j["models"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|m| m["name"].as_str().or(m["model"].as_str()))
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default()
    } else {
        match conf.ptype.as_str() {
            "gemini" => j["models"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|m| m["name"].as_str())
                        .map(|s| s.trim_start_matches("models/").to_string())
                        .collect()
                })
                .unwrap_or_default(),
            _ => j["data"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|m| m["id"].as_str().or(m["name"].as_str()))
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default(),
        }
    };
    let note = if is_local && conf.key.is_empty() {
        format!("{} 个可用模型（本地服务，无需 Key）", models.len())
    } else {
        format!("{} 个可用模型", models.len())
    };
    Ok(json!({"ok": true, "latency": latency, "models": models, "note": note}))
}

#[tauri::command]
fn chat_start(app: AppHandle, args: ChatArgs) {
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        run_chat(app2, args).await;
    });
}

// FR-MEM-003：会话超过阈值后，用模型把较早的消息压缩成摘要。
// 渲染层只发送待压缩的历史片段，主进程复用现有三协议请求构造器（非流式），
// 因此 OpenAI / Anthropic / Gemini / Ollama 都能生成摘要，且密钥仍不出主进程。
#[tauri::command]
async fn chat_summarize(
    app: AppHandle,
    provider_id: String,
    messages: Vec<ChatMsg>,
) -> Result<Value, String> {
    if messages.iter().all(|m| m.role == "system" || m.content.trim().is_empty()) {
        return Ok(json!({"summary": "", "skipped": true}));
    }
    let conf = resolve_provider(&app, &provider_id)?;
    if conf.ptype == "mock" {
        let text = mock_summary(&messages);
        log_event(
            &app,
            "info",
            "chat.summarized",
            &format!("mock 压缩 {} 条消息，摘要 {} 字", messages.len(), text.chars().count()),
        );
        return Ok(json!({"summary": text, "mock": true}));
    }
    if conf.base.trim().is_empty() {
        return Err("BaseURL 未配置，无法生成摘要".into());
    }
    let mut c = conf.clone();
    c.stream = false;
    c.temp = 0.2;
    c.max_tokens = c.max_tokens.clamp(128, 512);
    // 已有摘要一并交给模型，保证多次压缩后上下文仍然连贯
    let previous: String = messages
        .iter()
        .filter(|m| m.role == "system")
        .map(|m| m.content.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let mut transcript = String::new();
    for m in messages.iter().filter(|m| m.role != "system") {
        let role = if m.role == "assistant" { "助手" } else { "用户" };
        if m.content.trim().is_empty() {
            continue;
        }
        transcript.push_str(role);
        transcript.push_str("：");
        transcript.push_str(m.content.trim());
        transcript.push('\n');
    }
    let user_content = if previous.is_empty() {
        format!("对话记录：\n{}", transcript)
    } else {
        format!("已有摘要：\n{}\n\n新增对话记录：\n{}", previous, transcript)
    };
    let prompt = vec![
        ChatMsg {
            role: "system".into(),
            content: "你是一个会话摘要助手。把给定对话压缩成简洁的要点，保留用户的事实、偏好、目标、待办与已确定的结论；不要编造，不要输出与摘要无关的话。用第三人称，200 字以内。".into(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        },
        ChatMsg {
            role: "user".into(),
            content: user_content,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        },
    ];
    let rb = build_request(&app, &c, &prompt, None)?;
    let host = host_of(&c.base);
    let t0 = std::time::Instant::now();
    // 摘要在发送前同步执行，必须比正常对话更快失败：即使供应商超时设为 120s，
    // 也最多等 30s，避免一次摘要请求把用户的新消息卡住。
    let summary_timeout = Duration::from_secs(c.timeout.clamp(5, 30) as u64);
    let resp = rb
        .timeout(summary_timeout)
        .send()
        .await
        .map_err(|e| {
            record_outbound(
                &app,
                &host,
                &c.ptype,
                &c.model,
                None,
                false,
                t0.elapsed().as_millis() as u64,
                0,
            );
            format!("摘要请求失败：{}", net_error_msg(&e))
        })?;
    let status = resp.status();
    let latency = t0.elapsed().as_millis() as u64;
    let body = resp.text().await.unwrap_or_default();
    record_outbound(
        &app,
        &host,
        &c.ptype,
        &c.model,
        Some(status.as_u16()),
        status.is_success(),
        latency,
        0,
    );
    if !status.is_success() {
        return Err(format!(
            "摘要生成失败（HTTP {}）：{}",
            status.as_u16(),
            err_message(&body)
        ));
    }
    let j: Value = serde_json::from_str(&body).map_err(|_| "摘要响应不是合法 JSON".to_string())?;
    let text = if c.ollama && !c.base.trim_end_matches('/').ends_with("/chat/completions") {
        ollama_text(&j)
    } else {
        full_text(&c.ptype, &j)
    };
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err("模型返回了空摘要".into());
    }
    log_event(
        &app,
        "info",
        "chat.summarized",
        &format!("压缩 {} 条消息，摘要 {} 字", messages.len(), text.chars().count()),
    );
    Ok(json!({"summary": text}))
}

// 演示模式摘要：无需联网，抽取用户侧关键句，保证完整链路可体验
fn mock_summary(messages: &[ChatMsg]) -> String {
    let mut parts: Vec<String> = vec![];
    for m in messages.iter().filter(|m| m.role == "user") {
        let t = m.content.trim();
        if t.is_empty() {
            continue;
        }
        parts.push(cut_chars(t, 40));
        if parts.len() >= 4 {
            break;
        }
    }
    if parts.is_empty() {
        "（较早对话没有可摘要的内容）".into()
    } else {
        format!("较早对话涉及：{}。", parts.join("；"))
    }
}

// FR-TOOL-003 / AC-012：气泡内授权卡片的回执（允许 / 拒绝，可勾选记住）
// FR-REM-007：用户在宠物旁点击「点我处理」后读取一次剪贴板（用户显式触发，非后台采集）
// FR-SKN-002：皮肤包格式（.deskpet-skin，实为 zip）
//   skin.json  {"name":"…","version":"1.0","states":{"idle":"idle.png", …},"sound":{"reminder":"ding.ogg"}}
//   *.png / *.gif / *.webp  图集或各状态帧；sound/*.ogg|*.mp3|*.wav 可选
// 校验点：压缩包 ≤ 128 MB、单文件 ≤ 64 MB、总解压 ≤ 256 MB、条目数 ≤ 200；拒绝路径穿越。
// 图片文件大小不再设置 1.5 MB 级别的小上限，仅保留防止压缩炸弹的保护性上限。
const SKIN_MAX_ZIP: usize = 128 * 1024 * 1024;
const SKIN_MAX_FILE: u64 = 64 * 1024 * 1024;
const SKIN_MAX_TOTAL: u64 = 256 * 1024 * 1024;
const SKIN_MAX_ENTRIES: usize = 200;
// 九个动作：8 个日常状态 + 第九态 walk（走路图，来自 3×3 单图最后一格 / skin.json states.walk）。
const SKIN_STATES: [&str; 9] = ["idle", "drag", "click", "talk", "sleep", "work", "happy", "error", "walk"];
// 历史 Codex 契约与旧皮肤包只有 8 个日常状态；仅供测试中的兼容 / 导出往返校验使用，
// 生产构建不引用，因此加 cfg(test) 避免 release 下产生 dead_code 警告。
#[cfg(test)]
const SKIN_CORE_STATES: [&str; 8] = ["idle", "drag", "click", "talk", "sleep", "work", "happy", "error"];
// walk 缺失或引用失效时不回退 idle，避免「待机图在滑动」的假走路（见散步方案 5.1）。
const SKIN_WALK_STATE: &str = "walk";

fn mime_of(name: &str) -> Option<&'static str> {
    let n = name.to_lowercase();
    if n.ends_with(".png") { Some("image/png") }
    else if n.ends_with(".gif") { Some("image/gif") }
    else if n.ends_with(".webp") { Some("image/webp") }
    else { None }
}

fn read_skin_zip(raw: &[u8]) -> Result<Value, String> {
    use std::io::Read;
    if raw.len() > SKIN_MAX_ZIP {
        return Err(format!("皮肤包超过 {} MB 上限", SKIN_MAX_ZIP / 1024 / 1024));
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(raw)).map_err(|e| format!("不是有效的皮肤包（zip）：{}", e))?;
    if zip.len() > SKIN_MAX_ENTRIES {
        return Err("皮肤包条目过多".into());
    }
    let mut total: u64 = 0;
    let mut files: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut sounds: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut manifest: Option<Value> = None;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        if f.is_dir() {
            continue;
        }
        let raw_name = f.mangled_name();
        let name = raw_name
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("皮肤包内文件名编码异常")?
            .to_string();
        // 只取 basename：压缩包内即便写了 ../ 也无法落到包外
        if name.starts_with('.') || name.contains(std::path::MAIN_SEPARATOR) || name.contains('/') {
            continue;
        }
        if f.size() > SKIN_MAX_FILE {
            return Err(format!(
                "{} 超过 {} MB 单文件上限",
                name,
                SKIN_MAX_FILE / 1024 / 1024
            ));
        }
        total += f.size();
        if total > SKIN_MAX_TOTAL {
            return Err("皮肤包解压后总大小超限".into());
        }
        let mut buf = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut buf).map_err(|e| format!("读取 {} 失败：{}", name, e))?;
        if name.eq_ignore_ascii_case("skin.json") {
            let txt = String::from_utf8(buf).map_err(|_| "skin.json 不是 UTF-8 文本")?;
            manifest = Some(serde_json::from_str(&txt).map_err(|e| format!("skin.json 解析失败：{}", e))?);
            continue;
        }
        let lower = name.to_lowercase();
        if lower.ends_with(".png") || lower.ends_with(".gif") || lower.ends_with(".webp") {
            let mime = mime_of(&name).unwrap_or("image/png");
            files.insert(
                name.clone(),
                format!("data:{};base64,{}", mime, base64_encode(&buf)),
            );
        } else if lower.ends_with(".ogg") || lower.ends_with(".mp3") || lower.ends_with(".wav") {
            let mime = if lower.ends_with(".mp3") { "audio/mpeg" } else if lower.ends_with(".wav") { "audio/wav" } else { "audio/ogg" };
            sounds.insert(name.clone(), format!("data:{};base64,{}", mime, base64_encode(&buf)));
        }
    }
    let manifest = manifest.ok_or("皮肤包缺少 skin.json")?;
    let name = manifest["name"].as_str().unwrap_or("导入皮肤").trim();
    if name.is_empty() {
        return Err("skin.json 缺少 name".into());
    }
    // 状态机配置：states 里的文件名必须真实存在于包内，否则该状态回退到 idle；
    // 第九态 walk 例外——必须显式提供走路图，缺失时保持缺失而不回退。
    let mut states: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let src_states = manifest["states"].as_object().cloned().unwrap_or_default();
    let fallback = if files.contains_key("idle.png") {
        "idle.png".to_string()
    } else {
        files.keys().next().cloned().unwrap_or_default()
    };
    for st in SKIN_STATES {
        let key = src_states
            .get(st)
            .and_then(|v| v.as_str())
            .map(|s| s.rsplit('/').next().unwrap_or(s).to_string());
        let pick = match key {
            Some(k) if files.contains_key(&k) => k,
            _ if st == SKIN_WALK_STATE => String::new(),
            _ => fallback.clone(),
        };
        if !pick.is_empty() {
            states.insert(st.to_string(), pick);
        }
    }
    if states.is_empty() {
        return Err("皮肤包里没有任何图片资源".into());
    }
    let mut group = serde_json::Map::new();
    if let Some(g) = manifest["group"].as_object() {
        for (k, v) in g {
            let Some(f) = v.as_str() else { continue };
            let base = f.rsplit('/').next().unwrap_or(f).to_string();
            if files.contains_key(&base) {
                group.insert(k.clone(), Value::String(base));
            }
        }
    }
    Ok(json!({
        "name": cut_chars(name, 40),
        "version": manifest["version"].as_str().unwrap_or("1.0"),
        "states": states,
        "group": group,
        "files": files,
        "sounds": sounds,
        "byteSize": total,
        "ts": now_ms(),
    }))
}

// FR-SKN-003：Codex Pet Contract（OpenAI Codex 桌面端「Pets」自定义宠物包）
//   目录结构  ${CODEX_HOME:-~/.codex}/pets/<pet-id>/{pet.json, spritesheet.webp}
//   pet.json  {"id":"…","displayName":"…","description":"…","spritesheetPath":"spritesheet.webp"}
//   图集      1536×1872 px = 8 列 × 9 行，单格 192×208，透明背景，未用格子必须完全透明。
//   行序固定：0 idle(6) / 1 running-right(8) / 2 running-left(8) / 3 waving(4) /
//             4 jumping(5) / 5 failed(8) / 6 waiting(6) / 7 running(6) / 8 review(6)
//   导入时按行拆帧（SVG 图集用 viewBox 裁切，等价于无损切片），渲染层按该行的
//   帧时长逐帧播放；导出时把 DeskPet 日常状态重新拼回 8×9 契约图集。
const CODEX_CELL_W: u32 = 192;
const CODEX_CELL_H: u32 = 208;
const CODEX_COLS: u32 = 8;
const CODEX_ROWS: usize = 9;
const CODEX_ATLAS_W: u32 = CODEX_CELL_W * CODEX_COLS; // 1536
const CODEX_ATLAS_H: u32 = CODEX_CELL_H * CODEX_ROWS as u32; // 1872
const CODEX_SHEET_MAX: usize = 64 * 1024 * 1024;
// Codex 行名（行序即数组下标），与契约的 row 0..8 一一对应
const CODEX_ROW_NAMES: [&str; CODEX_ROWS] = [
    "idle",
    "running-right",
    "running-left",
    "waving",
    "jumping",
    "failed",
    "waiting",
    "running",
    "review",
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum CodexKind {
    Png,
    Gif,
    Webp,
    Svg,
}

impl CodexKind {
    fn mime(self) -> &'static str {
        match self {
            CodexKind::Png => "image/png",
            CodexKind::Gif => "image/gif",
            CodexKind::Webp => "image/webp",
            CodexKind::Svg => "image/svg+xml",
        }
    }
}

fn codex_kind_of(name: &str) -> Option<CodexKind> {
    let n = name.to_lowercase();
    if n.ends_with(".png") {
        Some(CodexKind::Png)
    } else if n.ends_with(".webp") {
        Some(CodexKind::Webp)
    } else if n.ends_with(".gif") {
        Some(CodexKind::Gif)
    } else if n.ends_with(".svg") {
        Some(CodexKind::Svg)
    } else {
        None
    }
}

fn u16_be(b: &[u8], i: usize) -> u16 {
    ((b[i] as u16) << 8) | b[i + 1] as u16
}

fn u24_be(b: &[u8], i: usize) -> u32 {
    ((b[i] as u32) << 16) | ((b[i + 1] as u32) << 8) | b[i + 2] as u32
}

// 只读文件头取尺寸：PNG / WebP / GIF / SVG
fn codex_image_size(raw: &[u8], kind: CodexKind) -> Option<(u32, u32)> {
    match kind {
        CodexKind::Png => {
            if raw.len() < 26 || &raw[..8] != b"\x89PNG\r\n\x1a\n" || &raw[12..16] != b"IHDR" {
                return None;
            }
            Some((
                u32::from_be_bytes([raw[16], raw[17], raw[18], raw[19]]),
                u32::from_be_bytes([raw[20], raw[21], raw[22], raw[23]]),
            ))
        }
        CodexKind::Gif => {
            if raw.len() < 10 || (!raw.starts_with(b"GIF87a") && !raw.starts_with(b"GIF89a")) {
                return None;
            }
            Some((
                raw[6] as u32 | ((raw[7] as u32) << 8),
                raw[8] as u32 | ((raw[9] as u32) << 8),
            ))
        }
        CodexKind::Webp => {
            if raw.len() < 30 || !raw.starts_with(b"RIFF") || &raw[8..12] != b"WEBP" {
                return None;
            }
            Some(if &raw[12..16] == b"VP8X" {
                (u24_be(raw, 24) + 1, u24_be(raw, 27) + 1)
            } else if &raw[12..16] == b"VP8L" {
                let bits = u32::from_le_bytes([raw[21], raw[22], raw[23], raw[24]]);
                ((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
            } else if &raw[12..16] == b"VP8 " {
                (u16_be(raw, 26) as u32 & 0x3FFF, u16_be(raw, 28) as u32 & 0x3FFF)
            } else {
                return None;
            })
        }
        CodexKind::Svg => {
            let head = String::from_utf8_lossy(&raw[..raw.len().min(4096)]);
            let start = head.find("<svg")?;
            let tag = &head[start..];
            let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
            let num_attr = |key: &str| -> Option<f64> {
                let at = tag.find(key)?;
                let after = tag[at + key.len()..].trim_start();
                let after = after.strip_prefix('=')?.trim_start();
                let quote = after.chars().next()?;
                let rest = &after[1..];
                let end = rest.find(quote)?;
                rest[..end]
                    .trim()
                    .trim_end_matches("px")
                    .parse::<f64>()
                    .ok()
            };
            let vb = tag.find("viewBox").and_then(|i| {
                let rest = &tag[i + 7..];
                let rest = rest.split(['"', '\'']).find(|s| s.trim().len() > 3)?;
                let nums: Vec<f64> = rest
                    .split(|c: char| c.is_whitespace() || c == ',')
                    .filter_map(|s| s.trim().parse::<f64>().ok())
                    .collect();
                if nums.len() >= 4 {
                    Some((nums[2], nums[3]))
                } else {
                    None
                }
            });
            let (w, h) = match vb {
                Some(v) => v,
                None => (num_attr("width")?, num_attr("height")?),
            };
            if w <= 0.0 || h <= 0.0 {
                return None;
            }
            Some((w.round() as u32, h.round() as u32))
        }
    }
}

// GIF 首帧时长（1/100 s）与 NETSCAPE 循环次数：Codex 允许精灵图本身是动图
fn codex_gif_timing(raw: &[u8]) -> (Option<u16>, Option<u16>) {
    if raw.len() < 13 {
        return (None, None);
    }
    let mut i = 13 + if raw[10] & 0x80 != 0 {
        3 * (1 << ((raw[10] & 0x07) as usize + 1))
    } else {
        0
    };
    let (mut delay, mut loops) = (None, None);
    while i + 1 < raw.len() {
        match raw[i] {
            0x21 => {
                let label = raw[i + 1];
                if label == 0xF9 && i + 5 < raw.len() {
                    delay = delay.or(Some(u16::from_le_bytes([raw[i + 4], raw[i + 5]])));
                } else if label == 0xFF && i + 14 <= raw.len() && &raw[i + 3..i + 14] == b"NETSCAPE2.0" && i + 17 < raw.len() {
                    loops = Some(u16::from_le_bytes([raw[i + 16], raw[i + 17]]));
                }
                let mut p = i + 2;
                while p < raw.len() {
                    let n = raw[p] as usize;
                    p += 1 + n;
                    if n == 0 {
                        break;
                    }
                }
                i = p;
            }
            // 首个图像描述符：之后的字节是像素数据，不再解析
            0x2C => break,
            _ => break,
        }
    }
    (delay, loops)
}

fn codex_slug(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').chars().take(40).collect::<String>()
}

// 只接受「一张矩形图 + 若干基础图形」的极简 SVG：元素 / 属性白名单，
// 禁止脚本、外链、外部样式与动画；属性值一律要求数字序列 + 单位，
// 防止通过 id / url(#…) 注入任何可执行的引用。
fn codex_svg_sanitize(svg: &str) -> Result<String, String> {
    let lower = svg.to_lowercase();
    for bad in [
        "<script", "<foreignobject", "<iframe", "<image", "<use", "<style", "<animate", "<set",
        "<handler", "<a ", "xlink:", "href", "<!entity", "<!doctype", "onload", "onerror",
        "onclick", "javascript:", "url(", "@import", "<！",
    ] {
        if lower.contains(bad) {
            return Err("SVG 图集含有不被允许的元素或属性（脚本 / 外链 / 样式 / 动画）".into());
        }
    }
    let start = lower.find("<svg").ok_or("SVG 图集缺少 <svg> 根元素")?;
    let end = lower.rfind("</svg>").ok_or("SVG 图集缺少 </svg>")?;
    if end <= start {
        return Err("SVG 图集结构无效".into());
    }
    // 根元素开标签结束位置
    let open_end = svg[start..].find('>').ok_or("SVG 根元素未闭合")? + start;
    let body = &svg[open_end + 1..end];
    // 只保留根 svg 的 viewBox，其余根属性全部丢弃（宽高由渲染层决定）
    let root = &svg[start..open_end];
    let view_box = {
        let l = root.to_lowercase();
        let at = l.find("viewbox").ok_or("SVG 根元素缺少 viewBox")?;
        let rest = &root[at..];
        let q = rest.find(|c| c == '"' || c == '\'');
        match q {
            Some(i) => {
                let quote = rest.as_bytes()[i] as char;
                let after = &rest[i + 1..];
                let close = after.find(quote).ok_or("viewBox 引号未闭合")?;
                after[..close].trim().to_string()
            }
            None => return Err("SVG viewBox 格式无效".into()),
        }
    };
    let mut clean = String::with_capacity(body.len() + 128);
    let mut rest = body;
    let mut depth = 0usize;
    while let Some(lt) = rest.find('<') {
        let text = &rest[..lt];
        if !text.trim().is_empty() && depth == 0 {
            rest = &rest[lt..];
            continue;
        }
        if text.contains(|c: char| c.is_ascii_alphabetic()) {
            return Err("SVG 图集不支持自由文本".into());
        }
        let gt = rest[lt..].find('>').ok_or("SVG 元素未闭合")? + lt;
        let tag = rest[lt..=gt].trim().to_string();
        let ltag = tag.to_lowercase();
        if ltag.starts_with("</") {
            let name: String = ltag[2..].chars().filter(|c| c.is_ascii_alphabetic()).collect();
            if depth == 0 {
                return Err("SVG 图集标签不匹配".into());
            }
            depth -= 1;
            clean.push_str(&format!("</{}>", name));
        } else {
            let self_close = ltag.ends_with("/>");
            let name: String = ltag[1..].chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            if !["g", "rect", "circle", "ellipse", "line", "polyline", "polygon", "path"].contains(&name.as_str()) {
                return Err(format!("SVG 图集包含不被支持的标签 <{}>", name));
            }
            let attrs = codex_svg_attrs(&tag, &name)?;
            if attrs.is_empty() && name != "g" {
                return Err(format!("SVG <{}> 缺少属性", name));
            }
            clean.push('<');
            clean.push_str(&name);
            clean.push(' ');
            clean.push_str(&attrs);
            if self_close {
                clean.push_str("/>");
            } else {
                clean.push('>');
                depth += 1;
            }
        }
        rest = &rest[gt + 1..];
    }
    if depth != 0 {
        return Err("SVG 图集存在未闭合元素".into());
    }
    Ok(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{}" style="overflow:hidden">{}</svg>"#,
        view_box, clean
    ))
}

fn codex_svg_attrs(tag: &str, name: &str) -> Result<String, String> {
    let inner = tag
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim_end_matches('/');
    let mut rest = &inner[inner.len().min(name.len())..];
    let mut out = Vec::new();
    while let Some(eq) = rest.find('=') {
        let key: String = rest[..eq].trim().to_string();
        if key.is_empty() {
            rest = &rest[eq + 1..];
            continue;
        }
        let after = rest[eq + 1..].trim_start();
        let quote = after.chars().next().ok_or("SVG 属性值缺失")?;
        if quote != '"' && quote != '\'' {
            return Err(format!("SVG 属性 {} 未加引号", key));
        }
        let tail = &after[1..];
        let close = tail.find(quote).ok_or("SVG 属性引号未闭合")?;
        let value = &tail[..close];
        if !codex_svg_value_ok(&key, value) {
            return Err(format!("SVG 属性 {} 的取值不被允许：{}", key, cut_chars(value, 30)));
        }
        out.push(format!("{}=\"{}\"", key, value));
        rest = &tail[close + 1..];
    }
    // 标签名之后不应有裸文本
    if rest.chars().any(|c| c.is_ascii_alphabetic()) {
        return Err("SVG 标签格式无效".into());
    }
    Ok(out.join(" "))
}

fn codex_svg_value_ok(key: &str, value: &str) -> bool {
    match key {
        "fill" | "stroke" => {
            let v = value.trim();
            (v.starts_with('#') && v[1..].chars().all(|c| c.is_ascii_hexdigit()) && matches!(v.len(), 4 | 7 | 9))
                || v.eq_ignore_ascii_case("none")
        }
        "fill-opacity" | "stroke-opacity" | "opacity" => {
            value.trim().parse::<f64>().map(|n| (0.0..=1.0).contains(&n)).unwrap_or(false)
        }
        "stroke-width" => value.trim().parse::<f64>().map(|n| n >= 0.0 && n < 4096.0).unwrap_or(false),
        "stroke-linecap" => matches!(value, "butt" | "round" | "square"),
        "stroke-linejoin" => matches!(value, "miter" | "round" | "bevel"),
        "transform" => {
            let v = value.trim();
            v.starts_with("translate(") || v.starts_with("scale(") || v.starts_with("rotate(")
        }
        _ => {
            // 几何属性：数字列表（允许单位后缀与逗号 / 空白分隔）
            if value.is_empty() {
                return false;
            }
            let mut ok = key_is_geom(key);
            for tok in value.split(|c: char| c.is_whitespace() || c == ',') {
                if tok.is_empty() {
                    continue;
                }
                let t = tok.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
                if t.parse::<f64>().is_err() {
                    ok = false;
                    break;
                }
            }
            ok
        }
    }
}

fn key_is_geom(key: &str) -> bool {
    matches!(
        key,
        "x" | "y" | "x1" | "y1" | "x2" | "y2" | "width" | "height" | "cx" | "cy" | "r" | "rx"
            | "ry" | "d" | "points"
    )
}

// 把整张 Codex 图集在 SVG 内逐行裁切：每行一条 <g>，内含 N 个 <svg viewBox=格子> 的帧。
// 相对图集渲染时按 cellW / cellH 缩放，整行宽度正好铺满 192px，天然没有取整误差；
// 单独渲染某一帧时，内部位移再按帧序左移 cellW，得到该帧的稳定画面。
fn codex_row_groups(svg_body: &str) -> String {
    let mut out = String::new();
    for (idx, max) in (0..CODEX_ROWS).zip([6u32, 8, 8, 4, 5, 8, 6, 6, 6]) {
        out.push_str(&format!(
            r#"<g id="codex-row-{}" data-codex-row="{}" style="display:none">"#,
            idx, idx
        ));
        for col in 0..max {
            out.push_str(&format!(
                r#"<svg x="{}" y="{}" width="{}" height="{}" viewBox="{} {} {} {}" overflow="hidden"><g transform="translate({} 0)">{}</g></svg>"#,
                col * CODEX_CELL_W,
                idx as u32 * CODEX_CELL_H,
                CODEX_CELL_W,
                CODEX_CELL_H,
                col * CODEX_CELL_W,
                idx as u32 * CODEX_CELL_H,
                CODEX_CELL_W,
                CODEX_CELL_H,
                (col * CODEX_CELL_W).wrapping_neg(),
                svg_body
            ));
        }
        out.push_str("</g>");
    }
    out
}

// 渲染层只认「图集 + 行分组」：anim 由前端按行帧时长驱动 display 切换
fn codex_svg_atlas(svg_body: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {} {}" style="overflow:hidden">{}</svg>"#,
        CODEX_ATLAS_W,
        CODEX_ATLAS_H,
        codex_row_groups(svg_body)
    )
}

fn codex_row_max(row: usize) -> usize {
    [6usize, 8, 8, 4, 5, 8, 6, 6, 6][row.min(CODEX_ROWS - 1)]
}

// PNG 图集：按 192×208 网格逐格编码成独立 PNG；整格全透明的列视为「未使用列」跳过
fn codex_slice_png(
    raw: &[u8],
    files: &mut std::collections::BTreeMap<String, String>,
    rows: &mut Vec<(usize, usize, Vec<u16>)>,
) -> Result<(), String> {
    let img = png_decode(raw)?;
    let cell = vec![0u8; (CODEX_CELL_W * CODEX_CELL_H * 4) as usize];
    for row in 0..CODEX_ROWS {
        let mut frames = 0usize;
        for col in 0..codex_row_max(row) {
            let mut buf = cell.clone();
            let mut visible = false;
            for y in 0..CODEX_CELL_H {
                for x in 0..CODEX_CELL_W {
                    let p = img.pixel(
                        col as u32 * CODEX_CELL_W + x,
                        row as u32 * CODEX_CELL_H + y,
                    );
                    let o = ((y * CODEX_CELL_W + x) * 4) as usize;
                    buf[o..o + 4].copy_from_slice(&p);
                    if p[3] > 8 {
                        visible = true;
                    }
                }
            }
            if !visible {
                break;
            }
            frames += 1;
            // 每行同时保留「整行帧条」（渲染层按行播放）与「单帧」（逐格替换 / 导出）
            let mut strip = Vec::with_capacity(CODEX_CELL_W as usize * 4 * frames);
            // 帧条按真实帧数拼，前面已切好的格子直接复用
            let strip_w = CODEX_CELL_W as usize * frames;
            strip.resize(strip_w * CODEX_CELL_H as usize * 4, 0);
            for y in 0..CODEX_CELL_H as usize {
                for x in 0..CODEX_CELL_W as usize {
                    let src = (y * CODEX_CELL_W as usize + x) * 4;
                    let dst = (y * strip_w + (frames - 1) * CODEX_CELL_W as usize + x) * 4;
                    strip[dst..dst + 4].copy_from_slice(&buf[src..src + 4]);
                }
            }
            let frame_png = png_encode_rgba(CODEX_CELL_W, CODEX_CELL_H, &buf)?;
            files.insert(
                format!("codex-frame-{}-{}.png", row, col),
                format!("data:image/png;base64,{}", base64_encode(&frame_png)),
            );
            files.insert(
                format!("codex-row-{}-{}.png", row, CODEX_ROW_NAMES[row]),
                format!("data:image/png;base64,{}", base64_encode(&png_encode_rgba(CODEX_CELL_W * frames as u32, CODEX_CELL_H, &strip)?)),
            );
        }
        if frames > 0 {
            // 图集本身没有时序，按契约默认节奏播放；可由前端在「逐状态替换」里改
            let delay = 120u16;
            rows.push((row, frames, vec![delay; frames]));
        }
    }
    Ok(())
}

// 最小 PNG 编码 + 解码：只处理「8 位、非隔行、无调色板」的 PNG，
// 覆盖 Codex 图集的实际形态；遇到更复杂的 PNG 直接拒绝并提示用户换 WebP / SVG。
const CODEX_PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

fn png_crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *slot = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for b in bytes {
        crc = table[((crc ^ *b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = Vec::with_capacity(data.len() + 4);
    body.extend_from_slice(kind);
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&png_crc32(&body).to_be_bytes());
}

// rgba: 每行 width*4 字节，不加 filter 字节之外的冗余数据
fn png_encode_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if rgba.len() != width as usize * height as usize * 4 {
        return Err("PNG 像素数据长度不匹配".into());
    }
    let mut raw = Vec::with_capacity(rgba.len() + height as usize);
    for y in 0..height as usize {
        raw.push(0u8); // filter: None
        raw.extend_from_slice(&rgba[y * width as usize * 4..(y + 1) * width as usize * 4]);
    }
    let mut out = Vec::with_capacity(raw.len() / 2 + 1024);
    out.extend_from_slice(&CODEX_PNG_SIG);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &zlib_deflate(&raw)?);
    png_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

// zlib 包装（最小体积，依赖已在依赖树中的 flate2 / miniz_oxide）
fn zlib_deflate(raw: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(raw).map_err(|e| e.to_string())?;
    enc.finish().map_err(|e| e.to_string())
}

struct PngImage {
    width: u32,
    height: u32,
    bpp: usize,
    pixels: Vec<u8>,
}

fn png_decode(raw: &[u8]) -> Result<PngImage, String> {
    const UNSUPPORTED: &str = "PNG 图集格式较为特殊（调色板 / 隔行 / 16 位），请另存为 WebP 或 SVG 后重试";
    if raw.len() < 33 || raw[..8] != CODEX_PNG_SIG {
        return Err("不是有效的 PNG".into());
    }
    let be32 = |i: usize| u32::from_be_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
    let (width, height) = (be32(16), be32(20));
    let (depth, color, interlace) = (raw[24], raw[25], raw[28]);
    if width == 0 || height == 0 {
        return Err("PNG 尺寸无效".into());
    }
    if depth != 8 || interlace != 0 || !matches!(color, 0 | 2 | 4 | 6) {
        return Err(UNSUPPORTED.into());
    }
    let bpp = match color {
        0 => 1,
        2 => 3,
        4 => 2,
        _ => 4,
    };
    let mut idat = Vec::new();
    let mut i = 8;
    while i + 8 <= raw.len() {
        let len = be32(i) as usize;
        let kind = &raw[i + 4..i + 8];
        let data_start = i + 8;
        if data_start + len + 4 > raw.len() {
            break;
        }
        if kind == b"IDAT" {
            idat.extend_from_slice(&raw[data_start..data_start + len]);
        } else if kind == b"IEND" {
            break;
        }
        i = data_start + len + 4;
    }
    let row_bytes = width as usize * bpp;
    let expect = (row_bytes + 1) * height as usize;
    let raw_px = zlib_inflate(&idat, expect)?;
    if raw_px.len() < expect {
        return Err("PNG 数据不完整".into());
    }
    let mut pixels = vec![0u8; row_bytes * height as usize];
    let mut prev = vec![0u8; row_bytes];
    for y in 0..height as usize {
        let ft = raw_px[y * (row_bytes + 1)];
        let line = &raw_px[y * (row_bytes + 1) + 1..(y + 1) * (row_bytes + 1)];
        let mut cur = line.to_vec();
        for x in 0..row_bytes {
            let a = if x >= bpp { cur[x - bpp] } else { 0 };
            let b = prev[x];
            let c = if x >= bpp { prev[x - bpp] } else { 0 };
            let v = match ft {
                0 => 0,
                1 => a as i32,
                2 => b as i32,
                3 => ((a as i32) + (b as i32)) / 2,
                4 => {
                    let p = a as i32 + b as i32 - c as i32;
                    let (pa, pb, pc) = ((p - a as i32).abs(), (p - b as i32).abs(), (p - c as i32).abs());
                    if pa <= pb && pa <= pc { a as i32 } else if pb <= pc { b as i32 } else { c as i32 }
                }
                _ => return Err("PNG 行过滤类型无效".into()),
            };
            cur[x] = cur[x].wrapping_add(v as u8);
        }
        pixels[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(&cur);
        prev = cur;
    }
    Ok(PngImage { width, height, bpp, pixels })
}

impl PngImage {
    fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * self.bpp;
        let p = &self.pixels[i..i + self.bpp];
        match self.bpp {
            1 => [p[0], p[0], p[0], 255],
            2 => [p[0], p[0], p[0], p[1]],
            3 => [p[0], p[1], p[2], 255],
            _ => [p[0], p[1], p[2], p[3]],
        }
    }
}

// zlib 容器 + inflate。输出长度上界由 IHDR 推得，超出即视为非法压缩流
fn zlib_inflate(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let dec = flate2::read::ZlibDecoder::new(data);
    let mut out = Vec::with_capacity(max_out.min(8 * 1024 * 1024));
    dec.take(max_out as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("PNG 压缩流解析失败：{}", e))?;
    if out.len() > max_out {
        return Err("PNG 压缩流长度异常".into());
    }
    Ok(out)
}

// 图集读取：PNG 做逐格确定性切片；SVG 用 viewBox 虚拟裁切（无损、任意缩放）；
// 其它格式（WebP / 动图 GIF）整幅交给渲染层，作为待机帧等比铺满。
fn codex_read_atlas(
    raw: &[u8],
    kind: CodexKind,
    name: &str,
    files: &mut std::collections::BTreeMap<String, String>,
    rows: &mut Vec<(usize, usize, Vec<u16>)>,
) -> Result<(), String> {
    let (w, h) = codex_image_size(raw, kind).ok_or("无法读取图集尺寸，文件可能已损坏")?;
    if w != CODEX_ATLAS_W || h != CODEX_ATLAS_H {
        return Err(format!(
            "图集尺寸 {}×{} 不符合 Codex Pet Contract：必须 {}×{}（{} 列 × {} 行，单格 {}×{}）",
            w, h, CODEX_ATLAS_W, CODEX_ATLAS_H, CODEX_COLS, CODEX_ROWS, CODEX_CELL_W, CODEX_CELL_H
        ));
    }
    if raw.len() > CODEX_SHEET_MAX {
        return Err("图集超过 64 MB".into());
    }
    match kind {
        CodexKind::Svg => {
            let body = codex_svg_sanitize(&String::from_utf8_lossy(raw))?;
            let atlas = codex_svg_atlas(&body);
            let data = format!("data:image/svg+xml;base64,{}", base64_encode(atlas.as_bytes()));
            // SVG 图集是矢量切片：每行按契约最大帧数全部可用
            for row in 0..CODEX_ROWS {
                let frames = codex_row_max(row);
                files.insert(
                    format!("codex-row-{}-{}", row, CODEX_ROW_NAMES[row]),
                    data.clone(),
                );
                rows.push((row, frames, vec![120; frames]));
            }
            files.insert("spritesheet.svg".into(), data);
        }
        CodexKind::Png => codex_slice_png(raw, files, rows)?,
        _ => {
            // WebP / 动图：整幅按单帧播放，等比缩放进 192×208 格子
            files.insert(
                "spritesheet.webp".into(),
                format!("data:{};base64,{}", kind.mime(), base64_encode(raw)),
            );
            let delay = codex_gif_timing(raw).0.map(|d| (d.max(2) as u16) * 10).unwrap_or(120);
            rows.push((0, 1, vec![delay]));
        }
    }
    let _ = name;
    Ok(())
}

// Codex 行 -> DeskPet 日常状态：同义动作合并，缺失状态由前端回退 idle
fn codex_state_map(available: &[usize]) -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    let has = |row: usize| available.contains(&row);
    let put = |map: &mut serde_json::Map<String, Value>, st: &str, row: usize| {
        if !map.contains_key(st) && has(row) {
            map.insert(st.into(), Value::String(CODEX_ROW_NAMES[row].into()));
        }
    };
    put(&mut map, "idle", 0);
    let single = available.len() == 1; // WebP / 动图整幅只有一行，所有状态都用它
    put(&mut map, "work", if single { 0 } else { 7 }); // running：无方向性的「在干活」
    put(&mut map, "talk", if single { 0 } else { 6 }); // waiting：等待用户输入
    put(&mut map, "happy", if single { 0 } else { 3 }); // waving
    put(&mut map, "error", if single { 0 } else { 5 }); // failed
    put(&mut map, "click", if single { 0 } else { 4 }); // jumping
    put(&mut map, "drag", if single { 0 } else { 1 }); // running-right
    put(&mut map, "sleep", 0); // 契约没有睡眠行，回退待机
    if !map.contains_key("idle") {
        map.insert("idle".into(), Value::String("idle".into()));
    }
    map
}

// Codex 宠物包（zip）解析：只认 pet.json + spritesheet，严格校验契约
fn read_codex_zip(raw: &[u8]) -> Result<Value, String> {
    use std::io::Read;
    if raw.len() > SKIN_MAX_ZIP {
        return Err(format!("宠物包超过 {} MB 上限", SKIN_MAX_ZIP / 1024 / 1024));
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(raw))
        .map_err(|e| format!("不是有效的 zip：{}", e))?;
    if zip.len() > SKIN_MAX_ENTRIES {
        return Err("宠物包条目过多".into());
    }
    let mut total: u64 = 0;
    let mut entries: std::collections::BTreeMap<String, Vec<u8>> = std::collections::BTreeMap::new();
    let mut manifest: Option<Value> = None;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        if f.is_dir() {
            continue;
        }
        let name = f
            .mangled_name()
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("宠物包内文件名编码异常")?
            .to_string();
        // 只取 basename：即便条目写了 ../ 也无法逃出包外
        if name.starts_with('.') || name.contains('/') || name.contains('\\') {
            continue;
        }
        if f.size() > SKIN_MAX_FILE {
            return Err(format!("{} 超过 {} MB 单文件上限", name, SKIN_MAX_FILE / 1024 / 1024));
        }
        total += f.size();
        if total > SKIN_MAX_TOTAL {
            return Err("宠物包解压后总大小超限".into());
        }
        let mut buf = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut buf).map_err(|e| format!("读取 {} 失败：{}", name, e))?;
        if name.eq_ignore_ascii_case("pet.json") {
            let txt = String::from_utf8(buf).map_err(|_| "pet.json 不是 UTF-8 文本")?;
            manifest = Some(serde_json::from_str(&txt).map_err(|e| format!("pet.json 解析失败：{}", e))?);
            continue;
        }
        if codex_kind_of(&name).is_none() {
            continue;
        }
        entries.insert(name, buf);
    }
    let manifest = manifest.ok_or(
        "这不是 Codex 宠物包：缺少 pet.json（DeskPet 皮肤包请使用 .deskpet-skin.zip）",
    )?;
    if !manifest.is_object() {
        return Err("pet.json 必须是 JSON 对象".into());
    }
    let display = manifest["displayName"]
        .as_str()
        .or_else(|| manifest["name"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let fallback_id = manifest["id"].as_str().unwrap_or("").trim().to_string();
    if display.is_empty() && fallback_id.is_empty() {
        return Err("pet.json 缺少 id / displayName".into());
    }
    let display = if display.is_empty() {
        fallback_id.clone()
    } else {
        display
    };
    let mut id = codex_slug(&fallback_id);
    if id.is_empty() {
        id = codex_slug(&display);
    }
    if id.is_empty() {
        id = "codex-pet".into();
    }

    let declared = manifest["spritesheetPath"]
        .as_str()
        .unwrap_or("spritesheet.webp")
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("spritesheet.webp")
        .to_string();
    let sheet_kind = codex_kind_of(&declared).ok_or("spritesheetPath 必须是 .png / .webp / .gif / .svg")?;
    let (sheet_name, sheet_raw) = match entries.get(&declared) {
        Some(raw) => (declared.clone(), raw.clone()),
        None => entries
            .iter()
            .find(|(k, v)| {
                codex_kind_of(k) == Some(sheet_kind)
                    && codex_image_size(v, sheet_kind) == Some((CODEX_ATLAS_W, CODEX_ATLAS_H))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .ok_or_else(|| format!("pet.json 声明的 spritesheetPath（{}）在包内不存在", declared))?,
    };

    let mut files: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut rows: Vec<(usize, usize, Vec<u16>)> = Vec::new();
    codex_read_atlas(&sheet_raw, sheet_kind, &sheet_name, &mut files, &mut rows)?;
    let available: Vec<usize> = rows.iter().map(|(r, _, _)| *r).collect();
    let row_meta: Vec<Value> = rows
        .iter()
        .map(|(r, n, d)| {
            // 在行尾把 durations 延长到 8 个，前端按列改时长时不必处理变长数组
            let mut all = [0u16; 8];
            for (i, v) in d.iter().enumerate().take(8) {
                all[i] = *v;
            }
            json!({
                "name": CODEX_ROW_NAMES[*r],
                "row": r,
                "frames": n,
                "delay": 120,
                "durations": all,
            })
        })
        .collect();

    Ok(json!({
        "format": "codex",
        "schema": "codex-pet-contract-1",
        "name": cut_chars(&display, 40),
        "id": cut_chars(&id, 40),
        "description": cut_chars(manifest["description"].as_str().unwrap_or(""), 240),
        "version": manifest["version"].as_str().unwrap_or("codex"),
        "license": manifest["license"].as_str().unwrap_or(""),
        "spritesheetPath": sheet_name,
        "atlas": {
            "width": CODEX_ATLAS_W, "height": CODEX_ATLAS_H,
            "cellW": CODEX_CELL_W, "cellH": CODEX_CELL_H,
            "cols": CODEX_COLS, "rows": CODEX_ROWS,
            "transparent": true,
            "spec": "codex-pet-contract",
        },
        "rows": row_meta,
        "states": codex_state_map(&available),
        "files": files,
        "sounds": {},
        "byteSize": total,
        "ts": now_ms(),
    }))
}

// DeskPet -> Codex 导出：Codex 来源按原帧还原，其余来源按状态映射回填契约行
fn codex_export_pack(pack: &Value) -> Result<(String, String, Vec<u8>), String> {
    let files = pack["files"].as_object().ok_or("皮肤包没有图片资源")?;
    let raw_frames: std::collections::BTreeMap<(usize, usize), String> = pack["frames"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|f| {
                    Some((
                        (f["row"].as_u64()? as usize, f["col"].as_u64()? as usize),
                        f["src"].as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();

    let break_on_missing = pack["format"].as_str() == Some("codex");
    let mut rows: Vec<(usize, Vec<Vec<u8>>)> = Vec::new();
    for row in 0..CODEX_ROWS {
        let name = CODEX_ROW_NAMES[row];
        let mut cells: Vec<Vec<u8>> = Vec::new();
        for col in 0..codex_row_max(row) {
            // 非 Codex 来源不经过逐帧记录，直接整行回填
            if break_on_missing && !codex_row_has_frame(pack, files, row, col) {
                break;
            }
            // 1) 行内在渲染层维护过的帧：优先使用逐帧记录
            let frame_src = raw_frames
                .get(&(row, col))
                .map(|s| s.as_str())
                .or_else(|| {
                    files
                        .get(&format!("codex-frame-{}-{}.png", row, col))
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                });
            let cell = frame_src
                .and_then(codex_cell_from_url)
                .or_else(|| {
                    // 2) 兼容旧缓存：整行帧条被替换成了同一张 PNG
                    let row_src = files
                        .get(&format!("codex-row-{}-{}.png", row, name))
                        .and_then(|v| v.as_str())
                        .filter(|s| s.starts_with("data:image/png"))?;
                    let (_, payload) = row_src.split_once(',')?;
                    let img = png_decode(&base64_decode(payload).ok()?).ok()?;
                    if img.width == CODEX_CELL_W * codex_row_max(row) as u32 && img.height == CODEX_CELL_H {
                        Some(codex_cell_at(&img, col as u32))
                    } else {
                        codex_cell_from_url(row_src)
                    }
                });
            match cell {
                Some(c) => cells.push(c),
                None => break,
            }
        }
        // 3) 非 Codex 来源：从 DeskPet 状态映射回契约行（等比缩放 + 贴底）。
        //    DeskPet 皮肤包是「一状态一图」，整行复制同一张，保证每行帧数符合契约。
        if pack["format"].as_str() != Some("codex") {
            if let Some(cell) = codex_cell_from_state(pack, name) {
                cells.push(cell);
            }
        }
        if !cells.is_empty() {
            rows.push((row, cells));
        }
    }
    if rows.is_empty() {
        return Err("没有可导出的 Codex 行（需要至少一张待机图）".into());
    }
    let missing: Vec<&str> = (0..CODEX_ROWS)
        .filter(|r| !rows.iter().any(|(i, _)| i == r))
        .map(|r| CODEX_ROW_NAMES[r])
        .collect();

    // 4) 拼 8×9 图集：未使用的格子保持完全透明
    let mut canvas = vec![0u8; (CODEX_ATLAS_W * CODEX_ATLAS_H * 4) as usize];
    for (row, cells) in &rows {
        for (col, cell) in cells.iter().enumerate() {
            for y in 0..CODEX_CELL_H {
                let dst = ((row * CODEX_CELL_H as usize + y as usize) * CODEX_ATLAS_W as usize
                    + col * CODEX_CELL_W as usize)
                    * 4;
                let src = (y * CODEX_CELL_W) as usize * 4;
                canvas[dst..dst + CODEX_CELL_W as usize * 4]
                    .copy_from_slice(&cell[src..src + CODEX_CELL_W as usize * 4]);
            }
        }
    }
    let png = png_encode_rgba(CODEX_ATLAS_W, CODEX_ATLAS_H, &canvas)?;
    let display = pack["name"].as_str().unwrap_or("DeskPet 皮肤").trim();
    let display = if display.is_empty() { "DeskPet 皮肤" } else { display };
    let raw_id = pack["id"].as_str().unwrap_or("");
    let mut id = codex_slug(raw_id);
    if id.is_empty() {
        id = codex_slug(display);
    }
    if id.is_empty() {
        id = "deskpet-skin".into();
    }
    let mut manifest = json!({
        "id": id,
        "displayName": display,
        "description": pack["description"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("由 DeskPet 导出的 Codex 宠物：{}", cut_chars(display, 32))),
        "spritesheetPath": "spritesheet.png",
    });
    if !missing.is_empty() {
        manifest["deskpetNotes"] = json!({
            "missingRows": missing,
            "source": "deskpet",
        });
    }
    Ok((id, serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?, png))
}

// 帧是否存在由 rows[].frames 决定（Codex 来源），否则看逐帧记录里是否出现过
fn codex_row_has_frame(pack: &Value, files: &serde_json::Map<String, Value>, row: usize, col: usize) -> bool {
    let codex_frames = pack["rows"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["row"].as_u64() == Some(row as u64)))
        .and_then(|r| r["frames"].as_u64())
        .map(|n| (col as u64) < n);
    match codex_frames {
        Some(has) => has,
        None => files
            .get(&format!("codex-frame-{}-{}.png", row, col))
            .map(|v| v.as_str().map(|s| !s.is_empty()).unwrap_or(true))
            .unwrap_or(false),
    }
}

fn codex_cell_at(img: &PngImage, col: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((CODEX_CELL_W * CODEX_CELL_H * 4) as usize);
    for y in 0..CODEX_CELL_H {
        for x in 0..CODEX_CELL_W {
            out.extend_from_slice(&img.pixel(col * CODEX_CELL_W + x, y));
        }
    }
    out
}

fn codex_cell_from_url(url: &str) -> Option<Vec<u8>> {
    let (_, payload) = url.split_once(',')?;
    let raw = base64_decode(payload).ok()?;
    let img = png_decode(&raw).ok()?;
    if img.width == CODEX_CELL_W && img.height == CODEX_CELL_H {
        Some(codex_cell_rgba(&img))
    } else {
        None
    }
}

fn codex_cell_rgba(img: &PngImage) -> Vec<u8> {
    let mut out = Vec::with_capacity((CODEX_CELL_W * CODEX_CELL_H * 4) as usize);
    for y in 0..CODEX_CELL_H {
        for x in 0..CODEX_CELL_W {
            out.extend_from_slice(&img.pixel(x, y));
        }
    }
    out
}

// 状态 -> 行：talk 优先取 waiting 语义（同一动作），其余按行名直取
fn codex_cell_from_state(pack: &Value, row_name: &str) -> Option<Vec<u8>> {
    let files = pack["files"].as_object()?;
    let state = match row_name {
        "idle" => "idle",
        "running" => "work",
        "waiting" => "talk",
        "waving" => "happy",
        "failed" => "error",
        "jumping" => "click",
        "running-right" => "drag",
        "running-left" => "drag",
        _ => return None,
    };
    // 依次尝试：显式映射的帧 -> 该状态的映射文件 -> 同名 PNG 资源
    let states = pack["states"].as_object();
    let mut urls: Vec<String> = Vec::new();
    if let Some(file) = states.and_then(|m| m.get(state)).and_then(|v| v.as_str()) {
        if let Some(u) = files.get(file).and_then(|v| v.as_str()) {
            urls.push(u.to_string());
        }
    }
    for (k, v) in files.iter() {
        if k.to_lowercase().ends_with(".png") {
            if let Some(u) = v.as_str().filter(|u| u.starts_with("data:image/png")) {
                urls.push(u.to_string());
                break;
            }
        }
    }
    let mut decoded = None;
    for url in urls.iter().filter(|u| u.starts_with("data:image/png")) {
        if let Some((_, payload)) = url.split_once(',') {
            if let Some(img) = base64_decode(payload).ok().and_then(|raw| png_decode(&raw).ok()) {
                decoded = Some(img);
                break;
            }
        }
    }
    let img = decoded?;
    let mut out = vec![0u8; (CODEX_CELL_W * CODEX_CELL_H * 4) as usize];
    // 等比缩放进格子并底部居中（Codex 要求同一条地面线）
    let scale = (CODEX_CELL_W as f64 / img.width as f64)
        .min(CODEX_CELL_H as f64 / img.height as f64);
    let w = (img.width as f64 * scale).round().max(1.0) as u32;
    let h = (img.height as f64 * scale).round().max(1.0) as u32;
    let ox = (CODEX_CELL_W - w) / 2;
    let oy = CODEX_CELL_H - h;
    for y in 0..h {
        for x in 0..w {
            let sx = (x as f64 / scale).min((img.width - 1) as f64) as u32;
            let sy = (y as f64 / scale).min((img.height - 1) as f64) as u32;
            let p = img.pixel(sx, sy);
            let o = (((y + oy) * CODEX_CELL_W + x + ox) * 4) as usize;
            out[o..o + 4].copy_from_slice(&p);
        }
    }
    Some(out)
}

fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

// 渲染层只传 base64（Tauri IPC 的数组序列化开销很大）
#[tauri::command]
fn skin_pack_import(data: String) -> Result<Value, String> {
    let raw = base64_decode(&data).map_err(|e| format!("皮肤包数据无效：{}", e))?;
    read_skin_zip(&raw)
}

// FR-SKN-003：Codex 宠物包（pet.json + 8×9 图集）导入 / 导出
#[tauri::command]
fn codex_pet_import(data: String) -> Result<Value, String> {
    let raw = base64_decode(&data).map_err(|e| format!("宠物包数据无效：{}", e))?;
    read_codex_zip(&raw)
}

#[tauri::command]
fn codex_pet_export(app: AppHandle, pack: Value) -> Result<String, String> {
    let (id, manifest, png) = codex_export_pack(&pack)?;
    let dir = app_export_dir(&app)?.join("codex-pets").join(sanitize_export_filename(&id)?);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("spritesheet.png"), png).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("pet.json"), manifest).map_err(|e| e.to_string())?;
    Ok(dir.to_string_lossy().to_string())
}

fn base64_decode(s: &str) -> Result<Vec<u8>, &'static str> {
    let mut buf: Vec<u8> = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' => continue,
            _ => return Err("非 base64 字符"),
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            buf.push((acc >> bits) as u8);
        }
    }
    Ok(buf)
}

// 皮肤维护：把前端维护后的皮肤包重新打包为 .deskpet-skin.zip（导出 / 备份）
fn is_safe_skin_entry(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.chars().any(|c| c.is_control())
}

fn data_url_bytes(data: &str) -> Result<(String, Vec<u8>), String> {
    let (meta, payload) = data.split_once(',').ok_or("资源不是有效的 data URL")?;
    if !meta.starts_with("data:") || !meta.contains(";base64") {
        return Err("资源不是 base64 data URL".into());
    }
    let mime = meta[5..]
        .split(';')
        .next()
        .unwrap_or("application/octet-stream")
        .to_string();
    let bytes = base64_decode(payload).map_err(|e| format!("资源 base64 解码失败：{}", e))?;
    Ok((mime, bytes))
}

fn skin_zip_bytes(pack: &Value) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let files = pack["files"].as_object().ok_or("皮肤包没有图片资源")?;
    let sounds = pack["sounds"].as_object();
    let states = pack["states"].as_object();

    // 只导出九个标准状态中真实存在的映射，避免把损坏的引用写进新包
    let mut state_map = serde_json::Map::new();
    if let Some(states) = states {
        for st in SKIN_STATES {
            let Some(name) = states.get(st).and_then(|v| v.as_str()) else {
                continue;
            };
            if files.contains_key(name) && is_safe_skin_entry(name) {
                state_map.insert(st.to_string(), Value::String(name.to_string()));
            }
        }
    }
    if state_map.is_empty() {
        return Err("没有可导出的状态图片".into());
    }

    let name = pack["name"].as_str().unwrap_or("我的皮肤").trim();
    let name = if name.is_empty() { "我的皮肤" } else { name };
    let mut manifest = json!({
        "name": name,
        "version": pack["version"].as_str().unwrap_or("1.0"),
        "states": state_map,
    });
    if let Some(groups) = pack["group"].as_object() {
        let mut group = serde_json::Map::new();
        for (k, v) in groups {
            let Some(name) = v.as_str() else { continue };
            if files.contains_key(name) && is_safe_skin_entry(name) {
                group.insert(k.clone(), Value::String(name.to_string()));
            }
        }
        if !group.is_empty() {
            manifest["group"] = Value::Object(group);
        }
    }
    let mut sound_map = serde_json::Map::new();
    if let Some(sounds) = sounds {
        for (k, v) in sounds {
            let Some(data) = v.as_str() else { continue };
            // 前端 sounds 以「键 -> data URL」保存，导出时按 key 生成文件名
            let mime = data.split_once(',').map(|(m, _)| m).unwrap_or("");
            let ext = if mime.contains("mpeg") {
                "mp3"
            } else if mime.contains("wav") {
                "wav"
            } else {
                "ogg"
            };
            let safe = format!("{}.{}", k, ext)
                .chars()
                .filter(|c| !r#"\/:*?"<>|"#.contains(*c) && !c.is_control())
                .collect::<String>();
            if is_safe_skin_entry(&safe) {
                sound_map.insert(k.clone(), Value::String(safe));
            }
        }
    }
    if !sound_map.is_empty() {
        manifest["sound"] = Value::Object(sound_map.clone());
    }

    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("skin.json", opts)
        .map_err(|e| format!("写入 skin.json 失败：{}", e))?;
    zip.write_all(manifest.to_string().as_bytes())
        .map_err(|e| format!("写入 skin.json 失败：{}", e))?;

    // 只写入仍被状态机或 group 引用的图片；未引用资源由维护工具的「清理」显式处理
    let mut referenced: std::collections::BTreeSet<String> = manifest["states"]
        .as_object()
        .map(|m| m.values().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect())
        .unwrap_or_default();
    if let Some(group) = manifest["group"].as_object() {
        referenced.extend(
            group
                .values()
                .filter_map(|v| v.as_str())
                .map(|s| s.to_string()),
        );
    }
    for file_name in referenced {
        if !is_safe_skin_entry(&file_name) {
            continue;
        }
        let Some(data) = files.get(&file_name).and_then(|v| v.as_str()) else {
            continue;
        };
        let (_, bytes) = data_url_bytes(data)?;
        zip.start_file(file_name.as_str(), opts)
            .map_err(|e| format!("写入 {} 失败：{}", file_name, e))?;
        zip.write_all(&bytes)
            .map_err(|e| format!("写入 {} 失败：{}", file_name, e))?;
    }

    // 音效按 manifest.sound 的 key 保存，重新导入时即使被按文件名索引也不影响提醒音回退
    if let Some(sounds) = sounds {
        for (key, data) in sounds {
            let Some(data) = data.as_str() else { continue };
            let Some(entry) = sound_map.get(key).and_then(|v| v.as_str()) else {
                continue;
            };
            let (_, bytes) = data_url_bytes(data)?;
            zip.start_file(entry, opts)
                .map_err(|e| format!("写入 {} 失败：{}", entry, e))?;
            zip.write_all(&bytes)
                .map_err(|e| format!("写入 {} 失败：{}", entry, e))?;
        }
    }

    let cursor = zip
        .finish()
        .map_err(|e| format!("生成皮肤包失败：{}", e))?;
    Ok(cursor.into_inner())
}

#[tauri::command]
fn skin_pack_export(app: AppHandle, pack: Value) -> Result<String, String> {
    let bytes = skin_zip_bytes(&pack)?;
    let dir = app_export_dir(&app)?;
    let name = pack["name"].as_str().unwrap_or("deskpet-skin").trim();
    let name = if name.is_empty() { "deskpet-skin" } else { name };
    let safe = sanitize_export_filename(&format!("{}.deskpet-skin.zip", name))?;
    let path = dir.join(&safe);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
fn skin_image_export(app: AppHandle, name: String, data: String) -> Result<String, String> {
    let (mime, bytes) = data_url_bytes(&data)?;
    let ext = if mime.contains("gif") {
        "gif"
    } else if mime.contains("webp") {
        "webp"
    } else {
        "png"
    };
    let dir = app_export_dir(&app)?;
    let raw = name.trim();
    let stem = std::path::Path::new(raw)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("skin-image");
    let safe = sanitize_export_filename(&format!("{}.{}", stem, ext))?;
    let path = dir.join(&safe);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
fn clipboard_read() -> Result<Value, String> {
    let text = clipboard_read_text().ok_or("剪贴板中没有纯文本")?;
    Ok(json!({"text": cut_chars(&text, 8000), "truncated": text.chars().count() > 8000}))
}

#[tauri::command]
fn tool_auth_reply(ctx: tauri::State<AppCtx>, id: String, allow: bool, remember: bool) -> Result<(), String> {
    let w = ctx
        .tool_wait
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id)
        .ok_or("授权请求已过期或已被处理")?;
    // 接收端已超时退出时发送会失败，属于正常情况
    let _ = w.tx.send(ToolDecision { allow, remember });
    Ok(())
}

// 授权 id 需要唯一（同一毫秒内可能连续发起多个工具调用）
fn rand_suffix() -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{:x}", n)
}

#[tauri::command]
fn chat_stop(ctx: tauri::State<AppCtx>) {
    ctx.stop.store(true, Ordering::SeqCst);
    ctx.chat_cancelled.store(true, Ordering::SeqCst);
}

#[tauri::command]
fn pet_clicked(app: AppHandle) -> Result<(), String> {
    show_bubble(&app)
}

#[tauri::command]
fn pet_save_pos(app: AppHandle, ctx: tauri::State<AppCtx>) -> Result<(), String> {
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    let pos = pet.outer_position().map_err(|e| e.to_string())?;
    let size = pet.outer_size().map_err(|e| e.to_string())?;
    // 拖动可能停在屏幕边缘外：先夹回工作区再存，避免下次启动 / 显示时人物「消失」
    let (x, y) = place_pet(&pet, pos.x, pos.y, size.width as i32, size.height as i32);
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["petPos"] = json!({"x": x, "y": y});
    }
    persist_state(&ctx);
    Ok(())
}

// ================= 桌面散步（低优先级行为） =================
// 移动策略遵循设计方案：窗口只做低频、小幅位置跟随，行走动画由前端承担。
// 这里负责三件事：给出当前显示器工作区与可移动范围、按步长移动并夹紧、
// 每一步重新检查免打扰 / 专注模式 / 全屏应用，保证随时可以自动叫停。

#[derive(Clone, Copy)]
struct WalkFlags {
    enabled: bool,
    focus: bool,
    dnd: bool,
}

fn walk_flags(st: &Value) -> WalkFlags {
    WalkFlags {
        enabled: st["settings"]["walk"]["enabled"].as_bool().unwrap_or(false),
        focus: st["settings"]["focusMode"].as_bool().unwrap_or(false),
        dnd: dnd_active(st),
    }
}

fn walk_suppressed(st: &Value) -> Option<&'static str> {
    let f = walk_flags(st);
    if !warm_unlocked(st, "walk") {
        return Some("locked");
    }
    if !f.enabled {
        return Some("disabled");
    }
    if f.dnd {
        return Some("dnd");
    }
    if f.focus {
        return Some("focus");
    }
    if platform::foreground_is_fullscreen() {
        return Some("fullscreen");
    }
    None
}

#[tauri::command]
fn pet_walk_info(app: AppHandle, ctx: tauri::State<AppCtx>) -> Result<Value, String> {
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    let pos = pet.outer_position().map_err(|e| e.to_string())?;
    let size = pet.outer_size().map_err(|e| e.to_string())?;
    let dpi = sf(&pet);
    let w = size.width as i32;
    let h = size.height as i32;
    let work = work_area_at(pos.x + w / 2, pos.y + h / 2);
    let (flags, walk_locked) = {
        let st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        (walk_flags(&st), !warm_unlocked(&st, "walk"))
    };
    let fullscreen = platform::foreground_is_fullscreen();
    let bubble = bubble_visible(&app);
    Ok(json!({
        "x": pos.x,
        "y": pos.y,
        "width": w,
        "height": h,
        "dpi": dpi,
        "minX": work.left,
        "maxX": (work.right - w).max(work.left),
        "minY": work.top,
        "maxY": (work.bottom - h).max(work.top),
        "enabled": flags.enabled,
        "focus": flags.focus,
        "dnd": flags.dnd,
        "fullscreen": fullscreen,
        "bubble": bubble,
        "locked": walk_locked,
        "suppressed": walk_locked || !flags.enabled || flags.focus || flags.dnd || fullscreen || bubble,
    }))
}

// dx / dy 使用 CSS px（逻辑像素）。返回实际落点与是否被工作区边界夹住。
// 每步都重新检查抑制条件：全屏应用 / 免打扰一旦出现，立即返回 stop。
#[tauri::command]
fn pet_walk_move(
    app: AppHandle,
    ctx: tauri::State<AppCtx>,
    dx: f64,
    dy: f64,
) -> Result<Value, String> {
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    let pos = pet.outer_position().map_err(|e| e.to_string())?;
    let size = pet.outer_size().map_err(|e| e.to_string())?;
    let dpi = sf(&pet);
    {
        let st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(reason) = walk_suppressed(&st) {
            return Ok(json!({"stop": true, "reason": reason, "x": pos.x, "y": pos.y}));
        }
    }
    // 对话气泡打开时不再散步：气泡需要相对宠物稳定定位，继续移动会让它左右漂移
    if bubble_visible(&app) {
        return Ok(json!({"stop": true, "reason": "bubble", "x": pos.x, "y": pos.y}));
    }
    let step_x = (dx * dpi).round() as i32;
    let step_y = (dy * dpi).round() as i32;
    if step_x == 0 && step_y == 0 {
        return Ok(json!({"stop": false, "clamped": false, "x": pos.x, "y": pos.y}));
    }
    let nx = pos.x + step_x;
    let ny = pos.y + step_y;
    let (x, y) = place_pet(&pet, nx, ny, size.width as i32, size.height as i32);
    // P2 多显示器：带回落点所在显示器的实时工作区与 dpi。前端每步据此刷新掉头
    // 边界，并按 dpi 归一化下一步的 CSS 步长；跨屏后不会沿用起步时的旧边界。
    let dpi_now = sf(&pet);
    let w = size.width as i32;
    let work = work_area_at(x + w / 2, y + size.height as i32 / 2);
    Ok(json!({
        "stop": false,
        "clamped": x != nx || y != ny,
        "x": x,
        "y": y,
        "dpi": dpi_now,
        "minX": work.left,
        "maxX": (work.right - w).max(work.left),
    }))
}

#[tauri::command]
fn set_walk_enabled(
    app: AppHandle,
    ctx: tauri::State<AppCtx>,
    on: bool,
) -> Result<(), String> {
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st["settings"]["walk"].is_object() {
            st["settings"]["walk"] = json!({"enabled": false, "idleSec": 120, "maxPerCycle": 1, "distance": "medium"});
        }
        st["settings"]["walk"]["enabled"] = json!(on);
    }
    persist_state(&ctx);
    rebuild_tray(&app);
    let _ = app.emit("state-changed", json!({"origin": "backend", "walk": on}));
    Ok(())
}

#[tauri::command]
fn set_focus_mode(
    app: AppHandle,
    ctx: tauri::State<AppCtx>,
    on: bool,
) -> Result<(), String> {
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["focusMode"] = json!(on);
    }
    persist_state(&ctx);
    rebuild_tray(&app);
    let _ = app.emit("state-changed", json!({"origin": "backend", "focusMode": on}));
    Ok(())
}

// 鼠标左键当前是否按下。用于在 startDragging 之后轮询拖动是否结束：
// Windows 的系统拖动由 PostMessageW(WM_NCLBUTTONDOWN) 进入系统模态循环，
// 前端收不到可靠的 mouseup，只能靠按键状态判断。
#[tauri::command]
fn mouse_left_down() -> bool {
    platform::mouse_left_down()
}

// 左键按下且光标在宠物窗口外：菜单打开时用于感知点击了其他软件/桌面。
// 窗口内的点击仍由前端 mousedown 处理，避免误伤菜单内部操作。
#[tauri::command]
fn pet_click_outside(app: AppHandle) -> Result<bool, String> {
    if !mouse_left_down() {
        return Ok(false);
    }
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    let pos = pet.outer_position().map_err(|e| e.to_string())?;
    let size = pet.outer_size().map_err(|e| e.to_string())?;
    let Some((px, py)) = platform::cursor_pos() else {
        return Ok(false);
    };
    let inside = px >= pos.x
        && px < pos.x + size.width as i32
        && py >= pos.y
        && py < pos.y + size.height as i32;
    Ok(!inside)
}

// 菜单打开期间在后台线程高频检测「左键按下且光标在窗口外」。
// 前端轮询间隔较大时会漏掉快速点击，这里用 12ms 采样并直接发事件。
static MENU_WATCH_GEN: AtomicU64 = AtomicU64::new(0);

#[tauri::command]
fn pet_outside_watch_start(app: AppHandle) -> Result<u64, String> {
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    let pos = pet.outer_position().map_err(|e| e.to_string())?;
    let size = pet.outer_size().map_err(|e| e.to_string())?;
    let gen = MENU_WATCH_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let x0 = pos.x;
    let y0 = pos.y;
    let x1 = pos.x + size.width as i32;
    let y1 = pos.y + size.height as i32;
    std::thread::spawn(move || {
        while MENU_WATCH_GEN.load(Ordering::SeqCst) == gen {
            if mouse_left_down() {
                if let Some((px, py)) = platform::cursor_pos() {
                    let inside = px >= x0 && px < x1 && py >= y0 && py < y1;
                    if !inside {
                        let _ = app.emit_to("pet", "pet-outside-click", ());
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(12));
        }
    });
    Ok(gen)
}

// 只停自己那一次启动的监听；若菜单已重新打开（generation 已变），旧 stop 不会误杀新监听。
#[tauri::command]
fn pet_outside_watch_stop(gen: u64) {
    let _ = MENU_WATCH_GEN.compare_exchange(
        gen,
        gen.wrapping_add(1),
        Ordering::SeqCst,
        Ordering::SeqCst,
    );
}

#[tauri::command]
fn pet_set_size(app: AppHandle, w: f64, h: f64) -> Result<(), String> {
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    let pos = pet.outer_position().map_err(|e| e.to_string())?;
    let size = pet.outer_size().map_err(|e| e.to_string())?;
    let new_w = (w * sf(&pet)) as i32;
    let new_h = (h * sf(&pet)) as i32;
    let new_x = pos.x + size.width as i32 / 2 - new_w / 2;
    let new_y = pos.y + size.height as i32 - new_h;
    pet.set_size(Size::Logical(LogicalSize::new(w, h)))
        .map_err(|e| e.to_string())?;
    place_pet(&pet, new_x, new_y, new_w, new_h);
    Ok(())
}

// 右键菜单布局：保持宠物屏幕位置不变，按工作区空间决定菜单在宠物左/右侧，
// 再把宠物窗口扩展到刚好容纳菜单。返回窗口内宠物偏移与菜单可用区域（CSS px）。
#[tauri::command]
fn pet_menu_layout(app: AppHandle, menu_w: f64, gap: f64) -> Result<Value, String> {
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    let pos = pet.outer_position().map_err(|e| e.to_string())?;
    let size = pet.outer_size().map_err(|e| e.to_string())?;
    let dpi = sf(&pet);
    let pet_left = pos.x as f64 / dpi;
    let pet_top = pos.y as f64 / dpi;
    let pet_w = size.width as f64 / dpi;
    let pet_h = size.height as f64 / dpi;
    let work = work_area_at(
        pos.x + size.width as i32 / 2,
        pos.y + size.height as i32 / 2,
    );
    let work_l = work.left as f64 / dpi;
    let work_t = work.top as f64 / dpi;
    let work_r = work.right as f64 / dpi;
    let work_b = work.bottom as f64 / dpi;
    // 普通态宠物窗口就是宠物本体，用宽度反推缩放。菜单本身不随宠物缩放，
    // 因此窗口至少要放得下「边距 + 宠物 + 间距 + 菜单」，高度至少 440；
    // 同时不超过工作区，避免大缩放在小屏幕上把透明窗口盖到任务栏上。
    let scale = (pet_w / 120.0).clamp(0.1, 4.0);
    let need_w = 70.0 * scale + pet_w + gap.max(0.0) + menu_w.max(160.0);
    let win_w = (500.0 * scale)
        .max(need_w)
        .min((work_r - work_l).max(pet_w));
    let win_h = (440.0 * scale)
        .max(440.0)
        .min((work_b - work_t).max(pet_h));

    // 菜单优先放右侧；右侧放不下再放左侧；两侧都不够时选空间更大的一侧。
    let need = menu_w.max(160.0) + gap.max(0.0);
    let room_right = work_r - (pet_left + pet_w);
    let room_left = pet_left - work_l;
    let side = if room_right >= need {
        "right"
    } else if room_left >= need {
        "left"
    } else if room_right >= room_left {
        "right"
    } else {
        "left"
    };

    // 水平：宠物距窗口对应侧留 70*scale（窗口被工作区收窄时相应缩小）；窗口尽量夹在工作区内。
    let margin = (70.0 * scale).min(((win_w - pet_w) / 2.0).max(0.0));
    let pet_off_x = if side == "right" {
        margin
    } else {
        win_w - margin - pet_w
    };
    let mut win_left = pet_left - pet_off_x;
    let max_left = (work_r - win_w).max(work_l);
    win_left = win_left.clamp(work_l, max_left);

    // 垂直：窗口尽量落在工作区内并让宠物居中；宠物屏幕位置不变。
    let mut win_top = pet_top - (win_h - pet_h) / 2.0;
    let max_top = (work_b - win_h).max(work_t);
    win_top = win_top.clamp(work_t, max_top);
    let pet_off_y = (pet_top - win_top).clamp(0.0, (win_h - pet_h).max(0.0));
    win_top = pet_top - pet_off_y;

    let new_x = (win_left * dpi).round() as i32;
    let new_y = (win_top * dpi).round() as i32;
    pet.set_size(Size::Logical(LogicalSize::new(win_w, win_h)))
        .map_err(|e| e.to_string())?;
    pet.set_position(Position::Physical(PhysicalPosition::new(new_x, new_y)))
        .map_err(|e| e.to_string())?;

    // 物理像素取整后回算，保证菜单 bounds 与实际窗口位置一致
    let win_left = new_x as f64 / dpi;
    let win_top = new_y as f64 / dpi;
    let pet_off_x = pet_left - win_left;
    let pet_off_y = pet_top - win_top;
    let bounds = json!({
        "left": (work_l - win_left).max(0.0),
        "top": (work_t - win_top).max(0.0),
        "right": (work_r - win_left).min(win_w),
        "bottom": (work_b - win_top).min(win_h),
    });
    Ok(json!({
        "width": win_w,
        "height": win_h,
        "petLeft": pet_off_x,
        "petTop": pet_off_y,
        "side": side,
        "bounds": bounds,
    }))
}

// 以宠物屏幕位置为锚调整窗口大小/位置。cur_* 为当前窗口内宠物偏移，
// new_* 为调整后窗口内宠物偏移（均为 CSS px），用于右键菜单开合时避免角色跳动。
#[tauri::command]
fn pet_resize_keep(
    app: AppHandle,
    w: f64,
    h: f64,
    cur_pet_x: f64,
    cur_pet_y: f64,
    new_pet_x: f64,
    new_pet_y: f64,
) -> Result<(), String> {
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    let dpi = sf(&pet);
    let pos = pet.outer_position().map_err(|e| e.to_string())?;
    let pet_x = pos.x as f64 + cur_pet_x * dpi;
    let pet_y = pos.y as f64 + cur_pet_y * dpi;
    let new_x = (pet_x - new_pet_x * dpi).round() as i32;
    let new_y = (pet_y - new_pet_y * dpi).round() as i32;
    pet.set_size(Size::Logical(LogicalSize::new(w, h)))
        .map_err(|e| e.to_string())?;
    place_pet(&pet, new_x, new_y, (w * dpi).round() as i32, (h * dpi).round() as i32);
    Ok(())
}

#[tauri::command]
fn set_pet_scale(app: AppHandle, ctx: tauri::State<AppCtx>, scale: f64) -> Result<(), String> {
    let scale = scale.clamp(0.5, 2.0);
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["petScale"] = json!(scale);
    }
    persist_state(&ctx);
    // 缩放以「底边中点」为锚点重排，并夹回工作区：贴边放大时不会把宠物顶出屏幕
    let (pos, size) = (pet.outer_position(), pet.outer_size());
    if let (Ok(p), Ok(sz)) = (pos, size) {
        let dpi = sf(&pet);
        let nw = (120.0 * scale * dpi).round() as i32;
        let nh = (112.0 * scale * dpi).round() as i32;
        let nx = p.x + sz.width as i32 / 2 - nw / 2;
        let ny = p.y + sz.height as i32 - nh;
        let _ = pet.set_size(Size::Logical(LogicalSize::new(120.0 * scale, 112.0 * scale)));
        // 记录夹紧后的真实位置，否则贴边缩放后下次仍按越界坐标重排
        let (fx, fy) = place_pet(&pet, nx, ny, nw, nh);
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["petPos"] = json!({"x": fx, "y": fy});
        drop(st);
        persist_state(&ctx);
    } else {
        let _ = pet.set_size(Size::Logical(LogicalSize::new(120.0 * scale, 112.0 * scale)));
    }
    // 前端据此更新 petSc 与舞台 transform（此前无事件导致缩放视觉失效）
    let _ = app.emit_to("pet", "state-changed", json!({"origin": "backend"}));
    Ok(())
}

#[tauri::command]
fn set_click_through(app: AppHandle, ctx: tauri::State<AppCtx>, on: bool) -> Result<(), String> {
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    pet.set_ignore_cursor_events(on).map_err(|e| e.to_string())?;
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["clickThrough"] = json!(on);
    }
    persist_state(&ctx);
    rebuild_tray(&app);
    let _ = app.emit("click-through-changed", json!({"on": on}));
    Ok(())
}

#[tauri::command]
fn set_pet_taskbar(app: AppHandle, ctx: tauri::State<AppCtx>, show: bool) -> Result<(), String> {
    // FR-PET-003：宠物窗口默认不显示任务栏图标，用户可配置
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    pet.set_skip_taskbar(!show).map_err(|e| e.to_string())?;
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["showInTaskbar"] = json!(show);
    }
    persist_state(&ctx);
    let _ = app.emit("state-changed", json!({"origin": "backend"}));
    Ok(())
}

#[tauri::command]
fn set_pet_always_on_top(app: AppHandle, ctx: tauri::State<AppCtx>, on: bool) -> Result<(), String> {
    // FR-PET-002：默认置顶，支持配置（关闭后普通层级）
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    pet.set_always_on_top(on).map_err(|e| e.to_string())?;
    apply_top_level(&pet, on);
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["alwaysOnTop"] = json!(on);
    }
    persist_state(&ctx);
    let _ = app.emit("state-changed", json!({"origin": "backend"}));
    Ok(())
}

#[tauri::command]
fn privacy_info(app: AppHandle, ctx: tauri::State<AppCtx>) -> Value {
    // FR-SYS-003 / 3.2.4 / NFR-PRV-001~003：隐私页所需事实，只读且不包含任何密钥内容
    let dir = app
        .path()
        .app_data_dir()
        .map(|d| d.to_string_lossy().to_string())
        .unwrap_or_default();
    let legacy_plaintext = {
        let st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["providers"]
            .as_array()
            .map(|a| {
                a.iter().any(|p| {
                    p.get("apiKey")
                        .and_then(|v| v.as_str())
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false)
    };
    json!({
        "dataDir": dir,
        // 仅返回中性技术标识，文案与语言由前端 i18n 决定，避免英文界面出现中文
        "keyStoreName": KEY_SERVICE,
        "keyStore": "系统小盒子",
        "telemetry": false,
        "localOnly": true,
        "legacyPlaintextKeys": legacy_plaintext,
    })
}

// P-09：本地诊断包。只导出运行环境、计数、脱敏设置快照与日志尾部；
// 不包含会话正文、记忆正文、提醒内容、供应商密钥或皮肤资源。
#[tauri::command]
fn diagnostics_export(app: AppHandle, ctx: tauri::State<AppCtx>) -> Result<String, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let log_path = dir.join("deskpet.log");
    let log_tail = std::fs::read_to_string(&log_path)
        .map(|s| {
            let tail: String = s.lines().rev().take(200).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            redact_secrets(&tail)
        })
        .unwrap_or_default();

    let (counts, settings, grants_count, grants_recent) = {
        let st = state_lock(&ctx);
        let tool = &st["settings"]["toolSettings"];
        let counts = state_counts(&st);
        // 白名单式设置快照：新增字段不会自动进入诊断包，避免无意泄露。
        let settings = json!({
            "lang": st["settings"]["lang"],
            "chatter": st["settings"]["chatter"],
            "chatterWindow": [st["settings"]["chatterStart"].clone(), st["settings"]["chatterEnd"].clone()],
            "context": st["settings"]["context"].clone(),
            "clipboardWatch": st["settings"]["clipboardWatch"],
            "health": st["settings"]["health"].clone(),
            "dnd": [st["settings"]["dnd"].clone(), st["settings"]["dndStart"].clone(), st["settings"]["dndEnd"].clone()],
            "lowFps": st["settings"]["lowFps"],
            "alwaysOnTop": st["settings"]["alwaysOnTop"],
            "updateAuto": st["settings"]["updateAuto"],
            "tools": {
                "enabled": tool["enabled"],
                "auth": tool["auth"].clone(),
                "openWhitelist": tool["openWhitelist"].clone(),
            },
        });
        let grants = tool["grants"].as_array();
        (
            counts,
            settings,
            grants.map(|a| a.len()).unwrap_or(0),
            grants.map(|a| a.iter().take(20).cloned().collect::<Vec<_>>()).unwrap_or_default(),
        )
    };

    let report = json!({
        "schema": 1,
        "generatedAt": chrono_now(),
        "app": {
            "name": "DeskPet",
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "dataDir": dir.to_string_lossy(),
        },
        "counts": counts,
        "settings": settings,
        "toolGrants": {
            "count": grants_count,
            "recent": grants_recent,
        },
        "contains": {"chatContent": false, "memoryContent": false, "secrets": false, "skinAssets": false},
        "logTail": log_tail,
    });

    let out_dir = app_export_dir(&app)?;
    let stamp: String = chrono_now().chars().filter(|c| c.is_ascii_digit()).collect();
    let path = out_dir.join(format!("deskpet-diagnostics-{}.json", stamp));
    std::fs::write(&path, serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    log_event(&app, "info", "diagnostics.export", &format!("已生成诊断包：{}", path.to_string_lossy()));
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
fn set_pet_visible(app: AppHandle, ctx: tauri::State<AppCtx>, visible: bool) -> Result<(), String> {
    let pet = app.get_webview_window("pet").ok_or("pet 窗口不存在")?;
    if visible {
        pet.show().map_err(|e| e.to_string())?;
    } else {
        let _ = hide_bubble(&app);
        pet.hide().map_err(|e| e.to_string())?;
    }
    *ctx.pet_visible.lock().unwrap_or_else(|e| e.into_inner()) = visible;
    rebuild_tray(&app);
    Ok(())
}

#[tauri::command]
fn reset_pet_pos(app: AppHandle, ctx: tauri::State<AppCtx>) -> Result<(), String> {
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["petPos"] = Value::Null;
    }
    persist_state(&ctx);
    position_pet(&app);
    Ok(())
}

#[tauri::command]
fn show_bubble_cmd(app: AppHandle) -> Result<(), String> {
    show_bubble(&app)
}

#[tauri::command]
fn hide_bubble_cmd(app: AppHandle) -> Result<(), String> {
    hide_bubble(&app)
}

#[tauri::command]
fn bubble_resize(app: AppHandle, ctx: tauri::State<AppCtx>, height: f64) -> Result<(), String> {
    let bubble = app.get_webview_window("bubble").ok_or("bubble 窗口不存在")?;
    let scale = sf(&bubble);
    let h_log = height.clamp(80.0, 360.0);
    let new_h = (h_log * scale).round() as u32;
    let pos = bubble.outer_position().map_err(|e| e.to_string())?;
    let size = bubble.outer_size().map_err(|e| e.to_string())?;
    let below = *ctx.bubble_anchor_below.lock().unwrap_or_else(|e| e.into_inner());
    let mut new_y = if below { pos.y } else { pos.y + size.height as i32 - new_h as i32 };
    let work = work_area_at(pos.x + 10, pos.y + 10);
    new_y = new_y.clamp(work.top, (work.bottom - new_h as i32).max(work.top));
    bubble
        .set_size(Size::Physical(PhysicalSize::new(size.width, new_h)))
        .map_err(|e| e.to_string())?;
    bubble
        .set_position(Position::Physical(PhysicalPosition::new(pos.x, new_y)))
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn open_settings_cmd(app: AppHandle) -> Result<(), String> {
    open_settings(&app)
}

#[tauri::command]
async fn open_guide_cmd(app: AppHandle) -> Result<(), String> {
    // 必须是 async 命令：同步命令运行在主线程，而 WebviewWindowBuilder::build()
    // 需要主线程事件循环继续运转，同步调用会互相等待导致窗口卡在 about:blank。
    open_guide(&app)
}

#[tauri::command]
fn set_dnd(app: AppHandle, ctx: tauri::State<AppCtx>, on: bool) -> Result<(), String> {
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        st["settings"]["dnd"] = json!(on);
    }
    persist_state(&ctx);
    if !on {
        // 关闭免打扰：补发排队提醒
        let queued: Vec<Value> = {
            let mut q = ctx.dnd_queue.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *q)
        };
        if !queued.is_empty() {
            for r in queued {
                push_notice(&app, json!({"kind": "reminder", "reminder": r}));
            }
            let _ = show_bubble_reason(&app, "reminder");
        }
    }
    let _ = app.emit("dnd-changed", json!({"on": on}));
    let _ = app.emit("state-changed", json!({"origin": "backend"}));
    rebuild_tray(&app);
    Ok(())
}

#[tauri::command]
fn reminder_add(app: AppHandle, ctx: tauri::State<AppCtx>, reminder: Value) -> Result<(), String> {
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st["reminders"].is_array() {
            st["reminders"] = json!([]);
        }
        st["reminders"].as_array_mut().unwrap().push(reminder);
    }
    persist_state(&ctx);
    let _ = app.emit("state-changed", json!({"origin": "backend"}));
    Ok(())
}

#[tauri::command]
fn reminder_snooze(
    app: AppHandle,
    ctx: tauri::State<AppCtx>,
    id: String,
    content: Option<String>,
) -> Result<(), String> {
    // FR-REM：稍后提醒必须保留原始内容。已触发的一次性提醒不在 reminders 中，
    // 因此优先使用前端传来的内容，其次从待播报队列中找回。
    let now = now_ms();
    let pending_content = {
        let p = ctx.pending.lock().unwrap_or_else(|e| e.into_inner());
        p.iter()
            .find(|n| n["reminder"]["id"].as_str() == Some(id.as_str()))
            .and_then(|n| n["reminder"]["content"].as_str().map(|s| s.to_string()))
    };
    let text = content
        .filter(|s| !s.trim().is_empty())
        .or(pending_content)
        .unwrap_or_else(|| "提醒".to_string());
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st["reminders"].is_array() {
            st["reminders"] = json!([]);
        }
        if let Some(rems) = st["reminders"].as_array_mut() {
            if let Some(r) = rems.iter_mut().find(|r| r["id"].as_str() == Some(id.as_str())) {
                r["due"] = json!(now + 5 * 60_000);
                r["rule"] = json!("once");
                r["enabled"] = json!(true);
                if r["content"].as_str().map(|s| s.trim().is_empty()).unwrap_or(true) {
                    r["content"] = json!(text);
                }
            } else {
                rems.push(json!({
                    "id": id,
                    "content": text,
                    "due": now + 5 * 60_000,
                    "rule": "once",
                    "enabled": true
                }));
            }
        }
    }
    persist_state(&ctx);
    let _ = app.emit("state-changed", json!({"origin": "backend"}));
    Ok(())
}

#[tauri::command]
fn reminder_delete(app: AppHandle, ctx: tauri::State<AppCtx>, id: String) -> Result<(), String> {
    {
        let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rems) = st["reminders"].as_array_mut() {
            rems.retain(|r| r["id"].as_str() != Some(id.as_str()));
        }
    }
    persist_state(&ctx);
    let _ = app.emit("state-changed", json!({"origin": "backend"}));
    Ok(())
}

#[tauri::command]
fn take_pending_notices(ctx: tauri::State<AppCtx>) -> Vec<Value> {
    let mut p = ctx.pending.lock().unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut *p)
}

// 导出目录统一放在应用数据目录的 exports 下
fn app_export_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

// 只允许纯文件名：拒绝路径分隔符、控制字符、"."/".." 与 Windows 保留设备名
fn sanitize_export_filename(filename: &str) -> Result<String, String> {
    let mut safe: String = filename
        .chars()
        .filter(|c| !r#"\/:*?"<>|"#.contains(*c) && !c.is_control())
        .collect();
    safe = safe.trim().trim_end_matches(['.', ' ']).to_string();
    if safe.is_empty() || safe == "." || safe == ".." {
        return Err("文件名无效".into());
    }
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
        "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = safe.split('.').next().unwrap_or("").trim().to_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        safe = format!("_{}", safe);
    }
    Ok(safe)
}

#[tauri::command]
fn export_text(app: AppHandle, filename: String, content: String) -> Result<String, String> {
    let dir = app_export_dir(&app)?;
    let safe = sanitize_export_filename(&filename)?;
    let path = dir.join(&safe);
    if path.parent() != Some(dir.as_path()) {
        return Err("文件名无效".into());
    }
    std::fs::write(&path, content).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    app.exit(0);
}

#[tauri::command]
fn get_app_version(app: AppHandle) -> String {
    // 版本号唯一来源：tauri.conf.json（此前硬编码曾与实际版本脱节）。
    // 只返回纯版本号：语言与「桌面版」等措辞由前端 i18n 决定，避免英文界面出现中文。
    app.package_info().version.to_string()
}

// FR-SYS-004：检查更新。仅在用户点击「检查更新」时发起一次 HTTPS GET，
// 读取托管在 updateUrl 的 JSON（形如 {"version":"2.0.0","notes":"…","url":"https://…"}）。
// 不做后台轮询；安装包必须由用户手动下载并自行运行，应用不会静默执行任何可执行文件。
fn version_tuple(v: &str) -> (u64, u64, u64) {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or("");
    let mut it = core.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

#[tauri::command]
async fn update_check(app: AppHandle, manual: Option<bool>) -> Result<Value, String> {
    let (url, enabled) = {
        let ctx = app.state::<AppCtx>();
        let st = state_lock(&ctx);
        (
            st["settings"]["updateUrl"].as_str().unwrap_or("").to_string(),
            st["settings"]["updateAuto"].as_bool().unwrap_or(false),
        )
    };
    if url.trim().is_empty() {
        return Ok(json!({"ok": false, "message": "未配置更新源地址"}));
    }
    // 自动检查（manual=false）需用户开启；手动点击「检查更新」不受开关限制
    if !enabled && !manual.unwrap_or(false) {
        return Ok(json!({"ok": false, "message": "已关闭更新检查"}));
    }
    let u = reqwest::Url::parse(url.trim()).map_err(|_| "更新地址格式无效".to_string())?;
    if u.scheme() != "https" {
        return Err("更新地址必须使用 HTTPS（NFR-SEC-004）".into());
    }
    let host = u.host_str().unwrap_or("").to_string();
    let client = app.state::<AppCtx>().http.clone();
    let t0 = std::time::Instant::now();
    let resp = client
        .get(u)
        .header("user-agent", "DeskPet-UpdateCheck")
        .timeout(Duration::from_secs(12))
        .send()
        .await;
    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            record_outbound(&app, &host, "update", "", None, false, t0.elapsed().as_millis() as u64, 0);
            return Ok(json!({"ok": false, "message": net_error_msg(&e)}));
        }
    };
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    record_outbound(&app, &host, "update", "", Some(status), (200..300).contains(&status), t0.elapsed().as_millis() as u64, 0);
    if !(200..300).contains(&status) {
        return Ok(json!({"ok": false, "message": format!("更新源返回 HTTP {}", status)}));
    }
    let j: Value = serde_json::from_str(&body).map_err(|_| "更新清单不是合法 JSON".to_string())?;
    let m = match parse_manifest(&j) {
        Ok(m) => m,
        Err(e) => return Ok(json!({"ok": false, "message": e})),
    };
    let current = app.package_info().version.to_string();
    let newer = version_tuple(&m.version) > version_tuple(&current);
    if newer && !m.url.is_empty() && !m.url.starts_with("https://") {
        return Ok(json!({"ok": false, "message": "更新下载地址必须使用 HTTPS"}));
    }
    // NFR-SEC-004：校验信息缺失时仍展示新版本，但前端不提供下载按钮，
    // 避免用户下载到无法验证的安装包。
    let verifiable = !m.sha256.is_empty() && !m.signature.is_empty();
    Ok(json!({
        "ok": true,
        "current": current,
        "latest": m.version,
        "newer": newer,
        "notes": cut_chars(&m.notes, 600),
        "url": m.url,
        "sha256": m.sha256,
        "signature": m.signature,
        "verifiable": verifiable,
        "checkedAt": now_ms(),
    }))
}

/// 更新清单解析结果（FR-SYS-004 / NFR-SEC-004）。
#[derive(Debug)]
struct Manifest {
    version: String,
    notes: String,
    url: String,
    sha256: String,
    signature: String,
}

/// NFR-SEC-004：内置更新签名公钥（Ed25519 raw 32 字节，base64）。
/// 数组支持密钥轮换：签名只需被其中任意一把验证通过。私钥离线保管，绝不入库。
const UPDATE_ED25519_PUBKEYS: &[&str] = &["S8JEiWr1tcNvvrSL+sne2qaSSnF/0FyItQ9xZsjSzXg="];

fn https_string(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| s.starts_with("https://"))
        .unwrap_or_default()
}

/// 只接受 64 位十六进制 SHA-256；兼容 `sha256:...` 前缀与反引号。
fn normalize_sha256(raw: &str) -> Option<String> {
    let s = raw.trim().trim_matches('`').trim();
    let s = s
        .strip_prefix("sha256:")
        .or_else(|| s.strip_prefix("SHA256:"))
        .unwrap_or(s)
        .trim();
    if s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(s.to_ascii_lowercase())
    } else {
        None
    }
}

/// 只接受 Ed25519 签名长度的 base64（88 字符），避免把整段正文误当签名。
fn normalize_signature(raw: &str) -> String {
    let s = raw.trim().trim_matches('`').trim();
    if s.len() <= 128
        && !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
    {
        s.to_string()
    } else {
        String::new()
    }
}

/// 从发布说明正文读取机器可读校验行（兼容 `- SHA256: ...` / `SHA256: ...`）。
fn meta_value(text: &str, keys: &[&str]) -> Option<String> {
    for line in text.lines() {
        let l = line
            .trim()
            .trim_start_matches(|c: char| c == '-' || c == '*' || c == '>' || c.is_whitespace())
            .trim();
        let Some((k, v)) = l.split_once(':') else { continue };
        let k = k.trim().trim_matches('`').to_ascii_lowercase().replace('_', "-");
        if keys.iter().any(|x| *x == k) {
            let v = v.trim().trim_matches('`').trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn manifest_sha256(j: &Value, notes: &str) -> Result<String, String> {
    if let Some(raw) = j.get("sha256").and_then(|x| x.as_str()) {
        return normalize_sha256(raw)
            .ok_or_else(|| "更新清单的 sha256 必须是 64 位十六进制".to_string());
    }
    if let Some(raw) = j.get("digest").and_then(|x| x.as_str()) {
        if let Some(sha) = normalize_sha256(raw) {
            return Ok(sha);
        }
    }
    Ok(meta_value(notes, &["sha256", "sha-256", "digest"])
        .and_then(|v| normalize_sha256(&v))
        .unwrap_or_default())
}

fn manifest_signature(j: &Value, notes: &str) -> String {
    for key in ["signature", "ed25519-signature", "ed25519Signature"] {
        if let Some(raw) = j.get(key).and_then(|x| x.as_str()) {
            let sig = normalize_signature(raw);
            if !sig.is_empty() {
                return sig;
            }
        }
    }
    meta_value(notes, &["ed25519-signature", "signature", "ed25519"])
        .map(|v| normalize_signature(&v))
        .unwrap_or_default()
}

/// 同时支持两种清单格式：
/// 1. 默认的 GitHub Releases API（`.../releases/latest`）：版本在 `tag_name`，下载地址在 `assets[]`，
///    校验信息从 `body` 的 `SHA256:` / `Ed25519-Signature:` 行读取，或取 asset 的 `digest`；
/// 2. 自定义最小清单：`{ "version": "2.3.0", "notes": "...", "url": "https://...", "sha256": "...", "signature": "..." }`。
/// 查找顺序为 最小清单字段 → GitHub 字段，因此自定义清单里用户的显式取值优先。
fn parse_manifest(j: &Value) -> Result<Manifest, String> {
    let version = j
        .get("version")
        .and_then(|x| x.as_str())
        .or_else(|| j.get("tag_name").and_then(|x| x.as_str()))
        .or_else(|| j.get("name").and_then(|x| x.as_str()))
        .map(|s| s.trim().trim_start_matches('v').to_string())
        .filter(|s| !s.is_empty() && s.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .ok_or_else(|| {
            "更新清单缺少版本号：需要 version（或 GitHub Releases 的 tag_name）字段".to_string()
        })?;
    let notes = j
        .get("notes")
        .and_then(|x| x.as_str())
        .or_else(|| j.get("body").and_then(|x| x.as_str()))
        .unwrap_or("")
        .to_string();
    let mut sha256 = manifest_sha256(j, &notes)?;
    let signature = manifest_signature(j, &notes);
    // 下载地址优先级：显式 url → GitHub assets 里的安装包 → browser_download_url。
    // 注意 GitHub Releases API 的顶层 url 是 api.github.com 的自我引用，不是安装包，必须排除，
    // 否则「下载安装包」会把一份 JSON 存成 zip。
    let is_api_self = |u: &str| u.starts_with("https://api.github.com/");
    let explicit = https_string(j, "url");
    let mut url = if !is_api_self(&explicit) { explicit } else { String::new() };
    if url.is_empty() {
        if let Some(assets) = j.get("assets").and_then(|a| a.as_array()) {
            let pick = |ext: &str| {
                assets.iter().find(|a| {
                    let name = a.get("name").and_then(|n| n.as_str()).unwrap_or("");
                    name.to_lowercase().ends_with(ext)
                        && a.get("browser_download_url").and_then(|u| u.as_str())
                            .is_some_and(|u| u.starts_with("https://"))
                })
            };
            let picked = pick(".zip").or_else(|| pick(".exe"));
            if let Some(a) = picked {
                url = a
                    .get("browser_download_url")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                // GitHub 新 API 会在 asset 上提供 digest（sha256:...），优先于正文行。
                if sha256.is_empty() {
                    if let Some(d) = a.get("digest").and_then(|x| x.as_str()) {
                        sha256 = normalize_sha256(d).unwrap_or_default();
                    }
                }
            }
        }
    }
    if url.is_empty() {
        let direct = https_string(j, "browser_download_url");
        if !is_api_self(&direct) {
            url = direct;
        }
    }
    Ok(Manifest { version, notes, url, sha256, signature })
}

/// NFR-SEC-004：签名对象为 SHA-256 小写 hex 字符串（UTF-8 字节），
/// 采用 Ed25519；内置公钥可轮换，任意一把验签通过即可。
fn verify_update_signature_with_keys(
    sha256_hex: &str,
    signature_b64: &str,
    keys: &[&str],
) -> Result<(), String> {
    let sig_raw = B64
        .decode(signature_b64.trim())
        .map_err(|_| "签名不是合法的 base64".to_string())?;
    let sig_arr: [u8; 64] = sig_raw
        .as_slice()
        .try_into()
        .map_err(|_| "签名长度必须为 64 字节".to_string())?;
    let sig = Signature::from_bytes(&sig_arr);
    let msg = sha256_hex.as_bytes();
    let mut last = String::new();
    for pk in keys {
        let raw = B64
            .decode(pk)
            .map_err(|_| "内置更新公钥格式错误".to_string())?;
        let raw_arr: [u8; 32] = raw
            .as_slice()
            .try_into()
            .map_err(|_| "内置更新公钥长度必须为 32 字节".to_string())?;
        let vk = VerifyingKey::from_bytes(&raw_arr)
            .map_err(|_| "内置更新公钥无效".to_string())?;
        match vk.verify_strict(msg, &sig) {
            Ok(()) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("Ed25519 签名不匹配（{}）", last))
}

fn verify_update_signature(sha256_hex: &str, signature_b64: &str) -> Result<(), String> {
    verify_update_signature_with_keys(sha256_hex, signature_b64, UPDATE_ED25519_PUBKEYS)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect()
}

// FR-SYS-004 / NFR-SEC-004：用户确认后手动下载安装包，先校验 SHA-256 与 Ed25519 签名，
// 通过后才落盘；随后由用户自行运行。应用绝不自动执行安装程序。
#[tauri::command]
async fn update_download(
    app: AppHandle,
    url: String,
    sha256: String,
    signature: String,
) -> Result<String, String> {
    let expected = normalize_sha256(&sha256)
        .ok_or_else(|| "更新清单未提供有效的 SHA-256 校验值，已拒绝下载（NFR-SEC-004）".to_string())?;
    let sig = normalize_signature(&signature);
    if sig.is_empty() {
        return Err("更新清单未提供 Ed25519 签名，已拒绝下载（NFR-SEC-004）".into());
    }
    let u = reqwest::Url::parse(url.trim()).map_err(|_| "下载地址无效".to_string())?;
    if u.scheme() != "https" {
        return Err("下载地址必须使用 HTTPS（NFR-SEC-004）".into());
    }
    let host = u.host_str().unwrap_or("").to_string();
    let name = u
        .path_segments()
        .and_then(|s| s.last())
        .filter(|s| !s.is_empty() && s.len() < 120)
        .unwrap_or("DeskPet-setup")
        .to_string();
    let client = app.state::<AppCtx>().http.clone();
    let t0 = std::time::Instant::now();
    let resp = client
        .get(u)
        .header("user-agent", "DeskPet-UpdateCheck")
        .timeout(Duration::from_secs(120))
        .send()
        .await;
    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            record_outbound(&app, &host, "update-dl", "", None, false, t0.elapsed().as_millis() as u64, 0);
            return Err(net_error_msg(&e));
        }
    };
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        record_outbound(&app, &host, "update-dl", "", Some(status), false, t0.elapsed().as_millis() as u64, 0);
        return Err(format!("下载失败：HTTP {}", status));
    }
    let bytes = resp.bytes().await.map_err(|e| format!("下载中断：{}", e))?;
    if bytes.len() > 200 * 1024 * 1024 {
        return Err("安装包超过 200 MB，已中止".into());
    }
    record_outbound(&app, &host, "update-dl", "", Some(status), true, t0.elapsed().as_millis() as u64, 0);
    // 校验必须在写盘前完成：失败时不留下任何可被误运行的文件。
    let actual = sha256_hex(&bytes);
    if actual != expected {
        log_event(
            &app,
            "warn",
            "update.verify_failed",
            &format!("SHA-256 不匹配：期望 {}，实际 {}", &expected[..12], &actual[..12]),
        );
        return Err("SHA-256 校验失败：安装包可能被篡改或下载不完整，已拒绝保存".into());
    }
    if let Err(e) = verify_update_signature(&expected, &sig) {
        log_event(&app, "warn", "update.verify_failed", &format!("Ed25519 签名校验失败：{}", e));
        return Err(format!("{}，已拒绝保存", e));
    }
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?.join("updates");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let safe: String = name.chars().filter(|c| !r#"\/*:"<>?|"#.contains(*c)).collect();
    let path = dir.join(format!("{}-{}", now_ms(), safe));
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    log_event(
        &app,
        "info",
        "update.verified",
        &format!(
            "更新包已通过 SHA-256 与 Ed25519 校验（{} 字节，sha256 {}…），等待用户手动安装",
            bytes.len(),
            &expected[..12]
        ),
    );
    Ok(path.to_string_lossy().to_string())
}

// 在资源管理器中定位已下载的安装包（仅打开文件夹，不执行文件）
#[tauri::command]
fn reveal_file(path: String) -> Result<(), String> {
    let p = std::path::Path::new(&path);
    if !p.exists() {
        return Err("文件不存在".into());
    }
    platform::reveal_in_file_manager(p)
}

// 启动阶段（还没有 AppHandle）的失败无法写入结构化日志：若设置了 DESKPET_BOOT_LOG，
// 就把原因追加到该文件，便于便携版 / CI 定位「启动后立刻退出」类问题。
fn report_boot_failure(msg: &str) {
    let Ok(path) = std::env::var("DESKPET_BOOT_LOG") else { return };
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {}", chrono_now(), msg);
    }
}

// ================= 入口 =================

// NFR-INT-006：硬件加速开关必须在 WebView2 创建前生效，因此要在 Tauri Builder 之前
// 读取 data.json。这里只读单个布尔值，不解析 / 迁移 / 写回数据，避免影响正常启动流程。
static GPU_DISABLED_AT_BOOT: AtomicBool = AtomicBool::new(false);

fn disable_gpu_from_state(v: &Value) -> bool {
    v["settings"]["disableGpu"].as_bool().unwrap_or(false)
}

fn merge_webview_args(existing: &str, disable_gpu: bool) -> String {
    let mut args: Vec<&str> = existing.split_whitespace().collect();
    if disable_gpu && !args.iter().any(|a| *a == "--disable-gpu") {
        args.push("--disable-gpu");
    }
    args.join(" ")
}

/// 在 WebView2 初始化前注入 `--disable-gpu`。保留用户 / 系统已有的浏览器参数，
/// 重复启动也不会叠加；关闭开关后下次启动不再注入。
fn apply_gpu_preference() {
    let Some(appdata) = std::env::var_os("APPDATA") else { return };
    let path = std::path::PathBuf::from(appdata)
        .join("com.mrtransition.deskpet")
        .join("data.json");
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return };
    let disabled = disable_gpu_from_state(&v);
    GPU_DISABLED_AT_BOOT.store(disabled, Ordering::Relaxed);
    let existing = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
    let merged = merge_webview_args(&existing, disabled);
    if merged != existing {
        // 安全：仅拼接固定的 --disable-gpu，不接收外部字符串作为参数。
        std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", merged);
    }
}

fn main() {
    // FR-SYS-007：已有实例时只通知对方并退出，绝不初始化第二套 Tauri 运行时
    #[cfg(windows)]
    if !platform::acquire_single_instance() {
        // 此时还没有 AppHandle 可用，把原因写进环境变量指定的启动失败文件（便携 / 诊断用）
        report_boot_failure("single-instance: 已有实例在运行，已通知对方并退出");
        // 显式退出码 0：重复启动是正常行为，不应被脚本 / 安装器当成失败
        std::process::exit(0);
    }

    // NFR-INT-006：必须在任何 WebView2 窗口创建之前执行
    apply_gpu_preference();

    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .on_window_event(|window, event| {
            // FR-SYS-008：用 Alt+F4 等方式直接销毁引导窗口时，同样视为「已看过引导」
            if window.label() == "guide" && matches!(event, tauri::WindowEvent::Destroyed) {
                let app = window.app_handle();
                let ctx = app.state::<AppCtx>();
                {
                    let mut st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
                    st["settings"]["guideDone"] = json!(true);
                }
                persist_state(&ctx);
                let _ = app.emit("state-changed", json!({"origin": "backend"}));
            }
        })
        .setup(|app| {
            let dir = app.path().app_data_dir().expect("无法获取应用数据目录");
            std::fs::create_dir_all(&dir).ok();
            let data_path = dir.join("data.json");
            // 暖科技：首次启动直接可用（内置演示模式），不弹三步教程。
            // 引导页仍保留为「设置 → 关于」里的可选入口，不阻塞首次体验。
            let loaded = load_or_default_with_report(&data_path);
            let state = loaded.state;
            let http = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .build()
                .expect("HTTP 客户端构建失败");
            app.manage(AppCtx {
                data_path: data_path.clone(),
                state: Mutex::new(state),
                stop: AtomicBool::new(false),
                chat_seq: std::sync::atomic::AtomicU64::new(0),
                chat_cancelled: AtomicBool::new(false),
                bubble_anchor_below: Mutex::new(false),
                fg_before: Mutex::new(0),
                pet_visible: Mutex::new(true),
                pending: Mutex::new(vec![]),
                dnd_queue: Mutex::new(vec![]),
                file_lock: Mutex::new(()),
                tool_wait: Mutex::new(std::collections::HashMap::new()),
                clipboard_last: Mutex::new(String::new()),
                dismissed_hints: Mutex::new(std::collections::HashSet::new()),
                skin_assets: Mutex::new(std::collections::HashMap::new()),
                http,
            });

            // FR-DAT-005：数据模式迁移的结果写入诊断日志（不含任何正文）。
            // 成功迁移时首次落盘就写的是新结构，原始现场另存为 data.json.corrupt-<时间戳>。
            if let Some(from) = loaded.migrated_from {
                log_event(
                    app.handle(),
                    "info",
                    "data.migrated",
                    &format!("数据模式 v{} → v{} 迁移完成", from, DATA_SCHEMA),
                );
            }
            if !loaded.note.is_empty() && loaded.migrated_from.is_none() {
                log_event(app.handle(), "warn", "data.load_fallback", &loaded.note);
            }

            // NFR-PERF-004：把旧版数据里内联的皮肤图片 / 音效迁到 skins/*.json，
            // 让 data.json 只保留元数据。迁移会重写一次数据文件，仅在确有内联资源时发生。
            migrate_skin_assets(app.handle());

            // DS-001 / NFR-SEC-001：迁移旧版可能残留的明文 API Key
            migrate_legacy_secrets(app.handle());

            // FR-SYS-007：注册重复启动回调（此时 AppHandle 已可用）
            #[cfg(windows)]
            {
                let _ = APP_FOR_SECOND_LAUNCH.set(app.handle().clone());
                platform::watch_second_launch(|| {
                    if let Some(handle) = APP_FOR_SECOND_LAUNCH.get() {
                        focus_existing(handle);
                    }
                });
            }

            // 气泡窗口（隐藏常驻）
            WebviewWindowBuilder::new(app, "bubble", WebviewUrl::App("bubble.html".into()))
                .inner_size(340.0, 460.0)
                .transparent(true)
                .decorations(false)
                .skip_taskbar(true)
                .always_on_top(true)
                .shadow(false)
                .resizable(false)
                .visible(false)
                .build()?;

            // 设置窗口（隐藏预创建：首次打开即显示已加载内容，避免懒创建 WebView2 冷启动白屏）
            WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
                .title("设置 — 桌面 AI 宠物")
                .inner_size(780.0, 560.0)
                .min_inner_size(600.0, 440.0)
                .decorations(false)
                .center()
                .visible(false)
                .build()?;

            // 宠物初始位置与尺寸
            position_pet(app.handle());

            // FR-PET-002/003：应用持久化的置顶层级与任务栏显示设置
            let (show_in_taskbar, always_on_top) = {
                let ctx = app.state::<AppCtx>();
                let st = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
                (
                    st["settings"]["showInTaskbar"].as_bool().unwrap_or(false),
                    st["settings"]["alwaysOnTop"].as_bool().unwrap_or(true),
                )
            };
            if let Some(pet) = app.get_webview_window("pet") {
                let _ = pet.set_skip_taskbar(!show_in_taskbar);
                let _ = pet.set_always_on_top(always_on_top);
            }

            // 托盘
            let icon = app
                .default_window_icon()
                .expect("缺少应用图标")
                .clone();
            let _tray = TrayIconBuilder::with_id("deskpet-tray")
                .icon(icon)
                .tooltip("桌面 AI 宠物")
                .show_menu_on_left_click(false)
                .on_menu_event(|tray, event| {
                    let app = tray.app_handle().clone();
                    let id: String = event.id().as_ref().to_string();
                    match id.as_str() {
                        "open_chat" => {
                            let _ = show_bubble_reason(&app, "tray");
                        }
                        "new_session" => {
                            let _ = show_bubble_reason(&app, "tray");
                            let _ = app.emit_to("bubble", "new-session-req", ());
                        }
                        "toggle_pet" => {
                            let visible = {
                                let ctx = app.state::<AppCtx>();
                                let pv = *ctx.pet_visible.lock().unwrap_or_else(|e| e.into_inner());
                                pv
                            };
                            let _ = set_pet_visible(app.clone(), app.state::<AppCtx>(), !visible);
                        }
                        "settings" => {
                            let _ = open_settings(&app);
                        }
                        "dnd" => {
                            let on = {
                                let ctx = app.state::<AppCtx>();
                                let g = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
                                g["settings"]["dnd"].as_bool().unwrap_or(false)
                            };
                            let _ = set_dnd(app.clone(), app.state::<AppCtx>(), !on);
                        }
                        "ct" => {
                            let on = {
                                let ctx = app.state::<AppCtx>();
                                let g = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
                                g["settings"]["clickThrough"].as_bool().unwrap_or(false)
                            };
                            let _ = set_click_through(app.clone(), app.state::<AppCtx>(), !on);
                        }
                        "walk" => {
                            let on = {
                                let ctx = app.state::<AppCtx>();
                                let g = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
                                g["settings"]["walk"]["enabled"].as_bool().unwrap_or(false)
                            };
                            let _ = set_walk_enabled(app.clone(), app.state::<AppCtx>(), !on);
                        }
                        "focus" => {
                            let on = {
                                let ctx = app.state::<AppCtx>();
                                let g = ctx.state.lock().unwrap_or_else(|e| e.into_inner());
                                g["settings"]["focusMode"].as_bool().unwrap_or(false)
                            };
                            let _ = set_focus_mode(app.clone(), app.state::<AppCtx>(), !on);
                        }
                        "autostart" => {
                            let enabled = use_autostart(&app, |m| m.is_enabled().unwrap_or(false));
                            let _ = use_autostart(&app, move |m| {
                                if enabled {
                                    let _ = m.disable();
                                } else {
                                    let _ = m.enable();
                                }
                            });
                            rebuild_tray(&app);
                        }
                        "reset_pos" => {
                            let _ = reset_pet_pos(app.clone(), app.state::<AppCtx>());
                        }
                        "reset_data" => {
                            let _ = app.emit_to("bubble", "confirm-reset", ());
                            let _ = open_settings(&app);
                        }
                        "quit" => {
                            app.exit(0);
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle().clone();
                        if bubble_visible(&app) {
                            let _ = hide_bubble(&app);
                        } else {
                            let _ = show_bubble(&app);
                        }
                    }
                })
                .build(app)?;
            rebuild_tray(app.handle());

            // 全局快捷键（注册失败不阻断启动：可能被其他程序占用，托盘左键仍可唤起气泡）
            {
                use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
                let gs = app.global_shortcut();
                if let Err(e) = gs.on_shortcut("ctrl+shift+space", |app, _s, e| {
                    if e.state() == ShortcutState::Pressed {
                        if bubble_visible(app) {
                            let _ = hide_bubble(app);
                        } else {
                            let _ = show_bubble_reason(app, "shortcut");
                        }
                    }
                }) {
                    app_log(
                        app.handle(),
                        &format!("全局快捷键 Ctrl+Shift+Space 注册失败（可能被其他程序占用）：{}", e),
                    );
                }
                if let Err(e) = gs.on_shortcut("ctrl+comma", |app, _s, e| {
                    if e.state() == ShortcutState::Pressed {
                        let _ = open_settings(app);
                    }
                }) {
                    app_log(
                        app.handle(),
                        &format!("全局快捷键 Ctrl+, 注册失败（可能被其他程序占用）：{}", e),
                    );
                }
            }

            // 提醒 / 主动搭话调度线程
            start_scheduler(app.handle().clone());

            // 引导不再自动弹出；用户可在「设置 → 关于」主动打开。

            migrate_legacy_log(app.handle());
            if GPU_DISABLED_AT_BOOT.load(Ordering::Relaxed) {
                log_event(
                    app.handle(),
                    "info",
                    "perf.gpu_disabled",
                    "已按用户设置以 --disable-gpu 启动 WebView2（NFR-INT-006）",
                );
            }
            log_event(app.handle(), "info", "app.started", "DeskPet 桌面版启动完成");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            state_load, state_save, reset_data, warm_status, warm_note, hint_dismiss,
            key_set, key_delete, key_has,
            provider_test,
            chat_start, chat_stop, chat_summarize, tool_auth_reply, clipboard_read, skin_pack_import,
            skin_pack_export, skin_image_export, codex_pet_import, codex_pet_export,
            pet_clicked, pet_save_pos, pet_set_size, pet_menu_layout, pet_resize_keep,
            pet_walk_info, pet_walk_move, set_walk_enabled, set_focus_mode,
            mouse_left_down, pet_click_outside,
            pet_outside_watch_start, pet_outside_watch_stop, set_pet_scale,
            set_click_through, set_pet_visible, reset_pet_pos,
            show_bubble_cmd, hide_bubble_cmd, bubble_resize,
            bubble_reposition, bubble_set_width,
            open_settings_cmd, open_guide_cmd, set_dnd,
            set_pet_taskbar, set_pet_always_on_top,
            privacy_info,
            tool_auth_set, tool_auth_reset, diagnostics_export,
            backup_create, backup_list, backup_restore, backup_delete,
            reminder_add, reminder_snooze, reminder_delete,
            take_pending_notices,
            export_text, quit_app, get_app_version, update_check, update_download, reveal_file
        ])
        .run(tauri::generate_context!())
        .expect("DeskPet 运行失败");
}

// ============ 回归测试（cargo test） ============
#[cfg(test)]
mod tests {
    use super::*;

        // NFR-SEC-005：CSP 必须开启，且不允许内联脚本（Tauri 会为内联 <script> 注入 nonce）
        #[test]
        fn csp_blocks_inline_scripts_and_plugins() {
            let conf: Value =
                serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json 合法");
            let csp = conf["app"]["security"]["csp"]
                .as_str()
                .expect("app.security.csp 必须配置");
            assert!(csp.contains("default-src 'self'"), "CSP 缺少 default-src：{csp}");
            assert!(csp.contains("script-src 'self'"), "CSP 缺少 script-src：{csp}");
            assert!(
                !csp.contains("script-src 'self' 'unsafe-inline'"),
                "script-src 不得放开 unsafe-inline：{csp}"
            );
            assert!(csp.contains("object-src 'none'"), "CSP 必须禁用插件：{csp}");
            assert!(csp.contains("frame-src 'none'"), "CSP 必须禁用内嵌框架：{csp}");
            // script-src 不能被排除在 nonce 注入之外，否则内联脚本要么失效、要么被迫放开 unsafe-inline
            if let Some(list) = conf["app"]["security"]["dangerousDisableAssetCspModification"].as_array() {
                assert!(
                    !list.iter().any(|v| v.as_str() == Some("script-src")),
                    "不得禁用 script-src 的 CSP 注入"
                );
            }
        }

        // FR-SYS-004：默认更新源就是 GitHub Releases API，必须能识别 tag_name / assets / body
        #[test]
        fn update_manifest_accepts_github_release() {
            let j = json!({
                "tag_name": "v2.3.0",
                "name": "DeskPet v2.3.0",
                "body": "更新说明",
                "url": "https://api.github.com/repos/mrtransition/DeskPet/releases/1",
                "assets": [
                    {"name": "DeskPet.exe", "browser_download_url": "https://example.com/DeskPet.exe"},
                    {"name": "DeskPet-v2.3.0-win-x64.zip", "browser_download_url": "https://example.com/pet.zip"}
                ]
            });
            let m = parse_manifest(&j).expect("GitHub 清单应可解析");
            assert_eq!(m.version, "2.3.0", "tag_name 需去掉 v 前缀");
            assert_eq!(m.notes, "更新说明");
            // 优先 zip，且不能误取 API 自身的 url 字段
            assert_eq!(m.url, "https://example.com/pet.zip");
            assert!(version_tuple(&m.version) > version_tuple("2.2.0"));
        }

        // 用线上真实的 GitHub 响应做一次回归：这份响应没有 version 字段、顶层 url 指向 api.github.com
        #[test]
        fn update_manifest_matches_live_release_shape() {
            let raw = include_str!("../tests/fixtures/release_latest_v2.2.0.json");
            let j: Value = serde_json::from_str(raw).expect("fixture 合法 JSON");
            let m = parse_manifest(&j).expect("线上 GitHub 响应应可解析");
            assert_eq!(m.version, "2.2.0");
            assert_eq!(
                m.url,
                "https://github.com/mrtransition/DeskPet/releases/download/v2.2.0/DeskPet-v2.2.0-win-x64.zip"
            );
            // 与当前版本相同，不应提示有更新
            assert!(!(version_tuple(&m.version) > version_tuple("2.2.0")));
        }

        // 自定义最小清单仍按原语义工作，且显式 url 优先于 assets
        #[test]
        fn update_manifest_accepts_minimal_manifest() {
            let j = json!({"version": "2.3.0", "notes": "n", "url": "https://example.com/a.exe"});
            let m = parse_manifest(&j).expect("最小清单应可解析");
            assert_eq!((m.version.as_str(), m.notes.as_str(), m.url.as_str()), ("2.3.0", "n", "https://example.com/a.exe"));
        }

        // 非 https 的下载地址不得被当成可用地址（NFR-SEC-004）
        #[test]
        fn update_manifest_rejects_insecure_url() {
            let j = json!({"version": "2.3.0", "url": "http://example.com/a.exe"});
            assert_eq!(parse_manifest(&j).unwrap().url, "");
        }

        // 完全没有版本字段时报错必须说明缺什么，而不是笼统失败
        #[test]
        fn update_manifest_reports_missing_version() {
            let e = parse_manifest(&json!({"foo": 1})).unwrap_err();
            assert!(e.contains("version"), "错误信息应指出 version：{e}");
            assert!(e.contains("tag_name"), "错误信息应提示 GitHub 的 tag_name：{e}");
            assert!(parse_manifest(&json!({"tag_name": "latest"})).is_err(), "非数字版本号应拒绝");
        }

        // NFR-SEC-004：自定义最小清单可直接携带 sha256 / signature
        #[test]
        fn update_manifest_reads_checksums_from_minimal_manifest() {
            let sha = "A".repeat(64);
            let j = json!({
                "version": "2.3.3",
                "url": "https://example.com/DeskPet.zip",
                "sha256": sha,
                "signature": "c2lnbmF0dXJl"
            });
            let m = parse_manifest(&j).expect("带校验值的清单应可解析");
            assert_eq!(m.sha256, "a".repeat(64), "sha256 应统一为小写");
            assert_eq!(m.signature, "c2lnbmF0dXJl");
        }

        // NFR-SEC-004：GitHub Release 正文的机器可读行与 asset digest 都能提供哈希
        #[test]
        fn update_manifest_reads_checksums_from_github_body_and_digest() {
            let sha = "b".repeat(64);
            let j = json!({
                "tag_name": "v2.3.3",
                "body": format!("更新说明\n\nSHA256: {}\nEd25519-Signature: c2lnbmF0dXJl\n", sha),
                "assets": [
                    {"name": "DeskPet-v2.3.3-win-x64.zip",
                     "browser_download_url": "https://example.com/pet.zip",
                     "digest": format!("sha256:{}", sha)}
                ]
            });
            let m = parse_manifest(&j).expect("GitHub 清单应可解析");
            assert_eq!(m.sha256, sha);
            assert_eq!(m.signature, "c2lnbmF0dXJl");
            assert_eq!(m.url, "https://example.com/pet.zip");

            // 正文没有 SHA256 时回退到 asset digest
            let j2 = json!({
                "tag_name": "v2.3.3",
                "body": "更新说明",
                "assets": [
                    {"name": "DeskPet.zip",
                     "browser_download_url": "https://example.com/pet.zip",
                     "digest": format!("sha256:{}", sha)}
                ]
            });
            assert_eq!(parse_manifest(&j2).unwrap().sha256, sha);
        }

        // NFR-SEC-004：格式错误的 sha256 必须直接拒绝，不能静默降级成「无校验」
        #[test]
        fn update_manifest_rejects_bad_sha256() {
            let j = json!({"version": "2.3.3", "url": "https://example.com/a.zip", "sha256": "1234"});
            let e = parse_manifest(&j).unwrap_err();
            assert!(e.contains("sha256"), "错误信息应指出 sha256：{e}");
        }

        // NFR-SEC-004：Ed25519 验签通过；篡改哈希或换错公钥都必须失败
        #[test]
        fn update_signature_verifies_and_rejects_tampering() {
            use ed25519_dalek::Signer;
            let sk = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
            let pk = B64.encode(sk.verifying_key().to_bytes());
            let sha = "c".repeat(64);
            let sig = B64.encode(sk.sign(sha.as_bytes()).to_bytes());
            assert!(verify_update_signature_with_keys(&sha, &sig, &[pk.as_str()]).is_ok());
            assert!(
                verify_update_signature_with_keys(&"d".repeat(64), &sig, &[pk.as_str()]).is_err(),
                "哈希被替换后签名必须失败"
            );
            let other = B64.encode(ed25519_dalek::SigningKey::from_bytes(&[8u8; 32]).verifying_key().to_bytes());
            assert!(
                verify_update_signature_with_keys(&sha, &sig, &[other.as_str()]).is_err(),
                "非发布公钥不得通过验签"
            );
        }

        #[test]
        fn update_hash_matches_known_vector_and_builtin_key_shape() {
            assert_eq!(
                sha256_hex(b"abc"),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            );
            assert_eq!(
                B64.decode(UPDATE_ED25519_PUBKEYS[0]).expect("内置公钥必须是合法 base64").len(),
                32,
                "内置 Ed25519 公钥必须是 32 字节"
            );
            // 用发布私钥对固定消息的签名做自检：确认内置公钥、base64 与验签路径一致。
            // 轮换密钥时同步替换此签名（node scripts/update-keygen.mjs）。
            let msg = "0".repeat(64);
            let sig = "onXbTWC7TdvBuTxSXc3GRnApY/yjNw6pBxJF4vqeCzpaPkZ2RSiYdCizUGrN88DMz08A2Ig4HqFxvFAIf5jyDQ==";
            assert!(
                verify_update_signature(&msg, sig).is_ok(),
                "内置发布公钥应能验证已知签名"
            );
        }

        // NFR-INT-006：硬件加速开关默认关闭“禁用 GPU”，且能正确合并 WebView2 参数
        #[test]
        fn gpu_preference_defaults_off_and_merges_args() {
            assert!(!disable_gpu_from_state(&default_state()));
            assert!(disable_gpu_from_state(&json!({"settings": {"disableGpu": true}})));
            assert_eq!(merge_webview_args("", false), "");
            assert_eq!(merge_webview_args("--foo", false), "--foo");
            assert_eq!(merge_webview_args("", true), "--disable-gpu");
            assert_eq!(merge_webview_args("--foo", true), "--foo --disable-gpu");
            assert_eq!(
                merge_webview_args("--foo --disable-gpu", true),
                "--foo --disable-gpu",
                "重复启动或旧环境变量已存在时不得叠加参数"
            );
        }

        // FR-SYS-008：老用户升级不得被首次引导打扰（默认 guideDone = true）
        #[test]
        fn default_state_skips_first_run_guide() {
            assert_eq!(default_state()["settings"]["guideDone"], json!(true));
        }

        // FR-SYS-008：只有「数据文件不存在」才算首次启动；老数据即使缺字段也被填成 true
        #[test]
        fn upgrade_fills_guide_done_true() {
            let mut old = json!({"settings": {"lang": "en"}});
            fill_defaults(&default_state(), &mut old);
            assert_eq!(old["settings"]["guideDone"], json!(true));
            assert_eq!(old["settings"]["lang"], json!("en"), "不得覆盖用户已有设置");
        }

        // FR-SYS-007 / FR-SYS-008：引导窗口必须在权限清单里，否则 build() 会因无权限而失败
        #[test]
        fn guide_window_has_capability() {
            let caps: Value = serde_json::from_str(include_str!("../capabilities/default.json"))
                .expect("capabilities/default.json 合法");
            let windows = caps["windows"].as_array().expect("windows 必须是数组");
            assert!(
                windows.iter().any(|w| w.as_str() == Some("guide")),
                "capabilities 缺少 guide 窗口：{windows:?}"
            );
        }

        fn conf_with_key(key: &str) -> ProvConf {
            ProvConf {
                ptype: "openai".into(),
                base: "http://127.0.0.1:11434/v1".into(),
                model: "m".into(),
                key: key.into(),
                headers_raw: String::new(),
                proxy: String::new(),
                proxy_type: "auto".into(),
                temp: 0.8,
                top_p: 1.0,
                max_tokens: 1024,
                ctx_tokens: 8000,
                timeout: 30,
                retry: 2,
                stream: true,
                ollama: true,
            }
        }

        #[test]
        fn key_header_empty_returns_none() {
            // 无 Key 的本地服务（Ollama 等）不应附带认证头
            assert!(key_header(&conf_with_key(""), true).unwrap().is_none());
            assert!(key_header(&conf_with_key(""), false).unwrap().is_none());
        }

        #[test]
        fn key_header_valid_formats() {
            let v = key_header(&conf_with_key("sk-abc123"), true).unwrap().unwrap();
            assert_eq!(v.to_str().unwrap(), "Bearer sk-abc123");
            let v2 = key_header(&conf_with_key("sk-abc123"), false).unwrap().unwrap();
            assert_eq!(v2.to_str().unwrap(), "sk-abc123");
        }

        #[test]
        fn key_header_never_panics_rejects_control_chars() {
            // 回归（v0.2.2）：粘贴异常 Key 不得 panic（release 为 panic=abort，进程会静默消失）。
            // http crate 的 header 值校验规则：控制字符（\r \n \0 等不可见字节）非法；
            // 空格与 obs-text（≥0x80，含中文 UTF-8 字节）按 RFC 7230 是合法的 header 值字节——
            // 这类 Key 会随请求发出、由服务端按无效凭据拒绝（401），不属于本地校验错误。
            for bad in ["sk-1\r\n", "k\u{0}y", "k\u{7}y", "line1\nline2"] {
                let r = key_header(&conf_with_key(bad), true);
                assert!(r.is_err(), "expected Err for {:?}", bad);
                let r2 = key_header(&conf_with_key(bad), false);
                assert!(r2.is_err(), "expected Err for {:?}", bad);
            }
            // 宽松输入：不得 panic，且可解析为 header 值（安全降级为服务端 401）
            for weird in ["坏 key", " key ", "k\u{e1}y"] {
                let r = key_header(&conf_with_key(weird), true);
                assert!(r.is_ok(), "expected Ok for {:?}", weird);
            }
            assert!(key_header(&conf_with_key(""), true).unwrap().is_none());
        }

        #[test]
        fn sse_delta_openai_paths() {
            let ok = sse_delta("openai", "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}");
            assert_eq!(ok.unwrap(), "你好");
            assert_eq!(sse_delta("openai", "data: [DONE]"), None);
            assert_eq!(sse_delta("openai", ": keep-alive"), None);
            assert_eq!(sse_delta("openai", "data: "), None);
        }

        #[test]
        fn join_url_variants() {
            assert_eq!(join_url("http://a/v1", "/chat/completions"), "http://a/v1/chat/completions");
            assert_eq!(join_url("http://a/v1/", "/m"), "http://a/v1/m");
            assert_eq!(join_url(" http://a ", "/m"), "http://a/m");
        }

        #[test]
        fn summary_mock_uses_user_turns_and_never_leaks_empty() {
            let msgs = vec![
                ChatMsg { role: "user".into(), content: "我喜欢蓝色".into(), tool_calls: None, tool_call_id: None, name: None },
                ChatMsg { role: "assistant".into(), content: "记住了".into(), tool_calls: None, tool_call_id: None, name: None },
                ChatMsg { role: "user".into(), content: "下周要交周报".into(), tool_calls: None, tool_call_id: None, name: None },
            ];
            let s = mock_summary(&msgs);
            assert!(s.contains("我喜欢蓝色"));
            assert!(s.contains("下周要交周报"));
            assert!(!s.contains("记住了"));
            assert!(!mock_summary(&[]).is_empty());
        }

        #[test]
        fn logs_redact_common_secret_shapes() {
            let out = redact_secrets("key=sk-abc123DEF456 bearer xyzTOKEN authorization: Bearer secret-value");
            assert!(!out.contains("abc123DEF456"), "{}", out);
            assert!(!out.contains("xyzTOKEN"), "{}", out);
            assert!(!out.contains("secret-value"), "{}", out);
            assert!(out.contains("***"));
            // 普通文案不被误伤
            assert_eq!(redact_secrets("提醒已创建"), "提醒已创建");
        }

        #[test]
        fn log_timestamp_is_iso_and_civil_dates_are_correct() {
            assert_eq!(days_to_ymd(0), (1970, 1, 1));
            assert_eq!(days_to_ymd(10957), (2000, 1, 1));
            // 闰日：2024-02-29
            assert_eq!(days_to_ymd(19782), (2024, 2, 29));
            let ts = chrono_now();
            assert_eq!(ts.len(), 25, "{}", ts);
            assert_eq!(&ts[4..5], "-");
            assert_eq!(&ts[10..11], "T");
            assert!(ts.ends_with("+08:00"), "{}", ts);
        }

        #[test]
        fn legacy_log_detection_handles_mixed_files() {
            assert!(!has_legacy_log_lines(""));
            assert!(!has_legacy_log_lines("{\"ts\":\"x\"}\n\n{\"ts\":\"y\"}\n"));
            assert!(has_legacy_log_lines("[D1 00:00:00] 旧日志\n{\"ts\":\"y\"}\n"));
        }

        #[test]
        fn log_rotation_keeps_newest_archives() {
            let dir = std::env::temp_dir().join(format!("deskpet-log-rotate-{}", rand_suffix()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let log = dir.join("deskpet.log");
            for round in 1..=5 {
                std::fs::write(&log, vec![b'x'; 32]).unwrap();
                rotate_log_at(&dir, 16, 3, 0);
                assert!(!log.exists(), "第 {round} 轮应完成轮转");
                assert!(dir.join("deskpet.log.1").exists());
                if round >= 3 {
                    assert!(dir.join("deskpet.log.3").exists());
                }
                assert!(!dir.join("deskpet.log.4").exists(), "只保留最近 3 份归档");
            }
            // 未超过上限时不得轮转
            std::fs::write(&log, b"small").unwrap();
            rotate_log_at(&dir, 1024, 3, 0);
            assert!(log.exists());
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn legacy_log_prune_keeps_three_newest() {
            let dir = std::env::temp_dir().join(format!("deskpet-log-prune-{}", rand_suffix()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for i in 0..5 {
                std::fs::write(dir.join(format!("deskpet.log.legacy-{}", i)), "x").unwrap();
            }
            std::fs::write(dir.join("deskpet.log"), "{}").unwrap();
            prune_legacy_logs(&dir);
            let n = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("deskpet.log.legacy-"))
                .count();
            assert_eq!(n, 3, "旧版日志归档只保留最近 3 份");
            assert!(dir.join("deskpet.log").exists(), "当前日志不应被清理");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn err_message_extracts_nested() {
            let body = r#"{"error":{"message":"rate limited"}}"#;
            assert_eq!(err_message(body), "rate limited");
            assert_eq!(err_message(""), "未知错误");
        }

        #[test]
        fn write_state_file_holds_no_state_lock() {
            // 回归测试：v0.2.3 曾因 write_state_file 内部 state.lock() 且 tick_reminders 持锁调用，
            // 同线程重入 std::sync::Mutex 自死锁，state 锁被永久持有后整机冻结。
            // 现在写盘函数绝不接触 state 锁——持锁调用也必须立即完成（若回退，本测试将挂起）。
            let dir = std::env::temp_dir().join("deskpet-regression-lock");
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("data.json");
            let ctx = AppCtx {
                data_path: path.clone(),
                state: Mutex::new(json!({"reminders": []})),
                stop: AtomicBool::new(false),
                chat_seq: std::sync::atomic::AtomicU64::new(0),
                chat_cancelled: AtomicBool::new(false),
                bubble_anchor_below: Mutex::new(false),
                fg_before: Mutex::new(0),
                pet_visible: Mutex::new(true),
                pending: Mutex::new(vec![]),
                dnd_queue: Mutex::new(vec![]),
                file_lock: Mutex::new(()),
                tool_wait: Mutex::new(std::collections::HashMap::new()),
                clipboard_last: Mutex::new(String::new()),
                dismissed_hints: Mutex::new(std::collections::HashSet::new()),
                skin_assets: Mutex::new(std::collections::HashMap::new()),
                http: reqwest::Client::new(),
            };
            {
                let _guard = ctx.state.lock().unwrap(); // 模拟调度器持锁
                write_state_file(&ctx, "{\"ok\":true}"); // 若内部再取锁 → 此处死锁
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"ok\":true}");
            let _ = std::fs::remove_file(&path);
        }

        // 测试用 AppCtx：数据文件放在临时目录，其余字段取中性默认值
        fn test_ctx(dir: &std::path::Path) -> AppCtx {
            let _ = std::fs::create_dir_all(dir);
            AppCtx {
                data_path: dir.join("data.json"),
                state: Mutex::new(json!({})),
                stop: AtomicBool::new(false),
                chat_seq: std::sync::atomic::AtomicU64::new(0),
                chat_cancelled: AtomicBool::new(false),
                bubble_anchor_below: Mutex::new(false),
                fg_before: Mutex::new(0),
                pet_visible: Mutex::new(true),
                pending: Mutex::new(vec![]),
                dnd_queue: Mutex::new(vec![]),
                file_lock: Mutex::new(()),
                tool_wait: Mutex::new(std::collections::HashMap::new()),
                clipboard_last: Mutex::new(String::new()),
                dismissed_hints: Mutex::new(std::collections::HashSet::new()),
                skin_assets: Mutex::new(std::collections::HashMap::new()),
                http: reqwest::Client::new(),
            }
        }

        // NFR-PERF-004：皮肤图片 / 音效必须离开 data.json，保存后再读回结构不变
        #[test]
        fn skin_assets_are_externalized_and_hydrated() {
            let dir = std::env::temp_dir().join("deskpet-skin-blob");
            let _ = std::fs::remove_dir_all(&dir);
            let ctx = test_ctx(&dir);
            let durl = "data:image/png;base64,AAAA";
            let initial = json!({
                "settings": {
                    "activeSkin": "sk-1",
                    "skins": [
                        { "id": "sk-1", "type": "pack", "name": "A",
                          "pack": { "name": "A", "states": {"idle": "a.png"},
                                    "files": {"a.png": durl}, "sounds": {"reminder.ogg": "data:audio/ogg;base64,BBBB"} } },
                        { "id": "sk-2", "type": "pack", "name": "B",
                          "pack": { "name": "B", "states": {"idle": "b.png"}, "files": {"b.png": durl} } }
                    ],
                    "skinPack": { "name": "A", "states": {"idle": "a.png"}, "files": {"a.png": durl}, "sounds": {} }
                }
            });
            {
                let mut st = ctx.state.lock().unwrap();
                *st = initial.clone();
            }
            absorb_state(&ctx, initial.clone(), "settings");

            // 状态（内部形态）里不再有图片数据，只剩引用
            let stored = ctx.state.lock().unwrap().clone();
            let text = serde_json::to_string(&stored).unwrap();
            assert!(!text.contains("data:image/png"), "data.json 里仍内联图片：{} 字节", text.len());
            assert!(stored["settings"]["skins"][0]["pack"]["files"].as_object().is_none());
            let rel = stored["settings"]["skins"][0]["pack"][SKIN_BLOB_MARK].as_str().unwrap().to_string();
            assert!(rel.starts_with("skins/"), "引用路径异常：{rel}");
            // 两个皮肤各自一个文件
            assert_ne!(
                stored["settings"]["skins"][1]["pack"][SKIN_BLOB_MARK].as_str(),
                Some(rel.as_str())
            );
            assert!(skin_blob_path(&ctx, &rel).unwrap().exists(), "资源文件未落盘");

            // 读回（前端形态）：结构与初始一致，且含图片与音效
            let hydrated = state_hydrated(&ctx);
            assert_eq!(hydrated["settings"]["skins"][0]["pack"]["files"]["a.png"], durl);
            assert_eq!(hydrated["settings"]["skins"][0]["pack"]["sounds"]["reminder.ogg"], "data:audio/ogg;base64,BBBB");
            assert_eq!(hydrated["settings"]["skinPack"]["files"]["a.png"], durl);
            // 前端形态同时带引用标记：保存时据此把资源换回引用，避免回传十几 MB
            assert_eq!(
                hydrated["settings"]["skins"][0]["pack"][SKIN_BLOB_MARK].as_str(),
                Some(rel.as_str())
            );
            // 回传时只带标记、不带内容：再次保存不得把资源写丢
            let echo = hydrated.clone();
            absorb_state(&ctx, echo, "settings");
            let after = state_hydrated(&ctx);
            assert_eq!(after["settings"]["skins"][0]["pack"]["files"]["a.png"], durl);
            assert_eq!(
                after["settings"]["skins"][0]["pack"]["sounds"]["reminder.ogg"],
                "data:audio/ogg;base64,BBBB",
                "前端回传只有引用时，音效不能被冲掉"
            );

            // 保存时体积只跟元数据有关：100 KB 图片 → 状态文本远小于 1 KB
            let small = ctx.state.lock().unwrap().clone();
            assert!(serde_json::to_string(&small).unwrap().len() < 2048);
            let _ = std::fs::remove_dir_all(&dir);
        }

        // 引用路径必须限定在 skins/ 下（防路径穿越）
        #[test]
        fn skin_blob_path_rejects_traversal() {
            let dir = std::env::temp_dir().join("deskpet-skin-blob-path");
            let ctx = test_ctx(&dir);
            for bad in ["../evil.json", "skins/../evil.json", "skins/a/b.json", "other/a.json", "skins/a.txt", ""] {
                assert!(skin_blob_path(&ctx, bad).is_none(), "应拒绝 {bad}");
            }
            assert!(skin_blob_path(&ctx, "skins/sk-1.json").is_some());
            let _ = std::fs::remove_dir_all(&dir);
        }

        // FR-PET-005：越界坐标必须被夹回工作区，整窗可见
        #[test]
        fn pet_position_is_clamped_into_work_area() {
            let work = work_area_at(960, 500);
            let w = 120;
            let h = 112;
            // 右下溢出（用户现场：y=903，工作区高 1032）
            let (x, y) = clamp_to_work_area(work.right - 50, work.bottom - 10, w, h);
            assert!(x + w <= work.right && y + h <= work.bottom, "右下未夹紧：({x},{y})");
            // 左上溢出
            let (x, y) = clamp_to_work_area(work.left - 200, work.top - 200, w, h);
            assert_eq!((x, y), (work.left, work.top));
            // 尚未越界的位置保持原样（不能把正常摆放的宠物强行挪走）
            let inside_x = work.left + 100;
            let inside_y = work.top + 100;
            assert_eq!(clamp_to_work_area(inside_x, inside_y, w, h), (inside_x, inside_y));
        }

        // P2 多显示器：工作区边界不能因窗口过大而反转成负范围，否则散步会在原地抖动
        #[test]
        fn work_area_bounds_never_invert_for_oversized_window() {
            let work = work_area_at(960, 500);
            let w = (work.right - work.left) + 400;
            let (x, _) = clamp_to_work_area(work.left + 100, work.top, w, 100);
            assert_eq!(x, work.left, "窗口比工作区还宽时应贴左，而不是产生负范围");
        }

        fn rem(id: &str, due: i64, rule: &str) -> Value {
            json!({"id": id, "content": id, "due": due, "rule": rule, "enabled": true})
        }

        #[test]
        fn reminders_fire_before_reschedule() {
            // 回归：每日提醒曾被直接顺延且不播报；重复提醒必须先触发再顺延
            let now = 1_000_000_000_000;
            let mut rems = vec![
                rem("daily", now - 1, "daily"),
                rem("weekly", now - 1, "weekly"),
                json!({"id":"interval","content":"interval","due": now - 1,"rule":"interval","intervalMin":30,"enabled":true}),
                rem("once", now - 1, "once"),
                rem("future", now + 60_000, "daily"),
            ];
            let (fired, changed, skipped) =
                process_reminders(&mut rems, now, true, REMINDER_CATCH_UP_DEFAULT_MIN * 60_000);
            let ids: Vec<&str> = fired.iter().filter_map(|r| r["id"].as_str()).collect();
            assert_eq!(ids, vec!["daily", "weekly", "interval", "once"]);
            assert!(changed);
            assert_eq!(skipped, 0);
            // once 被移除；其余重复项保留且 due 已推进到未来
            assert_eq!(rems.len(), 4);
            for r in &rems {
                if r["id"] == "future" {
                    assert_eq!(r["due"].as_i64().unwrap(), now + 60_000);
                } else {
                    assert!(r["due"].as_i64().unwrap() > now, "{:?}", r);
                }
            }
            let daily = rems.iter().find(|r| r["id"] == "daily").unwrap();
            assert_eq!(daily["due"].as_i64().unwrap(), now - 1 + 86_400_000);
            let interval = rems.iter().find(|r| r["id"] == "interval").unwrap();
            assert_eq!(interval["due"].as_i64().unwrap(), now - 1 + 1_800_000);
        }

        #[test]
        fn reminders_disabled_and_far_past() {
            let now = 1_700_000_000_000;
            let mut rems = vec![
                json!({"id":"off","content":"off","due":now - 1,"rule":"once","enabled":false}),
                rem("stale", now - 3 * 86_400_000, "daily"),
                json!({"id":"bad","content":"bad","due":now - 1,"rule":"interval","intervalMin":0,"enabled":true}),
            ];
            let (fired, changed, skipped) =
                process_reminders(&mut rems, now, true, REMINDER_CATCH_UP_DEFAULT_MIN * 60_000);
            assert_eq!(fired.len(), 1); // off 不触发；stale 超过 24 小时补发上限被跳过
            assert_eq!(skipped, 1);
            assert!(changed);
            // intervalMin 非法时按 1 分钟兜底，继续推进到未来
            let bad = rems.iter().find(|r| r["id"] == "bad").unwrap();
            assert!(bad["due"].as_i64().unwrap() > now);
        }

        // FR-REM-008：错过但仍在补发上限内的提醒只补发一次；
        // 超过上限或关闭补发时不播报，重复提醒仍顺延到未来。
        #[test]
        fn reminders_catch_up_once_and_respect_limit() {
            let now = 1_700_000_000_000;
            let mut rems = vec![
                rem("inside", now - 3_600_000, "once"),
                rem("outside", now - 25 * 3_600_000, "once"),
                rem("daily_stale", now - 25 * 3_600_000, "daily"),
            ];
            let (fired, changed, skipped) =
                process_reminders(&mut rems, now, true, REMINDER_CATCH_UP_DEFAULT_MIN * 60_000);
            let ids: Vec<&str> = fired.iter().filter_map(|r| r["id"].as_str()).collect();
            assert_eq!(ids, vec!["inside"], "24 小时内只补发一次，过期项不得播报");
            assert_eq!(skipped, 2);
            assert!(changed);
            assert!(rems.iter().all(|r| r["id"] != "inside" && r["id"] != "outside"));
            let daily = rems.iter().find(|r| r["id"] == "daily_stale").unwrap();
            assert!(daily["due"].as_i64().unwrap() > now, "跳过后仍必须顺延");

            // 关闭补发：错过 10 分钟的提醒也不再播报，但重复项继续顺延
            let mut rems = vec![
                rem("missed", now - 600_000, "once"),
                rem("repeat", now - 600_000, "interval"),
            ];
            rems[1]["intervalMin"] = json!(30);
            let (fired, _, skipped) = process_reminders(&mut rems, now, false, 86_400_000);
            assert!(fired.is_empty());
            assert_eq!(skipped, 2);
            let repeat = rems.iter().find(|r| r["id"] == "repeat").unwrap();
            assert!(repeat["due"].as_i64().unwrap() > now);
        }

        // 调度抖动（秒级延迟）不属于“错过”，即使关闭补发也必须正常播报。
        #[test]
        fn reminders_tick_jitter_still_fires_when_catch_up_off() {
            let now = 1_700_000_000_000;
            let mut rems = vec![rem("jitter", now - 2_000, "once")];
            let (fired, _, skipped) = process_reminders(&mut rems, now, false, 0);
            assert_eq!(fired.len(), 1);
            assert_eq!(skipped, 0);
            assert!(rems.is_empty());
        }

        #[test]
        fn context_trim_keeps_system_messages() {
            let mut msgs = vec![
                ChatMsg { role: "system".into(), content: "SYS".into(), ..Default::default() },
                ChatMsg { role: "user".into(), content: "u1".into(), ..Default::default() },
                ChatMsg { role: "assistant".into(), content: "a1".into(), ..Default::default() },
                ChatMsg { role: "user".into(), content: "u2".into(), ..Default::default() },
            ];
            assert!(trim_context(&mut msgs));
            assert_eq!(msgs.len(), 2);
            assert_eq!(msgs[0].role, "system");
            assert_eq!(msgs[1].content, "u2");
            // 只剩 system 时无法再裁剪
            let mut only_sys = vec![ChatMsg { role: "system".into(), content: "SYS".into(), ..Default::default() }];
            assert!(!trim_context(&mut only_sys));
        }

        #[test]
        fn detects_context_overflow_messages() {
            assert!(is_context_too_long("This model's maximum context length is 8192 tokens"));
            assert!(is_context_too_long("上下文长度超出限制"));
            assert!(!is_context_too_long("rate limit exceeded"));
        }

        #[test]
        fn azure_url_and_endpoint_detection() {
            assert!(is_azure_endpoint("https://foo.openai.azure.com/openai/deployments/gpt4"));
            assert!(!is_azure_endpoint("https://api.openai.com/v1"));
            let u = azure_url("https://foo.openai.azure.com/openai/deployments/gpt4", "/chat/completions");
            assert!(u.ends_with("/chat/completions?api-version=2024-02-01"), "{}", u);
            let u2 = azure_url("https://foo.openai.azure.com/x?api-version=2024-06-01", "/chat/completions");
            assert!(u2.contains("api-version=2024-06-01"));
            assert_eq!(u2.matches("api-version=").count(), 1);
        }

        #[test]
        fn state_merge_protects_backend_authority() {
            let mut st = json!({
                "reminders": [{"id":"r1","content":"keep"}],
                "settings": {"petScale": 1.4, "dnd": true, "petPos": {"x": 10, "y": 20}, "skin": "blue", "customSkin": {"name":"a.gif"}},
                "sessions": []
            });
            let incoming = json!({
                "reminders": [],
                "settings": {"petScale": 1.0, "dnd": false, "petPos": {"x": 0, "y": 0}, "skin": "orange", "customSkin": null},
                "sessions": [{"id":"s1"}]
            });
            merge_state_snapshot(&mut st, incoming, "bubble");
            assert_eq!(st["reminders"][0]["id"], "r1");
            assert_eq!(st["settings"]["petScale"], 1.4);
            assert_eq!(st["settings"]["dnd"], true);
            assert_eq!(st["settings"]["petPos"]["x"], 10);
            assert_eq!(st["settings"]["customSkin"]["name"], "a.gif");
            // 非设置窗口可以修改皮肤
            assert_eq!(st["settings"]["skin"], "orange");
            assert_eq!(st["sessions"][0]["id"], "s1");

            // 设置窗口的修改是权威的
            let incoming2 = json!({
                "reminders": [],
                "settings": {"petScale": 0.8, "dnd": false, "petPos": {"x": 0, "y": 0}},
                "sessions": []
            });
            merge_state_snapshot(&mut st, incoming2, "settings");
            assert_eq!(st["settings"]["petScale"], 0.8);
            assert_eq!(st["settings"]["dnd"], false);
            // 宠物位置仍由后端命令维护
            assert_eq!(st["settings"]["petPos"]["x"], 10);
            assert_eq!(st["reminders"][0]["id"], "r1");
        }

        // 桌面散步：默认关闭；宠物窗口的全量保存不得覆盖主进程里的散步 / 专注配置
        #[test]
        fn walk_defaults_off_and_keeps_backend_config() {
            let d = default_state();
            assert_eq!(d["settings"]["walk"]["enabled"], false);
            assert_eq!(d["settings"]["walk"]["idleSec"], 120);
            assert_eq!(d["settings"]["walk"]["maxPerCycle"], 1);
            assert_eq!(d["settings"]["walk"]["distance"], "medium");
            assert_eq!(d["settings"]["focusMode"], false);

            let mut st = json!({
                "reminders": [],
                "settings": {
                    "walk": {"enabled": true, "idleSec": 60, "maxPerCycle": 2, "distance": "long"},
                    "focusMode": true
                }
            });
            let incoming = json!({
                "reminders": [],
                "settings": {
                    "walk": {"enabled": false, "idleSec": 120, "maxPerCycle": 1, "distance": "medium"},
                    "focusMode": false
                }
            });
            merge_state_snapshot(&mut st, incoming, "pet");
            assert_eq!(st["settings"]["walk"]["enabled"], true);
            assert_eq!(st["settings"]["walk"]["distance"], "long");
            assert_eq!(st["settings"]["focusMode"], true);

            // 设置窗口是权威来源
            let settings_snapshot = json!({
                "reminders": [],
                "settings": {
                    "walk": {"enabled": false, "idleSec": 120, "maxPerCycle": 1, "distance": "medium"},
                    "focusMode": false
                }
            });
            merge_state_snapshot(&mut st, settings_snapshot, "settings");
            assert_eq!(st["settings"]["walk"]["enabled"], false);
            assert_eq!(st["settings"]["focusMode"], false);
        }

        #[test]
        fn warm_unlocks_grow_with_use_and_never_penalize_absence() {
            let mut st = default_state();
            assert_eq!(warm_unlocks(&st)["score"], 0);
            assert!(!warm_unlocked(&st, "memory"));
            assert!(!warm_unlocked(&st, "walk"));
            assert!(!warm_unlocked(&st, "tools"));
            assert!(!warm_unlocked(&st, "chatter"));

            // 非连续的三天 + 对话 + 互动深度共同推进；档案里没有「连续登录 / 断签」字段。
            st["warm"]["profile"]["days"] = json!(["2026-11-20", "2026-11-21", "2026-11-25"]);
            st["warm"]["profile"]["interactions"] = json!(40);
            st["stats"]["requests"] = json!(30);
            st["memories"] = json!([{"id": "m1", "content": "喜欢蓝色", "ts": 1}]);
            let grown = warm_unlocks(&st);
            assert!(grown["score"].as_u64().unwrap() >= 18);
            assert!(warm_unlocked(&st, "memory"));
            assert!(warm_unlocked(&st, "walk"));
            assert!(warm_unlocked(&st, "tools"));
            assert!(warm_unlocked(&st, "chatter"));
            assert!(st["warm"]["profile"]["streak"].is_null());
            assert!(st["warm"]["profile"]["missedDays"].is_null());
            // 一周不来只是分数停住：不倒退、不回锁、也不生成任何负向记录。
            assert_eq!(warm_unlocks(&st)["score"], grown["score"]);
            assert_eq!(count_user_messages(&st), 0);
        }

        #[test]
        fn warm_thresholds_are_configurable() {
            let mut st = default_state();
            st["warm"]["thresholds"]["walk"] = json!(1);
            st["stats"]["requests"] = json!(3);
            assert!(warm_unlocked(&st, "walk"));
            st["warm"]["thresholds"]["walk"] = json!(9999);
            assert!(!warm_unlocked(&st, "walk"));
        }

        // 暖科技 P2：默契小动作分阶段解锁，解锁前不出现，久别不回退，阈值可配
        #[test]
        fn warm_gestures_unlock_in_stages_without_regression() {
            let mut st = default_state();
            let g0 = warm_unlocks(&st)["gestures"].clone();
            for k in ["blink", "pat", "stretch", "yawn", "paw", "look"] {
                assert!(!g0[k].as_bool().unwrap_or(false), "{} 不应在初始解锁", k);
            }

            // score = 1 天 * 3 + 互动 10 / 5 = 5：只解锁最早的两个
            st["warm"]["profile"]["days"] = json!(["2026-11-20"]);
            st["warm"]["profile"]["interactions"] = json!(10);
            let g1 = warm_unlocks(&st)["gestures"].clone();
            assert!(g1["blink"].as_bool().unwrap());
            assert!(g1["pat"].as_bool().unwrap());
            assert!(!g1["stretch"].as_bool().unwrap());
            assert!(!g1["look"].as_bool().unwrap());

            // score = 3 天 * 3 + 互动 60 / 5 = 21：六个动作全部可用
            st["warm"]["profile"]["days"] = json!(["2026-11-20", "2026-11-21", "2026-11-25"]);
            st["warm"]["profile"]["interactions"] = json!(60);
            let g2 = warm_unlocks(&st)["gestures"].clone();
            for k in ["blink", "pat", "stretch", "yawn", "paw", "look"] {
                assert!(g2[k].as_bool().unwrap_or(false), "{} 应已解锁", k);
            }

            // 一周不来只让进度停住：分数与已解锁动作都不回退
            let score = warm_unlocks(&st)["score"].as_u64().unwrap();
            st["warm"]["profile"]["lastActiveAt"] = json!(1);
            assert_eq!(warm_unlocks(&st)["score"].as_u64().unwrap(), score);
            for k in ["blink", "pat", "stretch", "yawn", "paw", "look"] {
                assert!(warm_unlocks(&st)["gestures"][k].as_bool().unwrap(), "{} 不应回退", k);
            }

            // 阈值可配：抬高后该动作不再满足条件
            st["warm"]["thresholds"]["gestureLook"] = json!(9999);
            assert!(!warm_unlocks(&st)["gestures"]["look"].as_bool().unwrap());
        }

        #[test]
        fn warm_progress_survives_frontend_snapshot() {
            let mut st = default_state();
            st["warm"]["profile"]["days"] = json!(["2026-11-20", "2026-11-21", "2026-11-25"]);
            st["warm"]["profile"]["interactions"] = json!(40);
            let incoming = json!({
                "warm": {"profile": {"days": [], "interactions": 0, "lastActiveAt": 0}},
                "settings": {}
            });
            merge_state_snapshot(&mut st, incoming, "bubble");
            assert_eq!(st["warm"]["profile"]["days"].as_array().unwrap().len(), 3);
            assert_eq!(st["warm"]["profile"]["interactions"], 40);
        }

        #[test]
        fn upgrade_fills_missing_defaults_without_overwriting_user_data() {
            let mut loaded = json!({
                "settings": {"lowFps": false, "voice": true, "bubbleW": 300},
                "sessions": [{"id": "s-user"}],
                "providers": [{"id": "p-user"}]
            });
            fill_defaults(&default_state(), &mut loaded);
            // 旧文件缺失的新字段补默认值
            assert_eq!(loaded["settings"]["summaryThreshold"], 24);
            assert_eq!(loaded["settings"]["voiceRate"], 1);
            assert_eq!(loaded["settings"]["dndStart"], "");
            // 用户已有值不被覆盖
            assert_eq!(loaded["settings"]["lowFps"], false);
            assert_eq!(loaded["settings"]["voice"], true);
            assert_eq!(loaded["settings"]["bubbleW"], 300);
            // 数组整体保留，不混入默认示例
            assert_eq!(loaded["sessions"][0]["id"], "s-user");
            assert_eq!(loaded["providers"][0]["id"], "p-user");
            // 嵌套对象也只补缺失键
            assert!(loaded["settings"]["toolSettings"]["openWhitelist"].is_array());
        }

        #[test]
        fn write_state_file_is_atomic_and_backs_up() {
            let dir = std::env::temp_dir().join("deskpet-regression-atomic");
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("data.json");
            let ctx = AppCtx {
                data_path: path.clone(),
                state: Mutex::new(json!({})),
                stop: AtomicBool::new(false),
                chat_seq: std::sync::atomic::AtomicU64::new(0),
                chat_cancelled: AtomicBool::new(false),
                bubble_anchor_below: Mutex::new(false),
                fg_before: Mutex::new(0),
                pet_visible: Mutex::new(true),
                pending: Mutex::new(vec![]),
                dnd_queue: Mutex::new(vec![]),
                file_lock: Mutex::new(()),
                tool_wait: Mutex::new(std::collections::HashMap::new()),
                clipboard_last: Mutex::new(String::new()),
                dismissed_hints: Mutex::new(std::collections::HashSet::new()),
                skin_assets: Mutex::new(std::collections::HashMap::new()),
                http: reqwest::Client::new(),
            };
            write_state_file(&ctx, "{\"v\":1}");
            // 小文件每次写盘都会刷新备份：第二次写入前 .bak 应是第一次的内容
            write_state_file(&ctx, "{\"v\":2}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"v\":2}");
            let bak = path.with_extension("json.bak");
            assert_eq!(std::fs::read_to_string(&bak).unwrap(), "{\"v\":1}");
            assert!(!path.with_extension("json.tmp").exists());

            // 大文件 + 新鲜备份：不再每次全量复制（十几 MB 的额外 I/O 曾拖慢所有保存）
            let big = format!("{{\"pad\":\"{}\"}}", "x".repeat(3 * 1024 * 1024));
            write_state_file(&ctx, &big);
            let bak_before = std::fs::read_to_string(&bak).unwrap();
            write_state_file(&ctx, &format!("{{\"pad\":\"{}\"}}", "y".repeat(3 * 1024 * 1024)));
            assert_eq!(std::fs::read_to_string(&bak).unwrap(), bak_before, "大文件不应每次复制备份");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn token_budget_trims_oldest_non_system() {
            // CJK 约 1 字 1 token；仅 system 时不得无限裁剪
            let mut msgs = vec![
                ChatMsg { role: "system".into(), content: "系统提示".into(), ..Default::default() },
                ChatMsg { role: "user".into(), content: "很早的消息".repeat(50), ..Default::default() },
                ChatMsg { role: "assistant".into(), content: "较早的回复".repeat(50), ..Default::default() },
                ChatMsg { role: "user".into(), content: "最新问题".into(), ..Default::default() },
            ];
            let before = msgs.len();
            assert!(trim_to_budget(&mut msgs, 80));
            assert!(msgs.len() < before);
            assert_eq!(msgs[0].role, "system");
            assert_eq!(msgs.last().unwrap().content, "最新问题");
            assert!(est_tokens("你好") >= 2);
            assert!(est_tokens("hello") <= 3);
            let mut only_sys = vec![ChatMsg { role: "system".into(), content: "很长".repeat(200), ..Default::default() }];
            assert!(!trim_to_budget(&mut only_sys, 10));
        }

        #[test]
        fn mock_chunks_split_on_char_boundary() {
            // 回归：v0.2.7 按字节切片，中文/emoji 落在非字符边界 → panic → 进程崩溃
            let s = "你好，我是团子🐱。**粗体** abc";
            let out = mock_chunks(s);
            assert_eq!(out.concat(), s);
            let long = "专注搭子番茄钟提醒".repeat(60);
            let parts = mock_chunks(&long);
            assert!(parts.len() > 1);
            assert_eq!(parts.concat(), long);
            assert!(mock_chunks("").is_empty());
        }

        #[test]
        fn ollama_endpoint_detection_and_urls() {
            assert!(is_ollama_endpoint("http://localhost:11434/v1"));
            assert!(is_ollama_endpoint("http://127.0.0.1:11434"));
            assert!(is_ollama_endpoint("https://ollama.example.com/v1"));
            assert!(!is_ollama_endpoint("https://api.deepseek.com/v1"));
            assert_eq!(ollama_chat_url("http://localhost:11434/v1"), "http://localhost:11434/api/chat");
            assert_eq!(ollama_chat_url("http://localhost:11434"), "http://localhost:11434/api/chat");
            assert_eq!(ollama_chat_url("http://localhost:11434/api"), "http://localhost:11434/api/chat");
            assert_eq!(ollama_chat_url("http://localhost:11434/api/chat"), "http://localhost:11434/api/chat");
            assert_eq!(ollama_root("http://localhost:11434/v1/"), "http://localhost:11434");
        }

        #[test]
        fn ollama_ndjson_parsing_and_oom_hint() {
            let line = r#"{"message":{"role":"assistant","content":"hi"},"done":false}"#;
            assert_eq!(ollama_delta(line).unwrap(), "hi");
            assert!(ollama_delta(r#"{"message":{"content":""},"done":true}"#).is_none());
            assert!(ollama_line_error(
                r#"{"error":"llama-server reported out-of-memory during startup"}"#
            )
            .unwrap()
            .contains("out-of-memory"));
            assert!(ollama_delta(r#"{"response":"pong","done":true}"#).unwrap() == "pong");
            assert!(is_local_oom(
                "llama-server startup failed before projector CPU offload retry: GGML_ASSERT(buffer) failed"
            ));
            assert!(is_local_oom("failed to allocate CPU buffer of size 671354880"));
            assert!(!is_local_oom("rate limited"));
            let hint = local_oom_hint("qwen3.5:2b", "out-of-memory");
            assert!(hint.contains("qwen3.5:2b"));
            assert!(hint.contains("上下文 Token 上限"));
            // 非 OOM 错误不应被误包装成内存建议
            assert_eq!(
                ollama_error_text("m", "model 'x' not found"),
                "model 'x' not found"
            );
            assert!(ollama_error_text("m", "failed to allocate CPU buffer").contains("内存不足"));
        }

        // FR-SKN-002：皮肤包解析（正常、缺清单、路径穿越、超大文件）
        fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
            use std::io::Write;
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut w = zip::ZipWriter::new(&mut buf);
                let opts = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored);
                for (name, data) in entries {
                    w.start_file(*name, opts).unwrap();
                    w.write_all(data).unwrap();
                }
                w.finish().unwrap();
            }
            buf.into_inner()
        }

#[cfg(test)]
mod codex_contract_tests {
    use super::*;

    fn tiny_png(width: u32, height: u32, fill: [u8; 4]) -> Vec<u8> {
        let px = fill.repeat((width * height) as usize);
        png_encode_rgba(width, height, &px).unwrap()
    }

    fn atlas_png() -> Vec<u8> {
        // 每行只用契约规定的前几列，其余列保持完全透明
        let (w, h) = (CODEX_ATLAS_W, CODEX_ATLAS_H);
        let mut px = vec![0u8; (w * h * 4) as usize];
        for (row, cols) in [(0usize, 6u32), (1, 8), (2, 8), (3, 4), (4, 5), (5, 8), (6, 6), (7, 6), (8, 6)] {
            for col in 0..cols {
                for y in 0..CODEX_CELL_H {
                    for x in 0..CODEX_CELL_W {
                        let o = (((row as u32 * CODEX_CELL_H + y) * w) + col * CODEX_CELL_W + x) * 4;
                        px[o as usize..o as usize + 4]
                            .copy_from_slice(&[30 + row as u8, 60 + col as u8, 120, 255]);
                    }
                }
            }
        }
        png_encode_rgba(w, h, &px).unwrap()
    }

    #[test]
    fn png_edit_roundtrip_is_lossless() {
        let img = atlas_png();
        let back = png_decode(&img).unwrap();
        assert_eq!((back.width, back.height), (CODEX_ATLAS_W, CODEX_ATLAS_H));
        assert_eq!(back.pixel(0, 0), [30, 60, 120, 255]);
        // 第 0 行第 6 列之外：未使用列必须仍然完全透明
        let unused = back.pixel(6 * CODEX_CELL_W + 10, 10);
        assert_eq!(unused[3], 0);
        // 第 4 行只要 5 帧，第 5 列必须透明
        assert_eq!(back.pixel(5 * CODEX_CELL_W + 10, 4 * CODEX_CELL_H + 10)[3], 0);
    }

    #[test]
    fn codex_zip_parses_contract_atlas() {
        let zip = build_zip(&[
            ("pet.json", r#"{"id":"round-cat-codex","displayName":"Round Cat","description":"demo","spritesheetPath":"spritesheet.png"}"#.as_bytes()),
            ("spritesheet.png", &atlas_png()),
            ("../../evil.png", &tiny_png(8, 8, [255, 0, 0, 255])),
        ]);
        let pack = read_codex_zip(&zip).unwrap();
        assert_eq!(pack["format"], "codex");
        assert_eq!(pack["name"], "Round Cat");
        assert_eq!(pack["id"], "round-cat-codex");
        assert_eq!(pack["spritesheetPath"], "spritesheet.png");
        assert_eq!(pack["atlas"]["width"], 1536);
        assert_eq!(pack["rows"].as_array().unwrap().len(), 9);
        // 行名与契约行序一致
        let names: Vec<&str> = pack["rows"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert_eq!(names, CODEX_ROW_NAMES.to_vec());
        // 未使用列不产生帧：idle 6 帧、waving 4 帧
        let rows = pack["rows"].as_array().unwrap();
        assert_eq!(rows[0]["frames"], 6);
        assert_eq!(rows[3]["frames"], 4);
        // 状态映射：running -> work，waiting -> talk，failed -> error
        assert_eq!(pack["states"]["idle"], "idle");
        assert_eq!(pack["states"]["work"], "running");
        assert_eq!(pack["states"]["talk"], "waiting");
        assert_eq!(pack["states"]["error"], "failed");
        assert_eq!(pack["states"]["drag"], "running-right");
        // 路径穿越的条目被丢弃
        assert!(!pack["files"].as_object().unwrap().keys().any(|k| k.contains("evil")));
    }

    #[test]
    fn codex_zip_rejects_wrong_size_and_missing_manifest() {
        let small = tiny_png(192, 208, [1, 2, 3, 255]);
        let bad = build_zip(&[
            ("pet.json", br#"{"id":"a","displayName":"A","spritesheetPath":"spritesheet.png"}"#),
            ("spritesheet.png", &small),
        ]);
        assert!(read_codex_zip(&bad).unwrap_err().contains("1536"));

        let sheet = atlas_png();
        let no_manifest = build_zip(&[("spritesheet.png", &sheet)]);
        assert!(read_codex_zip(&no_manifest).unwrap_err().contains("pet.json"));

        let no_sheet = build_zip(&[("pet.json", br#"{"id":"a","displayName":"A"}"#)]);
        assert!(read_codex_zip(&no_sheet).is_err());
    }

    // 用占位符 Q 代替双引号，避免与 Rust 字符串转义互相干扰
    fn q(t: &str) -> String {
        t.replace('Q', "\"")
    }

    #[test]
    fn codex_svg_atlas_is_sliceable() {
        let svg = q("Q<svg xmlns=Qhttp://www.w3.org/2000/svgQ viewBox=Q0 0 1536 1872Q>Q<rect x=Q0Q y=Q0Q width=Q192Q height=Q208Q fill=Q#FFAA00Q/>Q</svg>Q");
        let zip = build_zip(&[
            ("pet.json", r#"{"id":"svg-pet","displayName":"SVG Pet","spritesheetPath":"spritesheet.svg"}"#.as_bytes()),
            ("spritesheet.svg", svg.as_bytes()),
        ]);
        let pack = read_codex_zip(&zip).unwrap();
        let sheet = pack["files"]["codex-row-0-idle"].as_str().unwrap();
        assert!(sheet.starts_with("data:image/svg+xml;base64,"));
        assert_eq!(pack["rows"].as_array().unwrap().len(), 9);
    }

    #[test]
    fn codex_svg_rejects_scripts_and_links() {
        let bad = q("Q<svg xmlns=Qhttp://www.w3.org/2000/svgQ viewBox=Q0 0 1536 1872Q>Q<scriptQalert(1)Q</scriptQ>Q<rect width=Q1Q height=Q1Q/>Q</svg>Q");
        assert!(codex_svg_sanitize(&bad).is_err());
        let bad_link = q("Q<svg xmlns=Qhttp://www.w3.org/2000/svgQ viewBox=Q0 0 1536 1872Q>Q<image href=Qhttps://evil/x.pngQ/>Q</svg>Q");
        assert!(codex_svg_sanitize(&bad_link).is_err());
        let ok = q("Q<svg xmlns=Qhttp://www.w3.org/2000/svgQ viewBox=Q0 0 1536 1872Q>Q<g fill=Q#123456Q>Q<rect x=Q1Q y=Q2Q width=Q3Q height=Q4Q/>Q</g>Q</svg>Q");
        let out = codex_svg_sanitize(&ok).unwrap();
        assert!(out.contains("viewBox=\"0 0 1536 1872\""));
        assert!(out.contains("<rect x=\"1\" y=\"2\" width=\"3\" height=\"4\"/>"));
    }

    const MANIFEST: &str = "{\"id\":\"round-cat-codex\",\"displayName\":\"Round Cat\",\"spritesheetPath\":\"spritesheet.png\"}";

    #[test]
    fn codex_export_builds_contract_atlas() {
        let pack = read_codex_zip(&build_zip(&[
            ("pet.json", MANIFEST.as_bytes()),
            ("spritesheet.png", &atlas_png()),
        ]))
        .unwrap();
        let (id, manifest, png) = codex_export_pack(&pack).unwrap();
        assert_eq!(id, "round-cat-codex");
        let m: Value = serde_json::from_str(&manifest).unwrap();
        assert_eq!(m["spritesheetPath"], "spritesheet.png");
        assert_eq!(m["displayName"], "Round Cat");
        let img = png_decode(&png).unwrap();
        assert_eq!((img.width, img.height), (1536, 1872));
        // 往返后像素保持一致（含未使用列的透明）
        // 导出时错误地走了状态回填（第 2 列）而非原始帧
        assert_eq!(img.pixel(0, 0), [30, 60, 120, 255]);
        assert_eq!(img.pixel(6 * CODEX_CELL_W + 10, 10)[3], 0);
    }

    #[test]
    fn codex_export_from_deskpet_states() {
        let png = tiny_png(64, 64, [9, 9, 9, 255]);
        let url = format!("data:image/png;base64,{}", base64_encode(&png));
        let files = json!({ "idle.png": url });
        let pack = json!({
            "name": "八态猫", "version": "1.0",
            "states": {"idle": "idle.png", "drag": "idle.png", "click": "idle.png", "talk": "idle.png",
                       "sleep": "idle.png", "work": "idle.png", "happy": "idle.png", "error": "idle.png"},
            "files": files, "sounds": {}
        });
        let (id, _, out) = codex_export_pack(&pack).unwrap();
        assert_eq!(id, "deskpet-skin");
        let img = png_decode(&out).unwrap();
        // 单图会被等比缩放并贴底放进格子（64×64 在 192×208 格内居中，底部对齐）
        assert_eq!(img.pixel(96, CODEX_CELL_H - 1), [9, 9, 9, 255]);
        assert_eq!(img.pixel(96, CODEX_CELL_H - 64), [9, 9, 9, 255]);
        // 等比缩放：64×64 图缩到 192×192 贴底，不拉伸、不裁切
        assert_eq!(img.pixel(0, CODEX_CELL_H - 192 + 96), [9, 9, 9, 255]);
        assert_eq!(img.pixel(96, CODEX_CELL_H - 192 - 1)[3], 0);
        // DeskPet 来源每行只有一帧（单状态一图），契约允许短行；多帧需在维护工具里补
        let cell_mid = |row: u32, col: u32| (col * CODEX_CELL_W + 96, row * CODEX_CELL_H + 16);
        let (x, y) = cell_mid(0, 0);
        assert_eq!(img.pixel(x, y)[3], 255);
        let (x, y) = cell_mid(0, 1);
        assert_eq!(img.pixel(x, y)[3], 0);

    }
}

        #[test]
        fn skin_pack_parses_manifest_and_states() {
            let png: &[u8] = b"PNGDATA";
            let zip = build_zip(&[
                ("skin.json", r#"{"name":"测试猫","version":"1.2","states":{"idle":"idle.png","happy":"../happy.png"},"sound":{"reminder":"ding.ogg"}}"#.as_bytes()),
                ("idle.png", png),
                ("happy.png", png),
                ("ding.ogg", b"OGGDATA"),
            ]);
            let pack = read_skin_zip(&zip).unwrap();
            assert_eq!(pack["name"], "测试猫");
            assert_eq!(pack["version"], "1.2");
            assert_eq!(pack["states"]["idle"], "idle.png");
            // 条目里写 ../ 也只取 basename，无法逃出包外
            assert_eq!(pack["states"]["happy"], "happy.png");
            // 未在 states 中声明的日常状态回退到 idle，第九态 walk 保持缺失
            assert_eq!(pack["states"]["talk"], "idle.png");
            assert!(pack["states"]["walk"].is_null());
            assert!(pack["files"]["idle.png"].as_str().unwrap().starts_with("data:image/png;base64,"));
            assert!(pack["sounds"]["ding.ogg"].as_str().unwrap().starts_with("data:audio/ogg;base64,"));
            assert!(read_skin_zip(b"not a zip").is_err());
        }

        // 九态模型：walk 是第九态，3×3 单图 / 皮肤包提供时全程保留，缺失时不能被 idle 顶替
        #[test]
        fn skin_pack_walk_state_roundtrips_without_idle_fallback() {
            let png: &[u8] = b"PNGDATA";
            let zip = build_zip(&[
                ("skin.json", r#"{"name":"会走路的猫","version":"1.0","states":{"idle":"idle.png","walk":"walk.gif"}}"#.as_bytes()),
                ("idle.png", png),
                ("walk.gif", png),
            ]);
            let pack = read_skin_zip(&zip).unwrap();
            assert_eq!(pack["states"]["walk"], "walk.gif");
            let again = read_skin_zip(&skin_zip_bytes(&pack).unwrap()).unwrap();
            assert_eq!(again["states"]["walk"], "walk.gif");

            let no_walk = build_zip(&[
                ("skin.json", r#"{"name":"不会走路的猫","states":{"idle":"idle.png"}}"#.as_bytes()),
                ("idle.png", png),
            ]);
            let plain = read_skin_zip(&no_walk).unwrap();
            assert!(plain["states"]["walk"].is_null());
            // 损坏的 walk 引用同样不能回退成 idle 的「假走路」
            let broken = build_zip(&[
                ("skin.json", r#"{"name":"坏引用","states":{"idle":"idle.png","walk":"missing.gif"}}"#.as_bytes()),
                ("idle.png", png),
            ]);
            assert!(read_skin_zip(&broken).unwrap()["states"]["walk"].is_null());
        }

        // 3×3 九态单图落库后的皮肤包：九个状态（含第 9 格 walk）必须完整往返
        #[test]
        fn skin_pack_parses_nine_states_from_3x3_sheet() {
            let png: &[u8] = b"PNGDATA";
            let manifest = r#"{"name":"九态小猫","version":"1.0","states":{"idle":"idle.png","drag":"drag.png","click":"click.png","talk":"talk.png","sleep":"sleep.png","work":"work.png","happy":"happy.png","error":"error.png","walk":"walk.png"}}"#;
            let entries: Vec<(&str, &[u8])> = vec![
                ("skin.json", manifest.as_bytes()),
                ("idle.png", png), ("drag.png", png), ("click.png", png),
                ("talk.png", png), ("sleep.png", png), ("work.png", png),
                ("happy.png", png), ("error.png", png), ("walk.png", png),
            ];
            let zip = build_zip(&entries);
            let pack = read_skin_zip(&zip).unwrap();
            assert_eq!(pack["states"].as_object().unwrap().len(), 9);
            for st in SKIN_STATES {
                assert!(pack["states"][st].as_str().is_some(), "状态 {} 缺失", st);
            }
            assert_eq!(pack["states"]["walk"], "walk.png");
            let again = read_skin_zip(&skin_zip_bytes(&pack).unwrap()).unwrap();
            assert_eq!(again["states"].as_object().unwrap().len(), 9);
            assert_eq!(again["states"]["walk"], "walk.png");
            assert_eq!(again["files"].as_object().unwrap().len(), 9);
        }

        #[test]
        fn skin_pack_rejects_missing_manifest_and_bad_name() {
            let zip = build_zip(&[("idle.png", b"x")]);
            assert!(read_skin_zip(&zip).unwrap_err().contains("skin.json"));
            let zip2 = build_zip(&[
                ("skin.json", r#"{"name":"","states":{"idle":"idle.png"}}"#.as_bytes()),
                ("idle.png", b"x"),
            ]);
            assert!(read_skin_zip(&zip2).is_err());
            let zip3 = build_zip(&[("skin.json", r#"{"name":"空包"}"#.as_bytes())]);
            assert!(read_skin_zip(&zip3).unwrap_err().contains("图片"));
        }


        // 回归：旧请求不得因新一轮请求重置 stop 而「复活」，且被新请求取代后必须自认过期
        #[test]
        fn chat_abort_respects_generation() {
            let stop = AtomicBool::new(false);
            let cancelled = AtomicBool::new(false);
            let seq = std::sync::atomic::AtomicU64::new(5);
            let aborted = |seq_seen: u64| {
                stop.load(Ordering::SeqCst)
                    || cancelled.load(Ordering::SeqCst)
                    || seq.load(Ordering::SeqCst) != seq_seen
            };
            assert!(!aborted(5));
            // 用户点停止
            stop.store(true, Ordering::SeqCst);
            cancelled.store(true, Ordering::SeqCst);
            assert!(aborted(5));
            // 新一轮请求：代际 +1 并清空 stop/cancelled
            seq.fetch_add(1, Ordering::SeqCst);
            stop.store(false, Ordering::SeqCst);
            cancelled.store(false, Ordering::SeqCst);
            // 新请求继续跑，旧请求因为代际不一致仍然退出（关键：不会复活并抢占前端状态）
            assert!(!aborted(6));
            assert!(aborted(5));
        }

        #[test]
        fn base64_roundtrip() {
            for s in [&b""[..], b"a", b"ab", b"abc", b"hello world!", &[0u8, 255, 128, 7]] {
                let enc = base64_encode(s);
                assert_eq!(base64_decode(&enc).unwrap(), s.to_vec(), "{}", enc);
            }
            assert!(base64_decode("a$b").is_err());
            assert_eq!(base64_decode("aGVs\nbG8=").unwrap(), b"hello".to_vec());
        }

        // 产品相关性收敛（SRS v1.2 / 审计 D1~D5）：默认状态不得再带开发者面板字段
        #[test]
        fn default_state_has_no_developer_panel_fields() {
            let v = default_state();
            for k in ["priceIn", "priceOut"] {
                assert!(v["settings"].get(k).is_none(), "默认状态不应包含 {}", k);
            }
            // 自动更新默认关闭（减少隐藏出站），手动检查仍可用
            assert_eq!(v["settings"]["updateAuto"], false);
            // 更新仓库名大小写必须与 GitHub 实际仓库一致，否则 404
            let url = v["settings"]["updateUrl"].as_str().unwrap();
            assert!(url.contains("/repos/mrtransition/DeskPet/"), "{}", url);
            // 实验性工具默认拒绝出站
            assert_eq!(v["settings"]["toolSettings"]["auth"]["get_weather"], "deny");
            assert_eq!(v["settings"]["toolSettings"]["auth"]["web_search"], "deny");
            // 健康提醒与剪贴板感知默认关闭
            assert_eq!(v["settings"]["health"]["enabled"], false);
            assert_eq!(v["settings"]["clipboardWatch"], false);
        }

        // 费用估算与出站审计 UI 已移出用户界面：对应命令不得再注册（否则等于保留隐藏入口）
        #[test]
        fn removed_commands_are_not_registered() {
            let src = include_str!("main.rs");
            for cmd in ["usage_snapshot", "usage_reset", "outbound_log", "outbound_clear"] {
                assert!(
                    !src.contains(&format!("fn {}(", cmd)),
                    "{} 应已移除", cmd
                );
            }
        }

        #[test]
        fn version_compare_for_update() {
            assert!(version_tuple("v2.0.0") > version_tuple("1.9.9"));
            assert!(version_tuple("2.0.0-beta") > version_tuple("1.9.9"));
            assert_eq!(version_tuple("0.2.8"), (0, 2, 8));
            assert_eq!(version_tuple("bad"), (0, 0, 0));
            assert!(version_tuple("2.0") > version_tuple("1.99.99"));
        }

        // FR-TOOL-001/004：工具调用消息转换（OpenAI / Anthropic / Gemini）
        #[test]
        fn tool_call_payloads_per_protocol() {
            let calls = vec![ToolCall { id: "c1".into(), name: "read_clipboard".into(), args: r#"{"max_chars":10}"#.into() }];
            let o = tool_calls_payload("openai", &calls);
            assert_eq!(o[0]["function"]["name"], "read_clipboard");
            assert_eq!(o[0]["id"], "c1");
            let a = tool_calls_payload("anthropic", &calls);
            assert_eq!(a[0]["type"], "tool_use");
            assert_eq!(a[0]["input"]["max_chars"], 10);
            let g = tool_calls_payload("gemini", &calls);
            assert_eq!(g[0]["functionCall"]["name"], "read_clipboard");

            let tool_msg = ChatMsg {
                role: "tool".into(),
                content: r#"{"ok":true}"#.into(),
                tool_calls: None,
                tool_call_id: Some("c1".into()),
                name: Some("read_clipboard".into()),
            };
            let ab = anthropic_block(&tool_msg);
            assert_eq!(ab[0]["type"], "tool_result");
            assert_eq!(ab[0]["tool_use_id"], "c1");
            let gp = gemini_parts(&tool_msg);
            assert_eq!(gp[0]["functionResponse"]["name"], "read_clipboard");
            // OpenAI 协议下 tool 消息必须带 tool_call_id
            let om = openai_messages(std::slice::from_ref(&tool_msg));
            assert_eq!(om[0]["role"], "tool");
            assert_eq!(om[0]["tool_call_id"], "c1");
        }


        // 端到端：真实生成的皮肤包样例（assets/skin-packs）必须能被解析
        #[test]
        fn repo_sample_skin_pack_parses() {
            let path = std::path::Path::new("../assets/skin-packs/round-cat.deskpet-skin.zip");
            if !path.exists() {
                return; // 样例未随仓库分发时跳过
            }
            let raw = std::fs::read(path).unwrap();
            let pack = read_skin_zip(&raw).unwrap();
            assert_eq!(pack["name"], "圆头小猫");
            for st in SKIN_CORE_STATES {
                assert!(
                    pack["states"][st].as_str().map(|f| !f.is_empty()).unwrap_or(false),
                    "状态 {} 缺失",
                    st
                );
            }
            assert_eq!(pack["files"].as_object().unwrap().len(), 8);
        }

        // 契约允许 spritesheet 为 WebP（社区宠物包默认如此）：整幅按单帧播放，仍需通过尺寸校验
        #[test]
        fn codex_webp_pet_summary_is_playable() {
            let path = std::path::Path::new("../assets/skin-packs/codex-round-cat-pack.zip");
            if !path.exists() {
                return;
            }
            let pack = read_codex_zip(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(pack["spritesheetPath"], "spritesheet.webp");
            let rows = pack["rows"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            assert!(pack["files"]["spritesheet.webp"].as_str().unwrap().starts_with("data:image/webp;base64,"));
            assert_eq!(pack["states"]["idle"], "idle");
            // 日常状态齐全（缺行的状态仍由前端回退到 idle 行）
            for st in SKIN_CORE_STATES {
                assert!(pack["states"][st].as_str().is_some(), "状态 {} 未映射", st);
            }
        }

        // 端到端：仓库内的 Codex 契约样例（assets/skin-packs/codex-round-cat）必须可导入并导出
        #[test]
        fn repo_sample_codex_pet_parses_and_exports() {
            let path = std::path::Path::new("../assets/skin-packs/codex-round-cat-pack.zip");
            if !path.exists() {
                return;
            }
            let pack = read_codex_zip(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(pack["name"], "Codex 圆头小猫");
            assert_eq!(pack["id"], "codex-round-cat");
            let rows = pack["rows"].as_array().unwrap();
            if pack["spritesheetPath"] == "spritesheet.webp" {
                // 仓库样例已换成 WebP（与社区 Codex 宠物一致）：整幅按单帧播放
                assert_eq!(rows.len(), 1);
                assert!(pack["files"]["spritesheet.webp"].as_str().unwrap().starts_with("data:image/webp;base64,"));
                assert_eq!(pack["states"]["work"], "idle");
                return;
            }
            assert_eq!(rows.len(), 9);
            let frames: u32 = rows.iter().map(|r| r["frames"].as_u64().unwrap() as u32).sum();
            assert_eq!(frames, 6 + 8 + 8 + 4 + 5 + 8 + 6 + 6 + 6);
            assert_eq!(pack["states"]["work"], "running");
            let (_, manifest, png) = codex_export_pack(&pack).unwrap();
            let m: Value = serde_json::from_str(&manifest).unwrap();
            assert_eq!(m["id"], "codex-round-cat");
            let img = png_decode(&png).unwrap();
            assert_eq!((img.width, img.height), (1536, 1872));
            // 第 0 行第 0 帧的图案是「身体圆」，中心位于格内 y≈168 附近
            assert_eq!(img.pixel(96, 168)[3], 255);
        }

        // 皮肤维护工具：维护后的皮肤包导出后必须仍能被导入器解析
        #[test]
        fn skin_pack_export_roundtrip() {
            let path = std::path::Path::new("../assets/skin-packs/round-cat.deskpet-skin.zip");
            if !path.exists() {
                return;
            }
            let raw = std::fs::read(path).unwrap();
            let pack = read_skin_zip(&raw).unwrap();
            let zipped = skin_zip_bytes(&pack).unwrap();
            let again = read_skin_zip(&zipped).unwrap();
            assert_eq!(again["name"], "圆头小猫");
            for st in SKIN_CORE_STATES {
                assert!(again["states"][st].as_str().is_some(), "状态 {} 丢失", st);
            }
            assert_eq!(again["files"].as_object().unwrap().len(), 8);
        }

        #[test]
        fn skin_zip_rejects_empty_states() {
            let pack = json!({
                "name": "空包",
                "files": {"a.png": "data:image/png;base64,AA=="},
                "states": {"idle": "missing.png"}
            });
            assert!(skin_zip_bytes(&pack).unwrap_err().contains("状态"));
        }

        // 皮肤管理：单张图片与 Codex 宠物导入入口必须保持屏蔽（UI 无入口 + 渲染层不注册导入处理）
        #[test]
        fn skin_management_hides_image_and_codex_import() {
            let html = include_str!("../../src/settings.html");
            for gone in ["id=\"skinPick\"", "id=\"codexPetPick\"", "id=\"codexExportBtn\"",
                         "id=\"codexPetFile\"", "id=\"skinFile\""] {
                assert!(!html.contains(gone), "已屏蔽的导入入口仍在页面中：{gone}");
            }
            // 保留的导入入口：九态单图与皮肤包
            for kept in ["id=\"skinSheetPick\"", "id=\"skinPackPick\""] {
                assert!(html.contains(kept), "保留的导入入口丢失：{kept}");
            }
            // 当前契约：图片导入统一 3×3 九宫格（9 个动作，第 9 格为 walk 走路图）
            assert!(html.contains("NINE_STATE_SHEET"), "九态单图切割常量缺失");
            assert!(html.contains("cols: 3") && html.contains("rows: 3"), "九态单图不再是 3×3");
            assert!(html.contains("'error', 'talk', 'walk'"), "第 9 格 walk 缺失");
            assert!(!html.contains("4×2") && !html.contains("EIGHT_STATE_SHEET"), "仍残留旧的 4×2 八态切割");
            // 兜底：旧渲染层若仍投递文件，不得再调用主进程解包
            assert!(!html.contains("invoke('codex_pet_import'"), "Codex 导入调用未移除");
            assert!(!html.contains("type: 'image', name: f.name"), "单张图片导入写入皮肤库的流程未移除");
            assert!(html.contains("$id('skinFile')?.addEventListener('change'"), "单图兜底提示缺失");
        }

        // P-06：默认人格带动画与记忆标签，供前端联动；旧数据由 fill_defaults 补齐
        #[test]
        fn default_persona_has_animation_and_memory_tags() {
            let st = default_state();
            let ps = &st["personas"][0];
            assert_eq!(ps["animation"]["enter"], "happy");
            assert!(ps["memoryTags"].as_array().unwrap().contains(&json!("生活")));
        }

        // P-07：情境时段划分与文案必须覆盖全天，且默认关闭
        #[test]
        fn context_helpers_cover_the_day() {
            assert_eq!(local_hhmm(0), "00:00");
            assert_eq!(local_hhmm(9 * 60 + 5), "09:05");
            assert_eq!(context_period(7 * 60), "morning");
            assert_eq!(context_period(12 * 60), "noon");
            assert_eq!(context_period(16 * 60), "afternoon");
            assert_eq!(context_period(20 * 60), "evening");
            assert_eq!(context_period(2 * 60), "late");
            for p in ["morning", "forenoon", "noon", "afternoon", "evening", "late"] {
                assert!(!context_line(p, false).is_empty());
                assert!(!context_line(p, true).is_empty());
            }
            // 暖科技文案集中在配置层：中英两套都可配置，缺省回退中文。
            let ds = default_state();
            assert!(ds["warm"]["phrases"]["error"].is_string());
            assert!(ds["warm"]["phrasesEn"]["error"].is_string());
            assert_eq!(warm_phrase(&ds, "error", "x"), ds["warm"]["phrases"]["error"].as_str().unwrap());
            let mut ens = ds.clone();
            ens["settings"]["lang"] = json!("en");
            assert_eq!(warm_phrase(&ens, "error", "x"), ds["warm"]["phrasesEn"]["error"].as_str().unwrap());
            assert_eq!(default_state()["settings"]["context"]["enabled"], false);
        }

        // P-08：授权历史只保留最近 50 条，并记录动作与来源
        #[test]
        fn tool_grant_history_is_capped_and_structured() {
            let mut st = default_state();
            for _ in 0..60 {
                push_tool_grant(&mut st, "open_url", "allow", "settings");
            }
            let grants = st["settings"]["toolSettings"]["grants"].as_array().unwrap();
            assert_eq!(grants.len(), 50);
            assert_eq!(grants[0]["tool"], "open_url");
            assert_eq!(grants[0]["action"], "allow");
            assert_eq!(grants[0]["via"], "settings");
        }

        // FR-DAT-005：备份文件名必须是固定前缀的 basename，拒绝路径穿越与外部文件
        #[test]
        fn backup_names_reject_traversal_and_foreign_files() {
            assert_eq!(
                valid_backup_name("deskpet-backup-20260101120000-1.json").as_deref(),
                Some("deskpet-backup-20260101120000-1.json")
            );
            for bad in [
                "../deskpet-backup-1.json",
                "C:\\temp\\deskpet-backup-1.json",
                "deskpet-backup-1.txt",
                "index.json",
                "deskpet-backup-../1.json",
                "",
            ] {
                assert!(valid_backup_name(bad).is_none(), "应拒绝：{bad}");
            }
        }

        // FR-DAT-005：恢复前必须校验 schema 与关键数组字段，缺字段一律拒绝
        #[test]
        fn backup_payload_requires_schema_and_state_arrays() {
            let good = json!({"schema": 1, "state": default_state()});
            assert!(parse_backup_state(&good.to_string()).is_ok());
            assert!(parse_backup_state(&json!({"schema": 2, "state": default_state()}).to_string()).is_err());
            assert!(parse_backup_state(&json!({"schema": 1, "state": {"settings": {}}}).to_string()).is_err());
            let mut bad = default_state();
            bad["sessions"] = json!({});
            assert!(parse_backup_state(&json!({"schema": 1, "state": bad}).to_string()).is_err());
        }

        // 「配好了却还是演示模式」回归：前端解析供应商的规则必须仍然存在，且与后端口径一致
        #[test]
        fn provider_selection_falls_back_to_real_default() {
            let js = include_str!("../../src/shared.js");
            // 失效判定：会话/全局绑定仍是 mock，而用户已把真实供应商设为默认
            assert!(js.contains("function providerBindingExpired(pv)"), "缺少绑定失效判定");
            assert!(
                js.contains("if (!isMockProv(pv)) return false;")
                    && js.contains("if (S.settings.mockPinned) return false;")
                    && js.contains("return !!dft && !isMockProv(dft);"),
                "失效判定被改动：需保留「真实供应商有效 / 显式钉住演示模式有效 / 默认已换真实则失效」"
            );
            assert!(
                js.contains("function pickProv()") && js.contains("function activeProv() { return pickProv(); }"),
                "气泡页必须通过 pickProv 解析当前供应商"
            );
            // 原始缺陷：activeProv 只认会话绑定、不回退，导致会话钉在 p-demo 时永远走演示模式
            assert!(
                !js.contains("function activeProv() { const s = curSession(); const id = (s && s.providerId) || S.settings.lastProviderId; return getProv(id) || defProvObj(); }"),
                "activeProv 又退回「只认会话绑定」的旧实现"
            );
            // 选择供应商必须立即落盘，否则防抖窗口内关窗会丢失选择
            assert!(js.contains("S.settings.mockPinned = isMockProv(p);"), "缺少显式演示模式标记");
            assert!(js.contains("await saveStateNow();"), "切换供应商必须立即写盘");
            assert!(default_state()["settings"].get("mockPinned").is_some(), "默认状态缺少 mockPinned");

            // 后端：会话里存的是 mock 时，mock 分支仍是内置回复（行为不变，只是前端不再错误落到这里）
            let st = default_state();
            let demo = st["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["type"] == json!("mock"))
                .expect("默认状态应含演示供应商");
            assert_eq!(demo["id"], json!("p-demo"));
            assert_eq!(st["personas"][0]["providerId"], json!("p-demo"));
            assert_eq!(st["settings"]["mockPinned"], json!(false), "演示模式默认未显式钉住");
        }

        // 「演示模式对话却提示认证失败（401）」回归：
        // 默认状态预置了 DeepSeek / OpenAI / Ollama（有 BaseURL、没 Key）。旧逻辑只按
        // BaseURL 就自动切走，导致演示模式的第一句话被发到未配置 Key 的云端供应商。
        #[test]
        fn demo_mode_never_auto_switches_to_keyless_provider() {
            let js = include_str!("../../src/shared.js");
            assert!(js.contains("async function firstCallableProv()"), "缺少可自动切换供应商的判定");
            assert!(js.contains("async function provCallable(p)"), "缺少「供应商能否发请求」的判定");
            assert!(
                js.contains("await invoke('key_has', { id: p.id })"),
                "自动切换前必须确认该供应商确实配置了 Key"
            );
            assert!(
                js.contains("isLocalBaseUrl(p.baseUrl)")
                    && js.contains("isPlaceholderText(p.baseUrl)")
                    && js.contains("isPlaceholderText(p.model)"),
                "本地端点与中文占位模板不得参与自动切换"
            );
            let html = include_str!("../../src/bubble.html");
            assert!(
                html.contains("if (isMockProv(prov) && !S.settings.mockPinned)"),
                "显式选择演示模式（mockPinned）后不得自动切走"
            );
            assert!(
                html.contains("isMockProv(dft) && !(await provCallable(prov))"),
                "旧版本钉在无 Key 供应商上的会话必须先回到演示默认"
            );
            assert!(
                !html.contains("S.providers.find(p => p.type !== 'mock' && p.baseUrl)"),
                "「只要有 BaseURL 就切」的旧实现会让演示模式撞 401"
            );
            // 默认状态确实存在「有 BaseURL、没 Key」的模板供应商：这正是旧逻辑的触发条件
            let st = default_state();
            let keyless = st["providers"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|p| {
                    p["type"] != json!("mock")
                        && !p["baseUrl"].as_str().unwrap_or("").is_empty()
                        && p["apiKey"].as_str().unwrap_or("").is_empty()
                })
                .count();
            assert!(keyless > 0, "默认状态应保留可配置的真实供应商模板");
        }

        // FR-DAT-005：默认数据必须带当前数据模式号
        #[test]
        fn default_state_carries_data_schema() {
            assert_eq!(default_state()["schema"], json!(DATA_SCHEMA));
        }

        // FR-DAT-005：无 schema 的旧数据按 v1 处理并逐版本迁到当前模式，用户已有值不丢
        #[test]
        fn legacy_state_without_schema_migrates_to_current() {
            let mut old = json!({"v": 1, "sessions": [{"id": "s1", "title": "旧会话"}],
                                 "settings": {"lang": "en"}});
            let steps = migrate_state(&mut old).expect("v1 数据应可迁移");
            assert_eq!(steps, vec![DATA_SCHEMA]);
            assert_eq!(old["schema"], json!(DATA_SCHEMA));
            assert_eq!(old["settings"]["lang"], json!("en"));
            assert_eq!(old["sessions"][0]["title"], json!("旧会话"));
            // 已是最新模式的再迁移一次应为空步骤（幂等）
            assert!(migrate_state(&mut old).unwrap().is_empty());
        }

        // FR-DAT-005：缺失 settings 的旧数据在迁移时按默认结构补齐
        #[test]
        fn migration_fills_missing_settings_group() {
            let mut st = json!({"v": 1});
            assert_eq!(migrate_state(&mut st).unwrap(), vec![DATA_SCHEMA]);
            assert!(st["settings"].is_object());
            assert_eq!(st["settings"]["lang"], json!("zh"));
        }

        // FR-DAT-005：形状不符与「更新版本的数据」都必须中止迁移，不产出半成品
        #[test]
        fn migration_rejects_bad_shape_and_newer_schema() {
            let mut bad = json!({"schema": 1, "settings": "not-an-object"});
            assert!(migrate_state(&mut bad).is_err());
            assert_eq!(bad["schema"], json!(1), "中止时不得改写版本号");

            let mut newer = json!({"schema": DATA_SCHEMA + 3, "settings": {}});
            let e = migrate_state(&mut newer).unwrap_err();
            assert!(e.contains("高于当前程序支持"), "错误信息应说明版本过高：{e}");
            assert_eq!(newer["schema"], json!(DATA_SCHEMA + 3), "不得覆盖更新版本数据");
        }

        // FR-DAT-005：每个旧版本都必须有对应迁移步骤，否则加载时会静默停在旧版
        #[test]
        fn every_legacy_version_has_a_step() {
            for v in 1..DATA_SCHEMA {
                assert!(migration_for(v).is_some(), "缺少 v{v} → v{} 的迁移步骤", v + 1);
            }
            assert!(migration_for(DATA_SCHEMA).is_none());
        }

        // FR-DAT-005：前端回传的整份快照不得丢掉数据模式号
        #[test]
        fn saved_snapshot_keeps_data_schema() {
            let from_frontend = json!({"v": 1, "settings": {"lang": "en"}});
            let st = with_data_schema(from_frontend);
            assert_eq!(st["schema"], json!(DATA_SCHEMA));
            assert_eq!(st["settings"]["lang"], json!("en"));
        }

        // FR-DAT-005：备份外层 schema 沿用 BACKUP_SCHEMA，恢复时会迁移到当前数据模式
        #[test]
        fn old_backup_is_migrated_on_restore() {
            let mut st = parse_backup_state(&json!({"schema": BACKUP_SCHEMA, "state": default_state()}).to_string())
                .expect("合法备份");
            st.as_object_mut().unwrap().remove("schema");
            assert_eq!(migrate_state(&mut st).unwrap(), vec![DATA_SCHEMA]);
            assert_eq!(st["schema"], json!(DATA_SCHEMA));
        }

        // FR-DAT-005：真实文件走一遍启动加载 —— 旧数据被迁移、原始数据另存、写回后二次加载幂等
        #[test]
        fn load_migrates_legacy_file_and_keeps_original_copy() {
            let dir = std::env::temp_dir().join(format!("deskpet-data-migrate-{}", rand_suffix()));
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("data.json");
            let legacy = json!({"v": 1, "sessions": [{"id": "s1", "title": "旧会话"}],
                                "settings": {"lang": "en"}});
            std::fs::write(&path, serde_json::to_string(&legacy).unwrap()).unwrap();

            let loaded = load_or_default_with_report(&path);
            assert_eq!(loaded.migrated_from, Some(1));
            assert_eq!(loaded.state["schema"], json!(DATA_SCHEMA));
            assert_eq!(loaded.state["sessions"][0]["title"], json!("旧会话"));

            // 原始数据另存为 data.json.pre-v1-<ts>，不得覆盖主文件
            let copies: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("data.json.pre-v1-"))
                .collect();
            assert_eq!(copies.len(), 1, "迁移前原始数据应另存一份");
            let kept: Value = serde_json::from_str(&std::fs::read_to_string(copies[0].path()).unwrap()).unwrap();
            assert!(kept["schema"].is_null(), "另存的是迁移前的原样数据");

            // 新结构写回后再次加载：不再迁移，且不产生新的原始副本
            let ctx = AppCtx {
                data_path: path.clone(),
                state: Mutex::new(loaded.state),
                stop: AtomicBool::new(false),
                chat_seq: std::sync::atomic::AtomicU64::new(0),
                chat_cancelled: AtomicBool::new(false),
                bubble_anchor_below: Mutex::new(false),
                fg_before: Mutex::new(0),
                pet_visible: Mutex::new(true),
                pending: Mutex::new(vec![]),
                dnd_queue: Mutex::new(vec![]),
                file_lock: Mutex::new(()),
                tool_wait: Mutex::new(std::collections::HashMap::new()),
                clipboard_last: Mutex::new(String::new()),
                dismissed_hints: Mutex::new(std::collections::HashSet::new()),
                skin_assets: Mutex::new(std::collections::HashMap::new()),
                http: reqwest::Client::new(),
            };
            persist_state(&ctx);
            let again = load_or_default_with_report(&path);
            assert_eq!(again.migrated_from, None);
            assert_eq!(again.state["sessions"][0]["title"], json!("旧会话"));
            let _ = std::fs::remove_dir_all(&dir);
        }

        // FR-DAT-005：迁移失败时保留原始现场并回退为默认数据，不让应用起不来
        #[test]
        fn load_falls_back_to_default_when_migration_fails() {
            let dir = std::env::temp_dir().join(format!("deskpet-data-migrate-bad-{}", rand_suffix()));
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("data.json");
            std::fs::write(&path, json!({"schema": 1, "settings": [], "personas": [], "sessions": [],
                                         "memories": [], "reminders": []}).to_string()).unwrap();
            let loaded = load_or_default_with_report(&path);
            assert_eq!(loaded.migrated_from, None);
            assert!(loaded.note.contains("迁移失败"), "应记录失败原因：{}", loaded.note);
            assert_eq!(loaded.state["schema"], json!(DATA_SCHEMA));
            assert_eq!(loaded.state["sessions"].as_array().unwrap().len(), 0);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn state_counts_matches_default_state() {
            let c = state_counts(&default_state());
            assert_eq!(c["sessions"], 0);
            assert_eq!(c["messages"], 0);
            assert_eq!(c["memories"], 0);
            assert!(c["providers"].as_u64().unwrap() >= 4);
        }

        #[test]
        fn tool_acc_merges_openai_stream_deltas() {
            let mut acc = ToolAcc::default();
            acc.push_openai(&json!([{"index":0,"id":"call_1","function":{"name":"get_","arguments":"{\"ci"}}]));
            acc.push_openai(&json!([{"index":0,"function":{"name":"weather","arguments":"ty\":\"杭州\"}"}}]));
            let calls = acc.into_calls();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].name, "get_weather");
            assert_eq!(tool_call_args(&calls[0])["city"], "杭州");
        }
}