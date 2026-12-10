//! The tools the model may call. Most only read (what the snapshot holds, what the window's thread
//! looks up for them, what the character remembers); `memory_remember` writes the account's working
//! folder, and the six drawing tools make, change and delete drawings on the chart, which the
//! window's thread does for them because it owns the drawings. A drawing is a mark on the chart: there
//! is no tool that places, changes or cancels an order.
//! Everything a tool returns, errors included, passes the filter before it leaves.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwap;
use kunlun_client::EventWaker;
use serde::Serialize;
use serde_json::{json, Value};

use super::memory::{append_to_user_md, JsonlMemory, MemoryStore};
use super::redact::Redactor;
use super::snapshot::{MarketToolView, SnapshotHub};

/// How long the window's thread has to answer a lookup.
pub const UI_TIMEOUT: Duration = Duration::from_secs(15);
/// The least time between two faces made on request, in microseconds.
pub const EXPRESS_GAP_US: u64 = 30_000_000;
/// The most hits `search_instruments` returns.
pub const SEARCH_MAX: usize = 10;
/// The faces `express` takes.
pub const CLIPS: [&str; 4] = ["happy", "sad", "surprised", "thinking"];

/// What a tool is called and takes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolDef {
    /// The name
    pub name: &'static str,
    /// What it does, for the model
    pub description: &'static str,
    /// The arguments as a JSON schema
    pub schema: Value,
}

/// Why a tool did not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    /// No tool of that name
    Unknown(String),
    /// The arguments do not fit
    BadArguments(String),
    /// The tool could not get what it needs
    Failed(String),
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::Unknown(n) => write!(f, "没有这个工具：{n}"),
            ToolError::BadArguments(m) => write!(f, "参数不对：{m}"),
            ToolError::Failed(m) => f.write_str(m),
        }
    }
}

/// A set of tools.
pub trait ToolSet: Send + Sync {
    /// The tools.
    fn definitions(&self) -> Vec<ToolDef>;
    /// Calls the tool `name` with `args`; what comes back has passed the filter.
    fn call(&self, name: &str, args: &Value) -> Result<Value, ToolError>;
}

/// A symbol of the instrument master.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstrumentHit {
    /// Six-digit code
    pub symbol: String,
    /// Short name
    pub name: String,
}

/// The tools that make, change and delete drawings, and the ones that read them.
pub const DRAWING_TOOLS: [&str; 6] = [
    "list_chart_objects",
    "get_chart_object",
    "create_chart_object",
    "update_chart_object",
    "delete_chart_object",
    "chart_objects_batch",
];

/// What the tools ask of the window's thread, which owns the models.
pub enum ToolRequest {
    /// The instruments for a keyword
    Search {
        /// Code or name
        keyword: String,
        /// Where the answer goes
        reply: SyncSender<Vec<InstrumentHit>>,
    },
    /// The market of a symbol that is not on the attention list
    Bars {
        /// Six-digit code
        symbol: String,
        /// Where the answer goes
        reply: SyncSender<Result<MarketToolView, String>>,
    },
    /// A drawing tool, to be carried out on the drawings as hers
    Drawings {
        /// The tool called, one of [`DRAWING_TOOLS`]
        tool: String,
        /// The arguments as the model gave them
        args: Value,
        /// Where the answer goes
        reply: SyncSender<Result<Value, ToolError>>,
    },
}

/// What a tool says when the window's thread does not answer a drawing tool: the drawing may or may
/// not have been made, so the wait running out is not told as a plain time-out.
const NO_ANSWER: &str = "窗口没有回应";

/// The way from a tool to the window's thread.
#[derive(Clone)]
pub struct UiBridge {
    tx: Sender<ToolRequest>,
    wake: EventWaker,
    timeout: Duration,
}

impl UiBridge {
    /// A bridge that sends requests to `tx` and wakes the window after each.
    pub fn new(tx: Sender<ToolRequest>, wake: EventWaker, timeout: Duration) -> Self {
        UiBridge { tx, wake, timeout }
    }

    /// A bridge and the end the window's thread takes requests from.
    pub fn channel(wake: EventWaker) -> (UiBridge, Receiver<ToolRequest>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (UiBridge::new(tx, wake, UI_TIMEOUT), rx)
    }

    fn ask<T>(&self, make: impl FnOnce(SyncSender<T>) -> ToolRequest) -> Result<T, String> {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        self.tx.send(make(reply)).map_err(|_| "窗口没有回应".to_string())?;
        (self.wake)();
        match rx.recv_timeout(self.timeout) {
            Ok(v) => Ok(v),
            Err(RecvTimeoutError::Timeout) => Err("读取逾时".to_string()),
            Err(RecvTimeoutError::Disconnected) => Err("窗口没有回应".to_string()),
        }
    }

    /// The instruments for `keyword`.
    pub fn search(&self, keyword: &str) -> Result<Vec<InstrumentHit>, String> {
        self.ask(|reply| ToolRequest::Search {
            keyword: keyword.to_string(),
            reply,
        })
    }

    /// What the drawing tool `tool` makes of `args` on the window's thread.
    pub fn drawings(&self, tool: &str, args: &Value) -> Result<Value, ToolError> {
        self.ask(|reply| ToolRequest::Drawings {
            tool: tool.to_string(),
            args: args.clone(),
            reply,
        })
        .map_err(|_| ToolError::Failed(NO_ANSWER.to_string()))?
    }

    /// The market of `symbol`.
    pub fn bars(&self, symbol: &str) -> Result<MarketToolView, String> {
        self.ask(|reply| ToolRequest::Bars {
            symbol: symbol.to_string(),
            reply,
        })?
    }
}

/// Where the character writes what she remembers.
pub struct MemoryCtx {
    /// The notes
    pub memory: JsonlMemory,
    /// The player's file she adds to
    pub user_md: PathBuf,
}

/// The tools of the character.
pub struct KunlunTools {
    hub: SnapshotHub,
    ui: UiBridge,
    redactor: Arc<ArcSwap<Redactor>>,
    memory: Mutex<Option<MemoryCtx>>,
    express: Sender<String>,
    last_express_us: Mutex<Option<u64>>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ToolError::BadArguments(format!("缺少 {key}")))
}

fn arg_symbol(args: &Value) -> Result<String, ToolError> {
    let s = arg_str(args, "symbol")?;
    if s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()) {
        Ok(s.to_string())
    } else {
        Err(ToolError::BadArguments("symbol 要是六位数字代码".to_string()))
    }
}

fn arg_count(args: &Value, key: &str, default: usize, max: usize) -> usize {
    args.get(key)
        .and_then(Value::as_u64)
        .map_or(default, |n| (n as usize).clamp(1, max))
}

fn schema(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required})
}

impl KunlunTools {
    /// The tools reading `hub`, asking `ui`, filtering through `redactor`, sending faces to
    /// `express`; `clock` gives the time in microseconds.
    pub fn new(
        hub: SnapshotHub,
        ui: UiBridge,
        redactor: Arc<ArcSwap<Redactor>>,
        express: Sender<String>,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self {
        KunlunTools {
            hub,
            ui,
            redactor,
            memory: Mutex::new(None),
            express,
            last_express_us: Mutex::new(None),
            clock,
        }
    }

    /// Points the memory tools at an account's working folder, or at nothing.
    pub fn bind_memory(&self, ctx: Option<MemoryCtx>) {
        if let Ok(mut m) = self.memory.lock() {
            *m = ctx;
        }
    }

    fn market_of(&self, symbol: &str) -> Result<MarketToolView, ToolError> {
        let snap = self.hub.load();
        if let Some(m) = snap.market.get(symbol) {
            return Ok(m.clone());
        }
        self.ui.bars(symbol).map_err(ToolError::Failed)
    }

    fn run(&self, name: &str, args: &Value) -> Result<Value, ToolError> {
        let snap = self.hub.load();
        match name {
            "search_instruments" => {
                let keyword = arg_str(args, "keyword")?;
                let mut hits = self.ui.search(keyword).map_err(ToolError::Failed)?;
                hits.truncate(SEARCH_MAX);
                Ok(json!(hits))
            }
            "get_market" => {
                let symbol = arg_symbol(args)?;
                let n = arg_count(args, "bars", 12, super::snapshot::BARS_MAX);
                let mut m = self.market_of(&symbol)?;
                let keep = m.bars.len().saturating_sub(n);
                m.bars.drain(..keep);
                m.vp = Default::default();
                Ok(json!(m))
            }
            "get_volume_profile" => {
                let symbol = arg_symbol(args)?;
                let m = self.market_of(&symbol)?;
                Ok(json!({"symbol": m.symbol, "name": m.name, "last": m.last, "vp": m.vp}))
            }
            "get_signals" => Ok(json!({"signals": snap.signals})),
            "get_account" => Ok(json!(snap.account)),
            "get_recent_activity" => {
                let symbol = arg_symbol(args)?;
                let items: Vec<_> = snap.activity.iter().filter(|a| a.order.symbol == symbol).collect();
                Ok(json!({"symbol": symbol, "minutes": super::snapshot::ACTIVITY_MINUTES, "orders": items}))
            }
            "get_state" => Ok(json!(snap.state)),
            "get_journal" => {
                let n = arg_count(args, "n", 20, 50);
                let from = snap.journal.len().saturating_sub(n);
                Ok(json!(&snap.journal[from..]))
            }
            "memory_remember" => {
                let text = arg_str(args, "text")?;
                let tags: Vec<String> = args
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                let user = args.get("scope").and_then(Value::as_str) == Some("user");
                let now = (self.clock)();
                let mut guard = self
                    .memory
                    .lock()
                    .map_err(|_| ToolError::Failed("记忆暂时不可用".into()))?;
                let Some(ctx) = guard.as_mut() else {
                    return Err(ToolError::Failed("还没有打开账户的工作文件夹".to_string()));
                };
                if user {
                    let old = std::fs::read_to_string(&ctx.user_md).unwrap_or_default();
                    kunlun_trading_app::model::cache_file::write_replacing(
                        &ctx.user_md,
                        &append_to_user_md(&old, text),
                    )
                    .map_err(|e| ToolError::Failed(e.to_string()))?;
                } else {
                    ctx.memory
                        .remember(text, &tags, now)
                        .map_err(|e| ToolError::Failed(e.to_string()))?;
                }
                Ok(json!({"ok": true}))
            }
            "memory_search" => {
                let query = arg_str(args, "query")?;
                let limit = arg_count(args, "limit", 5, 20);
                let guard = self
                    .memory
                    .lock()
                    .map_err(|_| ToolError::Failed("记忆暂时不可用".into()))?;
                let hits = guard
                    .as_ref()
                    .map(|c| c.memory.search(query, limit, (self.clock)()))
                    .unwrap_or_default();
                Ok(json!(hits
                    .iter()
                    .map(|h| json!({"ts": h.ts, "text": h.text, "tags": h.tags, "score": (h.score * 1000.0).round() / 1000.0}))
                    .collect::<Vec<_>>()))
            }
            "express" => {
                let clip = arg_str(args, "clip")?;
                if !CLIPS.contains(&clip) {
                    return Err(ToolError::BadArguments(
                        "clip 要是 happy、sad、surprised 或 thinking".to_string(),
                    ));
                }
                let now = (self.clock)();
                let mut last = self
                    .last_express_us
                    .lock()
                    .map_err(|_| ToolError::Failed("稍后再试".into()))?;
                if last.is_some_and(|t| now.saturating_sub(t) < EXPRESS_GAP_US) {
                    return Ok(json!({"ok": false, "note": "表情太频繁，稍后再试"}));
                }
                *last = Some(now);
                let _ = self.express.send(clip.to_string());
                Ok(json!({"ok": true}))
            }
            drawing if DRAWING_TOOLS.contains(&drawing) => self.ui.drawings(drawing, args),
            other => Err(ToolError::Unknown(other.to_string())),
        }
    }
}

/// The definitions of the drawing tools.
fn drawing_definitions() -> Vec<ToolDef> {
    let point = |what: &str| {
        json!({
            "type": "object",
            "description": what,
            "properties": {
                "time": {"type": "string", "description": "时间，2026-12-09 10:35 或 10:35"},
                "price": {"type": "string", "description": "价格，例如 1455.00"}
            },
            "required": ["time", "price"]
        })
    };
    let kinds = json!(["hline", "vline", "trend", "rect", "text", "arrow"]);
    let lines = json!(["solid", "dashed", "dotted"]);
    let ways = json!(["up", "down", "left", "right"]);
    let look = json!({
        "color": {"type": "string", "description": "颜色 #RRGGBB；不填就用我的颜色"},
        "width": {"type": "integer", "minimum": 1, "maximum": 5, "description": "线宽；arrow 是大小"},
        "line": {"type": "string", "enum": lines},
        "fill": {"type": "boolean", "description": "rect 是否填色"},
        "opacity": {"type": "integer", "minimum": 0, "maximum": 100, "description": "填色的不透明度"}
    });
    let mut create = json!({
        "symbol": {"type": "string", "description": "六位代码"},
        "kind": {"type": "string", "enum": kinds},
        "price": {"type": "string", "description": "hline 的价格"},
        "time": {"type": "string", "description": "vline 的时间"},
        "from": point("trend 与 rect 的起点"),
        "to": point("trend 与 rect 的终点"),
        "at": point("text 的位置，或 arrow 指着的点"),
        "text": {"type": "string", "description": "text 的文字，最多 200 字"},
        "dir": {"type": "string", "enum": ways, "description": "arrow 朝哪边；不填就是 up"},
        "name": {"type": "string", "description": "不填就自动取名"},
        "description": {"type": "string", "description": "说明，会写在图上"},
        "ray_left": {"type": "boolean", "description": "trend 向左延伸"},
        "ray_right": {"type": "boolean", "description": "trend 向右延伸"}
    });
    let mut update = json!({
        "id": {"type": "integer"},
        "price": {"type": "string", "description": "hline 的价格"},
        "time": {"type": "string", "description": "vline 的时间"},
        "from": {"type": "object", "description": "只写要改的 time 或 price"},
        "to": {"type": "object", "description": "只写要改的 time 或 price"},
        "at": {"type": "object", "description": "只写要改的 time 或 price"},
        "text": {"type": "string"},
        "dir": {"type": "string", "enum": ways, "description": "arrow 朝哪边"},
        "name": {"type": "string"},
        "description": {"type": "string"},
        "ray_left": {"type": "boolean"},
        "ray_right": {"type": "boolean"},
        "hidden": {"type": "boolean", "description": "true 就先不画在图上"}
    });
    for (target, extra) in [(&mut create, &look), (&mut update, &look)] {
        if let (Some(t), Some(e)) = (target.as_object_mut(), extra.as_object()) {
            t.extend(e.clone());
        }
    }
    vec![
        ToolDef {
            name: "list_chart_objects",
            description: "列出图表上的图形（水平线、垂直线、趋势线、矩形、文字、箭头），最多 100 个，新的在前。可以只看一档商品、只看你画的或玩家画的。",
            schema: schema(
                json!({
                    "symbol": {"type": "string", "description": "六位代码；不填就是全部商品"},
                    "origin": {"type": "string", "enum": ["player", "chan", "all"], "description": "player＝玩家画的，chan＝你画的；默认 all"},
                    "kind": {"type": "string", "enum": kinds}
                }),
                &[],
            ),
        },
        ToolDef {
            name: "get_chart_object",
            description: "读取一个图形的全部属性。",
            schema: schema(json!({"id": {"type": "integer"}}), &["id"]),
        },
        ToolDef {
            name: "create_chart_object",
            description: "在一档商品的图表上画一个图形。hline 要 price；vline 要 time；trend 与 rect 要 from 和 to；text 要 at 和 text；arrow 要 at，可以加 dir。时间写 2026-12-09 10:35（上海时间，K 棒的结束时间），只写 10:35 就是图表上最新的那个交易日。价格写成 1455.00 这样的字符串。只是标记，不会下单。",
            schema: schema(create, &["symbol", "kind"]),
        },
        ToolDef {
            name: "update_chart_object",
            description: "修改一个图形：只写要改的字段。时间与价格的写法同 create_chart_object。玩家锁定的图形不能改。",
            schema: schema(update, &["id"]),
        },
        ToolDef {
            name: "delete_chart_object",
            description: "删除一个图形。玩家锁定的图形不能删；删掉的玩家可以复原。",
            schema: schema(json!({"id": {"type": "integer"}}), &["id"]),
        },
        ToolDef {
            name: "chart_objects_batch",
            description: "一次做多个图形操作（最多 20 个），依序执行，每个各自回报结果；一个失败不影响后面的。",
            schema: schema(
                json!({"ops": {
                    "type": "array",
                    "maxItems": 20,
                    "items": {
                        "type": "object",
                        "properties": {
                            "op": {"type": "string", "enum": ["create", "update", "delete"]},
                            "args": {"type": "object", "description": "与 create_chart_object、update_chart_object、delete_chart_object 的参数相同"}
                        },
                        "required": ["op", "args"]
                    }
                }}),
                &["ops"],
            ),
        },
    ]
}

impl ToolSet for KunlunTools {
    fn definitions(&self) -> Vec<ToolDef> {
        let symbol = json!({"symbol": {"type": "string", "description": "六位数字的 A 股代码"}});
        vec![
            ToolDef {
                name: "search_instruments",
                description: "用代码或名称查找商品，最多十笔。",
                schema: schema(
                    json!({"keyword": {"type": "string", "description": "代码或名称"}}),
                    &["keyword"],
                ),
            },
            ToolDef {
                name: "get_market",
                description: "一档商品的现价、涨跌、今日开高低、成交量和最近的 5 分 K 棒。",
                schema: schema(
                    json!({"symbol": symbol["symbol"], "bars": {"type": "integer", "minimum": 1, "maximum": 48, "description": "要几根 K 棒，预设 12"}}),
                    &["symbol"],
                ),
            },
            ToolDef {
                name: "get_volume_profile",
                description: "一档商品的成交量分布：各段的 POC、VAH、VAL，成长中的一段，以及最近三根的量能分级。",
                schema: schema(symbol.clone(), &["symbol"]),
            },
            ToolDef {
                name: "get_signals",
                description: "目前的信号。",
                schema: schema(json!({}), &[]),
            },
            ToolDef {
                name: "get_account",
                description: "持仓、挂单、净值、现金与今日损益。",
                schema: schema(json!({}), &[]),
            },
            ToolDef {
                name: "get_recent_activity",
                description: "一档商品最近 30 分钟的委托与成交，不分来源。",
                schema: schema(symbol, &["symbol"]),
            },
            ToolDef {
                name: "get_state",
                description: "昆仑酱自己的状态：信赖、自信、冷静、情绪与连胜连败。",
                schema: schema(json!({}), &[]),
            },
            ToolDef {
                name: "get_journal",
                description: "最近的消息与交易简报。",
                schema: schema(json!({"n": {"type": "integer", "minimum": 1, "maximum": 50}}), &[]),
            },
            ToolDef {
                name: "memory_remember",
                description: "记住一句简短的话；scope 为 user 时记在关于玩家的文件里。不要记账号、密码或密钥。",
                schema: schema(
                    json!({"text": {"type": "string"}, "tags": {"type": "array", "items": {"type": "string"}}, "scope": {"type": "string", "enum": ["memory", "user"]}}),
                    &["text"],
                ),
            },
            ToolDef {
                name: "memory_search",
                description: "回想以前记下的事。",
                schema: schema(
                    json!({"query": {"type": "string"}, "limit": {"type": "integer", "minimum": 1, "maximum": 20}}),
                    &["query"],
                ),
            },
            ToolDef {
                name: "express",
                description: "做一个表情，三十秒内最多一次。",
                schema: schema(json!({"clip": {"type": "string", "enum": CLIPS}}), &["clip"]),
            },
        ]
        .into_iter()
        .chain(drawing_definitions())
        .collect()
    }

    fn call(&self, name: &str, args: &Value) -> Result<Value, ToolError> {
        let redactor = self.redactor.load();
        match self.run(name, args) {
            Ok(mut value) => {
                let hits = redactor.scrub_json(&mut value);
                if hits > 0 {
                    tracing::warn!("chan.redact: where=tool name={name} hits={hits}");
                }
                Ok(value)
            }
            Err(e) => {
                let text = redactor.scrub(&e.to_string()).text;
                Err(match e {
                    ToolError::Unknown(_) => ToolError::Unknown(text),
                    ToolError::BadArguments(_) => ToolError::BadArguments(text),
                    ToolError::Failed(_) => ToolError::Failed(text),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::redact::SecretSet;
    use crate::brain::snapshot::*;

    fn tools_with(
        snapshot: ToolSnapshot,
        secrets: SecretSet,
    ) -> (KunlunTools, Receiver<String>, Receiver<ToolRequest>) {
        let hub = SnapshotHub::default();
        hub.publish(snapshot);
        let (ui, ui_rx) = UiBridge::channel(Arc::new(|| {}));
        let (ex_tx, ex_rx) = std::sync::mpsc::channel();
        let redactor = Arc::new(ArcSwap::from_pointee(Redactor::build(secrets)));
        let clock = Arc::new(|| 1_000_000_000u64);
        (KunlunTools::new(hub, ui, redactor, ex_tx, clock), ex_rx, ui_rx)
    }

    fn snapshot() -> ToolSnapshot {
        let mut market = std::collections::BTreeMap::new();
        market.insert(
            "600519".to_string(),
            MarketToolView {
                symbol: "600519".into(),
                last: Some("1,523.10".into()),
                bars: (0..20)
                    .map(|i| BarToolView {
                        end: format!("09:{:02}", 30 + i),
                        o: "1".into(),
                        h: "2".into(),
                        l: "1".into(),
                        c: "2".into(),
                        v: i as u64,
                        is_final: true,
                    })
                    .collect(),
                vp: VpToolView {
                    segments: vec![SegmentToolView {
                        poc: "1,520.00".into(),
                        vah: "1,530.00".into(),
                        val: "1,510.00".into(),
                        volume: 1000,
                    }],
                    developing: None,
                    tones: vec!["heavy".into()],
                },
                ..MarketToolView::default()
            },
        );
        ToolSnapshot {
            seq: 3,
            account: AccountToolView {
                equity: Some("10,000,000.00".into()),
                holdings: vec![HoldingToolView {
                    symbol: "600519".into(),
                    qty: 200,
                    ..HoldingToolView::default()
                }],
                ..AccountToolView::default()
            },
            state: StateToolView {
                trust: 50,
                confidence: 40,
                calm: 60,
                emotion: "idle_calm".into(),
                win_streak: 2,
                loss_streak: 0,
            },
            market,
            ..ToolSnapshot::default()
        }
    }

    #[test]
    fn tools_return_only_snapshot_fields_and_hide_fatigue() {
        let (tools, _ex, _ui) = tools_with(snapshot(), SecretSet::default());
        let state = tools.call("get_state", &json!({})).unwrap();
        assert_eq!(state["trust"], 50);
        assert!(!state.to_string().to_lowercase().contains("fatigue"));
        assert!(!state.to_string().contains("疲"));
        let account = tools.call("get_account", &json!({})).unwrap();
        assert_eq!(account["holdings"][0]["qty"], 200);
        let text = account.to_string().to_lowercase();
        for word in ["account_id", "password", "token", "address", "holder"] {
            assert!(!text.contains(word), "{word}");
        }
        // The market: the bars are cut to what was asked, the profile belongs to the other tool.
        let m = tools
            .call("get_market", &json!({"symbol": "600519", "bars": 5}))
            .unwrap();
        assert_eq!(m["bars"].as_array().unwrap().len(), 5);
        assert_eq!(m["bars"][4]["end"], "09:49");
        assert!(m["vp"]["segments"].as_array().unwrap().is_empty());
        let vp = tools.call("get_volume_profile", &json!({"symbol": "600519"})).unwrap();
        assert_eq!(vp["vp"]["segments"][0]["poc"], "1,520.00");
        // The rules that hold are what the snapshot lists.
        assert_eq!(tools.call("get_signals", &json!({})).unwrap()["signals"], json!([]));
        let mut with = snapshot();
        with.signals = vec!["R2 600519：收盘 1,523.10 站上 H₁ 1,520.00".to_string()];
        let (tools2, _ex, _ui) = tools_with(with, SecretSet::default());
        let signals = tools2.call("get_signals", &json!({})).unwrap();
        assert!(signals["signals"][0].as_str().unwrap().starts_with("R2 600519"));
        // Every tool is declared and only reads.
        let names: Vec<_> = tools.definitions().iter().map(|d| d.name).collect();
        assert_eq!(names.len(), 17);
        for forbidden in ["order", "place", "cancel", "send", "buy", "sell", "amend"] {
            assert!(
                !names.iter().any(|n| n.contains(forbidden)),
                "a tool named like {forbidden}"
            );
        }
        assert_eq!(
            tools.call("nope", &json!({})),
            Err(ToolError::Unknown("没有这个工具：nope".into()))
        );
        assert!(matches!(
            tools.call("get_market", &json!({"symbol": "abc"})),
            Err(ToolError::BadArguments(_))
        ));
    }

    #[test]
    fn a_symbol_off_the_attention_list_is_asked_of_the_window_and_search_is_capped_at_ten() {
        let (tools, _ex, ui_rx) = tools_with(snapshot(), SecretSet::default());
        let tools = Arc::new(tools);
        let t = tools.clone();
        let asker = std::thread::spawn(move || {
            (
                t.call("get_market", &json!({"symbol": "000001"})),
                t.call("search_instruments", &json!({"keyword": "平安"})),
            )
        });
        // The window's side: answer the two requests in the order they come.
        for _ in 0..2 {
            match ui_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                ToolRequest::Bars { symbol, reply } => {
                    assert_eq!(symbol, "000001");
                    reply
                        .send(Ok(MarketToolView {
                            symbol,
                            last: Some("11.80".into()),
                            ..MarketToolView::default()
                        }))
                        .unwrap();
                }
                ToolRequest::Search { keyword, reply } => {
                    assert_eq!(keyword, "平安");
                    let hits = (0..14)
                        .map(|i| InstrumentHit {
                            symbol: format!("00000{i:01}"),
                            name: format!("平安{i}"),
                        })
                        .collect();
                    reply.send(hits).unwrap();
                }
                ToolRequest::Drawings { .. } => unreachable!("no drawing tool is called here"),
            }
        }
        let (market, search) = asker.join().unwrap();
        assert_eq!(market.unwrap()["last"], "11.80");
        assert_eq!(search.unwrap().as_array().unwrap().len(), SEARCH_MAX);
        // No answer within the time: the tool says so.
        let hub = SnapshotHub::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let ui = UiBridge::new(tx, Arc::new(|| {}), Duration::from_millis(50));
        let (ex_tx, _ex_rx) = std::sync::mpsc::channel();
        let slow = KunlunTools::new(
            hub,
            ui,
            Arc::new(ArcSwap::from_pointee(Redactor::default())),
            ex_tx,
            Arc::new(|| 0),
        );
        assert_eq!(
            slow.call("get_market", &json!({"symbol": "000001"})),
            Err(ToolError::Failed("读取逾时".into()))
        );
    }

    #[test]
    fn results_and_errors_leave_through_the_filter() {
        let secrets = SecretSet {
            accounts: vec!["A0010000001".into()],
            gateway: vec!["gateway.example:8888".into()],
            ..SecretSet::default()
        };
        let mut snap = snapshot();
        snap.account.fx_note = Some("账号 A0010000001 另有其他仓位".into());
        let (tools, _ex, _ui) = tools_with(snap, secrets);
        let account = tools.call("get_account", &json!({})).unwrap();
        assert!(!account.to_string().contains("A0010000001"));
        assert!(account.to_string().contains("***"));
        // An error that names an address.
        let (tx, rx) = std::sync::mpsc::channel::<ToolRequest>();
        std::thread::spawn(move || {
            if let Ok(ToolRequest::Bars { reply, .. }) = rx.recv() {
                let _ = reply.send(Err("连 gateway.example:8888 失败".into()));
            }
        });
        let hub = SnapshotHub::default();
        let ui = UiBridge::new(tx, Arc::new(|| {}), Duration::from_secs(5));
        let (ex_tx, _e) = std::sync::mpsc::channel();
        let redactor = Arc::new(ArcSwap::from_pointee(Redactor::build(SecretSet {
            gateway: vec!["gateway.example:8888".into()],
            ..SecretSet::default()
        })));
        let t = KunlunTools::new(hub, ui, redactor, ex_tx, Arc::new(|| 0));
        let err = t.call("get_market", &json!({"symbol": "000001"})).unwrap_err();
        assert!(!err.to_string().contains("gateway.example"), "{err}");
    }

    #[test]
    fn memory_tools_write_only_the_working_folder_and_express_is_rate_limited() {
        let dir = tempfile::tempdir().unwrap();
        let (tools, ex_rx, _ui) = tools_with(snapshot(), SecretSet::default());
        // Without a folder the memory tools say so.
        assert!(matches!(
            tools.call("memory_remember", &json!({"text": "x"})),
            Err(ToolError::Failed(_))
        ));
        let user_md = dir.path().join("USER.md");
        tools.bind_memory(Some(MemoryCtx {
            memory: JsonlMemory::open(&dir.path().join("memory.jsonl")),
            user_md: user_md.clone(),
        }));
        assert_eq!(
            tools
                .call("memory_remember", &json!({"text": "玩家喜欢小仓位", "tags": ["style"]}))
                .unwrap()["ok"],
            true
        );
        let hits = tools.call("memory_search", &json!({"query": "小仓位"})).unwrap();
        assert_eq!(hits[0]["text"], "玩家喜欢小仓位");
        assert_eq!(hits[0]["tags"][0], "style");
        tools
            .call("memory_remember", &json!({"text": "不追涨停", "scope": "user"}))
            .unwrap();
        assert_eq!(std::fs::read_to_string(&user_md).unwrap(), "## 她累积\n- 不追涨停\n");
        // Nothing else was written beside them.
        let mut files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(files, ["USER.md", "memory.jsonl"]);
        // A face: once, then not again within the gap (the clock stands still).
        assert_eq!(tools.call("express", &json!({"clip": "happy"})).unwrap()["ok"], true);
        assert_eq!(ex_rx.try_recv().unwrap(), "happy");
        assert_eq!(tools.call("express", &json!({"clip": "sad"})).unwrap()["ok"], false);
        assert!(ex_rx.try_recv().is_err());
        assert!(matches!(
            tools.call("express", &json!({"clip": "dance"})),
            Err(ToolError::BadArguments(_))
        ));
    }

    #[test]
    fn the_drawing_tools_are_declared_with_what_they_need_and_none_can_trade() {
        let (tools, _ex, _ui) = tools_with(snapshot(), SecretSet::default());
        let defs = tools.definitions();
        for name in DRAWING_TOOLS {
            let def = defs.iter().find(|d| d.name == name).unwrap_or_else(|| panic!("{name}"));
            assert!(!def.description.is_empty());
            assert_eq!(def.schema["type"], "object", "{name}");
        }
        let required = |name: &str| -> Vec<String> {
            let def = defs.iter().find(|d| d.name == name).unwrap();
            def.schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(required("create_chart_object"), ["symbol", "kind"]);
        assert_eq!(required("update_chart_object"), ["id"]);
        assert_eq!(required("delete_chart_object"), ["id"]);
        assert_eq!(required("get_chart_object"), ["id"]);
        assert_eq!(required("chart_objects_batch"), ["ops"]);
        assert!(required("list_chart_objects").is_empty());
        // The time format is told to the model, with the bare clock time and the full form.
        let create = defs.iter().find(|d| d.name == "create_chart_object").unwrap();
        assert!(create.description.contains("2026-12-09 10:35") && create.description.contains("只写 10:35"));
        // Her tools have no way to lock: the schema of an update does not offer it.
        let update = defs.iter().find(|d| d.name == "update_chart_object").unwrap();
        assert!(update.schema["properties"].get("locked").is_none());
        assert!(update.schema["properties"].get("origin").is_none());
        assert_eq!(
            update.schema["properties"]["line"]["enum"],
            json!(["solid", "dashed", "dotted"])
        );
        // An arrow can be made and turned.
        for def in [create, update] {
            assert_eq!(
                def.schema["properties"]["dir"]["enum"],
                json!(["up", "down", "left", "right"])
            );
        }
        assert!(create.schema["properties"]["kind"]["enum"]
            .as_array()
            .unwrap()
            .contains(&json!("arrow")));
        // The batch takes at most twenty.
        let batch = defs.iter().find(|d| d.name == "chart_objects_batch").unwrap();
        assert_eq!(batch.schema["properties"]["ops"]["maxItems"], 20);
        // Every name of the definitions is one the agent may be allowed (and the other way round).
        let names: Vec<&str> = defs.iter().map(|d| d.name).collect();
        for name in crate::brain::acp::OUR_TOOLS {
            assert!(names.contains(&name), "{name}");
        }
        assert_eq!(names.len(), crate::brain::acp::OUR_TOOLS.len());
    }

    #[test]
    fn a_drawing_tool_is_carried_out_by_the_window_and_its_answer_and_its_errors_pass_the_filter() {
        let secrets = SecretSet {
            accounts: vec!["A0010000001".into()],
            ..SecretSet::default()
        };
        let (tools, _ex, ui_rx) = tools_with(snapshot(), secrets);
        let tools = Arc::new(tools);
        let t = tools.clone();
        let caller = std::thread::spawn(move || {
            (
                t.call(
                    "create_chart_object",
                    &json!({"symbol": "600519", "kind": "hline", "price": "1500"}),
                ),
                t.call("delete_chart_object", &json!({"id": 9})),
                t.call("list_chart_objects", &json!({})),
            )
        });
        // The window's side: the name and the arguments arrive as they were given.
        for turn in 0..3 {
            let ToolRequest::Drawings { tool, args, reply } = ui_rx.recv_timeout(Duration::from_secs(5)).unwrap()
            else {
                panic!("a drawing request");
            };
            let answer = match turn {
                0 => {
                    assert_eq!(
                        (tool.as_str(), args["price"].clone()),
                        ("create_chart_object", json!("1500"))
                    );
                    Ok(json!({"ok": true, "id": 1, "name": "水平线 1", "notes": ["账号 A0010000001 的备注"]}))
                }
                1 => {
                    assert_eq!(tool, "delete_chart_object");
                    Err(ToolError::Failed("找不到这个图形（id 9）A0010000001".into()))
                }
                _ => {
                    assert_eq!(tool, "list_chart_objects");
                    Ok(json!([]))
                }
            };
            reply.send(answer).unwrap();
        }
        let (created, deleted, listed) = caller.join().unwrap();
        let created = created.unwrap();
        assert_eq!(created["id"], 1);
        assert!(!created.to_string().contains("A0010000001"), "{created}");
        let deleted = deleted.unwrap_err();
        assert!(matches!(deleted, ToolError::Failed(_)));
        assert!(!deleted.to_string().contains("A0010000001") && deleted.to_string().contains("id 9"));
        assert_eq!(listed.unwrap(), json!([]));
        // The window does not answer: the tool says so, and not that a read timed out.
        let (tx, _rx) = std::sync::mpsc::channel();
        let ui = UiBridge::new(tx, Arc::new(|| {}), Duration::from_millis(50));
        let (ex_tx, _e) = std::sync::mpsc::channel();
        let slow = KunlunTools::new(
            SnapshotHub::default(),
            ui,
            Arc::new(ArcSwap::from_pointee(Redactor::default())),
            ex_tx,
            Arc::new(|| 0),
        );
        assert_eq!(
            slow.call("create_chart_object", &json!({})),
            Err(ToolError::Failed("窗口没有回应".into()))
        );
    }
}
