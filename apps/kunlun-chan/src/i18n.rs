//! The interface strings of kunlun-chan: Simplified Chinese only. Every string is declared once in
//! [`strings!`], which also lists them all so that a test can check the embedded font covers them.
//!
//! The strings name the character by [`DEFAULT_NAME`]. The player may give her another name: the
//! window sets it once a frame ([`set_name`]) and the places that draw a string outside the
//! settings window pass it through [`named`]. The name is kept per thread, the window's.

use std::borrow::Cow;
use std::cell::RefCell;

macro_rules! strings {
    ($($field:ident: $text:expr),* $(,)?) => {
        /// Every interface string.
        pub struct Strings { $(pub $field: &'static str,)* }

        /// The Simplified Chinese strings.
        pub const ZH: Strings = Strings { $($field: $text,)* };

        impl Strings {
            /// Every string with its field name, in declaration order.
            pub fn all(&self) -> Vec<(&'static str, &'static str)> {
                vec![$((stringify!($field), self.$field)),*]
            }
        }
    };
}

strings! {
    app_title: "昆仑酱",
    logged_out: "未登录",
    logout: "登出",
    account: "账号",
    pause: "暂停昆仑酱",
    pause_resume: "恢复昆仑酱",
    pause_hint: "空白键也可以暂停或恢复；暂停后不再开新的回合，也不执行决策",
    turns_label: "回合",
    round_left: "剩",
    round_soon: "即将开始",
    round_running: "进行中",
    round_paused: "已暂停",
    round_no_ai: "未连接 AI",
    round_done: "今日已结束",
    round_closed: "今日休市",
    round_next: "下一回合",
    round_today: "今日",
    round_kind_pre_open: "盘前",
    round_kind_open_check: "开盘检查",
    round_kind_event: "事件",
    round_kind_routine: "例行",
    round_kind_pre_close: "收盘前",
    round_kind_review: "复盘",
    msg_paused: "已暂停昆仑酱",
    msg_resumed: "已恢复昆仑酱",
    msg_pause_cancelled: "暂停时撤销了她的挂单",
    tab_messages: "消息",
    portrait_missing: "昆仑酱",
    buy: "买入",
    sell: "卖出",
    shares: "股",
    market_order: "市价",
    limit_order: "限价",
    msg_fill: "成交",
    msg_queued: "队列单",
    msg_queued_at: "将于",
    msg_queued_send: "送出",
    msg_released: "队列单已送出",
    msg_rejected: "委托被拒",
    msg_cancel_sent: "撤单已送出",
    msg_cancelled: "委托已撤销",
    msg_expired: "委托已过期",
    msg_done_for_day: "委托当日结束",
    msg_announcement: "公告",
    msg_announcement_ended: "公告已结束",
    msg_link_lost: "连接中断，正在重连",
    msg_link_back: "连接已恢复",
    origin_chan: "昆仑酱",
    origin_player: "你",
    origin_other: "其他终端",
    speaker_announcement: "公告",
    speaker_market: "行情",
    speaker_chan: "昆仑酱",
    speaker_player: "你",
    speaker_other: "其他终端",
    speaker_fill: "成交",
    speaker_system: "系统",
    tag_chan: "她",
    watch_add: "+",
    watch_add_hint: "代码或名称",
    watch_add_confirm: "加入",
    watch_add_title: "加入观察清单",
    watch_remove: "移除",
    watch_add_item: "加入观察",
    watch_player_full: "手动加入已满 5 档",
    watch_not_a_share: "不是 A 股代码",
    watch_duplicate: "已在观察清单中",
    watch_removed_chan: "你把她加入的观察移除了",
    watch_empty: "观察清单为空，持仓会自动出现在这里",
    menu_settings: "设置",
    menu_workspace: "工作文件夹",
    settings_current: "目前使用",
    settings_root: "存放位置",
    settings_root_hint: "留空则用程序所在的文件夹",
    settings_apply: "应用",
    settings_close: "关闭",
    settings_sync_warning: "改到同步文件夹后，多台电脑同时运行可能造成文件写入冲突",
    settings_applied: "已保存，下次登录时使用新位置",
    settings_save_failed: "保存失败",
    settings_feed_prefix: "关注",
    settings_feed_symbols: "档",
    settings_feed_oldest: "最旧数据",
    settings_feed_minutes: "分钟前",
    settings_feed_none: "尚无数据",
    workspace_failed: "工作文件夹无法打开，观察清单等改动不会保存",
    param_trust: "信赖",
    param_confidence: "自信",
    param_calm: "冷静",
    streak_suffix: "连胜中",
    today_you: "今日的你",
    today_pnl: "今日盈亏",
    today_orders: "今日委托",
    debug_title: "表情测试",
    debug_new_day: "新交易日",
    debug_bar: "一根K棒",
    debug_auto: "自动",
    debug_chatting: "说话中",
    debug_deciding: "思考中",
    debug_words: "想法",
    menu_ai: "AI",
    chat_title: "聊天",
    chat_hint: "和昆仑酱说话（Shift+Enter 发送，Enter 换行）",
    chat_send: "发送",
    chat_cancel: "取消",
    chat_not_set: "尚未设置 AI。点击 设置 → AI。",
    chat_open_settings: "打开设置",
    chat_no_reply: "昆仑酱没有回应",
    chat_cancelled: "（已取消）",
    chat_player: "你",
    chat_chan: "昆仑酱",
    chat_working: "正在查资料…",
    chat_typing: "正在输入…",
    ai_label: "AI",
    ai_connected: "已连接",
    ai_connecting: "连接中",
    ai_disconnected: "未连接",
    ai_failed: "连接失败",
    ai_auth: "需要登录",
    ai_login: "登录",
    ai_login_terminal: "这个登录方式需要终端机，请先在终端机登录该代理",
    ai_connect: "连接",
    settings_tab_folder: "工作文件夹",
    settings_tab_ai: "AI",
    ai_src_registry: "登录表",
    ai_src_custom: "自定义",
    ai_src_direct: "直接 API",
    ai_recommended: "推荐",
    ai_all: "全部",
    ai_installed: "已安装",
    ai_ready: "可用",
    ai_needs_install: "可安装",
    ai_needs_node: "需要 Node.js",
    ai_no_checksum: "没有校验值，请手动安装",
    ai_unsupported: "本平台不支持",
    ai_install: "安装",
    ai_installing: "安装中",
    ai_install_done: "已安装",
    ai_install_failed: "安装失败",
    ai_select: "选用",
    ai_in_use: "使用中",
    ai_claude_note: "仅支持 API 密钥",
    ai_claude_need_key: "需要先设置 ANTHROPIC_API_KEY",
    ai_registry_snapshot: "使用附带快照",
    ai_registry_cache: "使用本机缓存",
    ai_registry_network: "已从网络更新",
    ai_refresh: "刷新",
    ai_custom_id: "代理名称",
    ai_custom_command: "指令",
    ai_custom_args: "参数（空格分隔）",
    ai_custom_env: "环境变量（每行 NAME=值，值可写 ${env:名称}）",
    ai_custom_cwd: "工作文件夹（留空用账户的工作文件夹）",
    ai_direct_provider: "服务类型（kimi、moonshot、anthropic、openai、deepseek）",
    ai_direct_model: "模型",
    ai_direct_base: "接口网址（留空用默认）",
    ai_direct_key: "密钥的环境变量名",
    ai_direct_models: "刷新模型",
    ai_models_found: "可用的模型",
    ai_key_set: "已设置",
    ai_key_unset: "未设置",
    ai_key_help: "密钥只放在环境变量，或程序所在文件夹 config/ai.env（每行 NAME=值）；程序不保存密钥",
    ai_account_override: "此账户使用单独的 AI 设置",
    ai_usage_turns: "回合数",
    ai_usage_in: "输入",
    ai_usage_out: "输出",
    ai_privacy: "聊天内容会原样发送给你选的 AI；程序产生的内容会先遮蔽账号、地址与密钥。发送内容记录保存在工作文件夹的 sessions 中。",
    ai_view_sent: "查看送出内容",
    ai_saved: "已保存",
    ai_need_login: "登录后才能设置账户的 AI",
    ai_needs_node_hint: "需要 Node.js 22 以上",
    exec_default_title: "决策",
    exec_basis: "依据",
    exec_confidence: "信心",
    exec_reason: "理由",
    exec_no_reason: "（未说明理由）",
    exec_touch_position: "处理你的持仓",
    exec_touch_order: "处理你的挂单",
    exec_touch_other: "处理其他终端的挂单",
    exec_cancel: "撤销",
    exec_watch: "加入观察",
    exec_unwatch: "移除观察",
    exec_unwatch_player: "玩家加入的",
    exec_note_lots: "数量已按100股取整",
    exec_note_cent: "价格已取整到0.01",
    exec_skipped: "被拦下",
    exec_wanted: "昆仑酱想",
    exec_send_failed: "送单失败",
    exec_format_error: "昆仑酱的决策格式有误，已视为观望",
    exec_timeout: "昆仑酱想得太久，这一回合算观望",
    exec_ai_failed: "昆仑酱这一回合没有回应，算观望",
    exec_hold: "观望",
    skip_not_a_share: "不是 A 股",
    skip_restricted: "该商品当日有目标或任务，她不能动",
    skip_not_watched: "新开仓只能买观察清单里的商品",
    skip_qty_zero: "数量不足一手",
    skip_bad_price: "价格无效",
    skip_paused: "已暂停",
    skip_unknown_order: "找不到这张可撤的挂单",
    skip_watch_rejected: "观察清单没有收",
    skip_not_on_list: "它不在观察清单里",
    skip_no_session: "没有连接",
    msg_lot_closed: "她的持仓已平",
    pnl: "盈亏",
    settings_tab_chan: "昆仑酱",
    chan_cancel_orders: "暂停时撤销她的挂单和队列单",
    chan_max_watch: "观察清单上限",
    chan_max_watch_text: "玩家手动 5 档，她没有上限",
    chan_turns_today: "今日回合",
    chan_saved: "已保存",
    chan_marquee: "观察列表放不下时以跑马灯滚动",
    chan_name: "名字",
    chan_name_hint: "显示在界面各处（设置窗口除外），也会告诉 AI；按 Enter 生效，留空为昆仑酱",
    chan_hide_character: "隐藏人物",
    chan_hide_character_hint: "只显示「昆」字圆标，不播放动画和表情，也不占用动画内存；参数和交易照常",
    chan_sound: "音效",
    chan_sound_off_build: "音效：这个版本没有编入音效",
    tag_followed: "跟随昆仑酱",
    tag_chased: "追价",
    tag_against: "逆势",
    tag_kept_stop: "守纪律止损",
    tag_averaged: "摊平",
    today_tags: "操作标签",
    today_by_origin: "今日损益依来源",
    today_carry: "隔夜持仓",
    today_no_fees: "不含手续费",
    settle_title: "今日结算",
    settle_total: "总计",
    settle_carry: "隔夜持仓",
    settle_no_fees: "不含手续费",
    settle_win_rate: "她的胜率",
    settle_rules: "规则遵守率",
    settle_watch_hits: "观察清单命中",
    settle_her_orders: "她成交的委托",
    settle_unpriced: "缺少价格的商品",
    settle_pending: "15:05 之后结算",
    line_plan: "计划",
    mark_her_position: "昆仑酱建的仓：剩 ",
    bull: "多",
    bear: "空",
    zone_above: "价值区上方",
    zone_in: "价值区内",
    zone_below: "价值区下方",
    help_title: "热键",
    help_close: "关闭",
    help_keys: "键盘",
    help_mouse: "鼠标",
    help_key_side: "L／S",
    help_what_side: "选择买入／卖出（没有文字栏取得键盘时）",
    help_key_space: "空白键",
    help_what_space: "暂停／恢复昆仑酱",
    help_key_f1: "F1",
    help_what_f1: "打开／关闭这个窗口",
    help_key_arrows: "← →（在图表上）",
    help_what_arrows: "增减图表天数",
    help_key_paging: "PageUp／PageDown",
    help_what_paging: "翻动消息窗格",
    help_key_delete: "Delete",
    help_what_delete: "删除选取的图形（可用 Ctrl+Z 复原）",
    help_key_undo: "Ctrl+Z",
    help_what_undo: "复原图表上这档商品最近删除的图形",
    help_key_updown: "↑ ↓（商品栏建议开着时）",
    help_what_updown: "在建议清单里移动",
    help_mouse_wheel: "滚轮（图表）",
    help_what_wheel: "缩放图表，右侧固定时以右缘为中心",
    help_mouse_drag: "拖曳（图表）",
    help_what_drag: "左右平移、上下移动价格范围；拖曳价格轴缩放价格",
    help_mouse_double: "双击（图表）",
    help_what_double: "回到最新的 K 线与默认天数",
    help_mouse_right: "右键（图表）",
    help_what_right: "图形上：打开图形菜单；空白处：把该处价格填进下单表",
    help_mouse_right2: "双击右键（图表）",
    help_what_right2: "把该处价格填进改价表",
    help_mouse_draw: "图形工具（图表左侧）",
    help_what_draw: "选一个工具后在图表上点一下或拖曳来画；Esc 取消",
    help_mouse_object: "图形（图表上）",
    help_what_object: "单击选取、拖曳移动（拖控制点改形状）、双击打开属性",
    help_mouse_qty: "数量按钮 100%…10%",
    help_what_qty: "按今日计划的目标数量填入数量",
    help_mouse_tab: "观察清单页签",
    help_what_tab: "点击：图表跟随；右键：移除或加入观察",
    menu_about: "关于昆仑酱",
    about_title: "关于昆仑酱",
    about_version: "版本",
    about_commit: "提交",
    about_built: "建置",
    about_target: "目标平台",
    about_credits: "角色与素材授权",
    about_credits_none: "没有素材授权文件",
    about_disclaimer: "免责声明",
    sound_label: "音效",
    close_title: "关闭昆仑酱？",
    close_body: "昆仑酱还有挂单或队列单。关闭后她不再看盘，也不会再处理这些单；挂单仍在，队列单仍会在开盘送出。",
    close_anyway: "仍然关闭",
    close_stay: "留下",
    draw_tool_pointer: "指针",
    draw_tool_rect: "矩形",
    draw_tool_filled_rect: "填色矩形",
    draw_tool_hline: "水平线",
    draw_tool_vline: "垂直线",
    draw_tool_trend: "趋势线",
    draw_tool_text: "文字",
    draw_tool_arrow: "箭头",
    draw_arrow_up: "朝上",
    draw_arrow_down: "朝下",
    draw_arrow_left: "朝左",
    draw_arrow_right: "朝右",
    draw_color: "新图形的颜色",
    draw_color_default: "用各工具原来的颜色",
    drawing_restored_suffix: "（复原）",
    drawing_note_rounded: "价格已对齐到 0.01",
    drawing_failed: "图形没有改成：",
    drawing_err_not_found: "找不到这个图形",
    drawing_err_locked: "这个图形已锁定",
    drawing_err_limit: "这档商品的图形已经太多了（上限 200）",
    drawing_err_chan_limit: "昆仑酱在这档商品画的图形已经太多了（上限 50），先删掉一些",
    drawing_err_account_limit: "图形总数已达上限（2000）",
    drawing_err_bad_symbol: "商品代码不对",
    drawing_err_bad_price: "价格格式不对",
    drawing_err_bad_shape: "图形的种类不能改",
    drawing_err_empty_name: "名称不能是空的",
    drawing_err_too_long: "名称、说明或文字太长",
    drawing_err_name_taken: "名称重复",
    drawing_err_stale: "这个图形刚被修改过，请重新加载",
    drawing_err_not_logged_in: "还没有登录账户",
    drawing_err_nothing_to_undo: "这档商品没有可以复原的图形",
    drawings_undo: "复原",
    drawings_undo_hint: "复原这档商品最近删除的图形（Ctrl+Z）",
    drawings_empty: "还没有图形。用图表左边的工具画一个。",
    drawings_empty_here: "这档商品还没有图形。",
    drawings_out_of_range: "（不在图表范围）",
    drawings_file_bad: "图形文件读不出来，已另存为 drawings.json.bad",
    explain_start: "讲解",
    explain_start_hint: "让她一句一句讲给你听，并在图上画出她说的位置",
    explain_replay: "重播",
    explain_replay_hint: "照上次的台本再讲一遍，不再问 AI",
    explain_stop: "停止",
    explain_waiting: "她在想怎么讲 {} 秒",
    explain_clear: "清除图形",
    explain_clear_hint: "把这次讲解画的图形收起来，可以再显示",
    explain_show: "显示图形",
    explain_show_hint: "把这次讲解画的图形放回图上，另一次讲解的图形会收起来",
    explain_thinking: "嗯，我想想怎么讲…",
    explain_ask: "我准备好了。讲的时候会换商品，表单先收起来，讲完还你。",
    explain_ask_go: "开始",
    explain_ask_cancel: "取消",
    explain_prev: "上一句",
    explain_pause: "停一下",
    explain_resume: "继续",
    explain_next: "下一句",
    explain_end: "结束",
    explain_paused: "先停在这里，再按一下亮着的暂停键接着讲",
    explain_nothing: "这则回复没有可以讲解的内容",
    explain_why_offline: "我现在没连上 AI，先照回复原话讲给你听。",
    explain_why_timeout: "AI 想得太久了，我先照回复原话讲给你听。",
    explain_why_failed: "AI 那边出了点问题，我先照回复原话讲给你听。",
    explain_why_unusable: "AI 写的讲稿不太能用，我先照回复原话讲给你听。",
    explain_summary: "讲解画了 {} 个图形（{}）",
    explain_summary_item: "{} {}",
    explain_summary_join: "、",
    explain_group: "讲解 {} ({})",
    explain_count: "{}/{}",
    explain_again: "重新讲一次",
    explain_shorter: "讲短一点",
    explain_longer: "讲细一点",
    explain_follow_up: "【讲解停在这一句】{}",
    chan_explain: "讲解",
    chan_explain_speed: "讲解速度",
    chan_explain_speed_slow: "慢",
    chan_explain_speed_normal: "正常",
    chan_explain_speed_fast: "快",
    chan_explain_effort: "台本",
    chan_explain_effort_high: "讲得好",
    chan_explain_effort_low: "快一点",
    chan_explain_effort_hint: "速度马上生效；台本从下一次问 AI 起生效。「快一点」比较快，但比较容易讲错",
    help_explain: "讲解",
    help_key_esc: "Esc",
    help_what_esc: "没有别的可关时，结束讲解",
    help_mouse_bubble: "泡泡（讲解时）",
    help_what_bubble: "她会自己一句一句讲下去；点一下：马上到下一句",
    help_mouse_bubble_words: "泡泡下的按钮",
    help_what_bubble_words: "从左到右：上一句、停一下（停住时亮着，再按是继续）、下一句、结束",
    help_mouse_replay: "重播（右键）",
    help_what_replay: "重新讲一次、讲短一点、讲细一点：会再问 AI，写好了才换掉旧的",
    drawings_fold: "收合",
    drawings_unfold: "展开",
    draw_hide_all: "隐藏全部图形",
    draw_show_all: "显示全部图形",
    draw_delete: "删除…",
    draw_delete_selected: "选中的",
    draw_delete_symbol: "本商品全部",
    draw_delete_chan: "她画的全部",
    draw_delete_explain: "讲解的图形",
    drawing_delete_title: "删除图形",
    drawing_delete_one: "删除选中的图形「{}」？",
    drawing_delete_symbol_many: "删除 {} 的全部图形（{} 个）？",
    drawing_delete_chan_many: "删除她画的全部图形（{} 个）？",
    drawing_delete_note: "删掉的图形放进垃圾桶，可在该商品的图表用「复原」或 Ctrl+Z 取回（每档商品最近 20 个）。",
    drawing_delete_locked: "已锁定的图形不会删。",
    drawing_delete_go: "删除",
    drawing_msg_made: "在 {} 画了 {}",
    drawing_msg_moved: "把 {} 移到 {}",
    drawing_msg_changed: "改了 {}",
    drawing_msg_changed_yours: "改了你的 {}",
    drawing_msg_changed_yours_price: "改了你的 {}：{} → {}",
    drawing_msg_deleted: "删掉了 {}",
    drawing_msg_deleted_yours: "删掉了你的 {}（可以在图形清单点「复原」）",
    draw_menu_properties: "属性…",
    draw_menu_hide: "隐藏",
    draw_menu_show: "显示",
    draw_menu_lock: "锁定",
    draw_menu_unlock: "解锁",
    draw_menu_copy: "复制一份",
    draw_menu_delete: "删除",
    draw_menu_keep: "留下",
    dlg_title: "属性",
    dlg_name: "名称",
    dlg_description: "说明",
    dlg_show_description: "在图上显示",
    dlg_color: "颜色",
    dlg_line: "线型",
    dlg_line_solid: "实线",
    dlg_line_dashed: "虚线",
    dlg_line_dotted: "点线",
    dlg_width: "线宽",
    dlg_background: "画在 K 线下面",
    dlg_locked: "锁定",
    dlg_visible: "显示",
    dlg_time: "时间",
    dlg_price: "价格",
    dlg_start_time: "开始时间",
    dlg_start_price: "开始价格",
    dlg_end_time: "结束时间",
    dlg_end_price: "结束价格",
    dlg_direction: "方向",
    dlg_arrow_size: "大小",
    dlg_ray_left: "向左延伸",
    dlg_ray_right: "向右延伸",
    dlg_fill: "填色",
    dlg_fill_opacity: "不透明度",
    dlg_show_price: "在价格轴显示价格",
    dlg_text: "文字",
    dlg_size: "字号",
    dlg_align: "对齐",
    dlg_boxed: "底框",
    dlg_align_top_left: "左上",
    dlg_align_top: "上",
    dlg_align_top_right: "右上",
    dlg_align_left: "左",
    dlg_align_center: "中",
    dlg_align_right: "右",
    dlg_align_bottom_left: "左下",
    dlg_align_bottom: "下",
    dlg_align_bottom_right: "右下",
    dlg_ok: "确定",
    dlg_apply: "应用",
    dlg_cancel: "取消",
    dlg_reload: "重新加载",
    dlg_deleted: "这个图形已删除",
    dlg_time_hint: "年-月-日 时:分",
    dlg_err_time: "时间格式不对（例：2026-12-09 10:35）",
    dlg_hint_lunch: "午休时间，会画在 11:30",
    dlg_hint_before_open: "开盘前，会画在 09:35 那根",
    dlg_hint_after_close: "收盘后，会画在 15:00 那根",
    dlg_hint_no_day: "不是交易日，会画在两个交易日之间",
    dlg_hint_future: "在未来，按平日推算",
    dlg_hint_before: "比图表加载的历史还早，画不出来",
    dlg_glyphs_before: "有 ",
    dlg_glyphs_after: " 个字无法显示",
}

/// `template` with each `{}` replaced, in order, by the next of `args`.
pub fn fill(template: &str, args: &[&str]) -> String {
    let mut parts = template.split("{}");
    let mut out = parts.next().unwrap_or_default().to_string();
    for (part, arg) in parts.zip(args.iter().copied().chain(std::iter::repeat(""))) {
        out.push_str(arg);
        out.push_str(part);
    }
    out
}

/// The name the character goes by when the player gave her none.
pub const DEFAULT_NAME: &str = "昆仑酱";
/// The most characters a name may have.
pub const NAME_MAX_CHARS: usize = 12;
/// What follows the name in the window's title and on the login screen.
pub const TITLE_SUFFIX: &str = "：AI 交易终端";

thread_local! {
    static NAME: RefCell<String> = const { RefCell::new(String::new()) };
}

/// `name` trimmed and cut to [`NAME_MAX_CHARS`] characters; [`DEFAULT_NAME`] when nothing is left.
pub fn clean_name(name: &str) -> String {
    let name: String = name.trim().chars().take(NAME_MAX_CHARS).collect();
    if name.is_empty() {
        DEFAULT_NAME.to_string()
    } else {
        name
    }
}

/// Sets the name this thread's interface shows.
pub fn set_name(name: &str) {
    let name = clean_name(name);
    NAME.with(|n| {
        if *n.borrow() != name {
            *n.borrow_mut() = name;
        }
    });
}

/// The name this thread's interface shows.
pub fn name() -> String {
    NAME.with(|n| {
        let n = n.borrow();
        if n.is_empty() {
            DEFAULT_NAME.to_string()
        } else {
            n.clone()
        }
    })
}

/// `text` with [`DEFAULT_NAME`] replaced by the name shown.
pub fn named(text: &str) -> Cow<'_, str> {
    let name = name();
    if name == DEFAULT_NAME || !text.contains(DEFAULT_NAME) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.replace(DEFAULT_NAME, &name))
    }
}

/// The title of the window and of the login screen: `昆仑酱：AI 交易终端`.
pub fn title_of(name: &str) -> String {
    format!("{}{TITLE_SUFFIX}", clean_name(name))
}

/// `--help` text of the executable (English, like the trading App's).
pub const USAGE: &str = "kunlun-chan [--env-file <path>] [--connection-file <path>] [--version] [--help]\nkunlun-chan --check-character [<folder>]   check a character pack without a window; exit 0 ok, 1 problems, 2 no folder\n";

#[cfg(test)]
mod tests {
    use super::*;
    use ab_glyph::{Font, FontRef};

    #[test]
    fn a_name_given_takes_the_place_of_the_default_in_the_strings_shown() {
        assert_eq!(named(ZH.pause), "暂停昆仑酱", "the default changes nothing");
        set_name("  小美  ");
        assert_eq!(name(), "小美");
        assert_eq!(named(ZH.pause), "暂停小美");
        assert_eq!(named(ZH.chat_hint), "和小美说话（Shift+Enter 发送，Enter 换行）");
        assert_eq!(named("没有名字的字"), "没有名字的字");
        assert_eq!(title_of("小美"), "小美：AI 交易终端");
        // Blank is the default; a long name is cut.
        set_name("   ");
        assert_eq!(name(), DEFAULT_NAME);
        assert_eq!(clean_name("一二三四五六七八九十甲乙丙"), "一二三四五六七八九十甲乙");
        assert_eq!(title_of(""), "昆仑酱：AI 交易终端");
        // Another thread has its own.
        set_name("小美");
        assert_eq!(std::thread::spawn(name).join().unwrap(), DEFAULT_NAME);
    }

    #[test]
    fn fill_puts_the_arguments_in_the_places_in_order_and_leaves_none_over() {
        assert_eq!(
            fill("在 {} 画了 {}", &["贵州茅台", "水平线 1"]),
            "在 贵州茅台 画了 水平线 1"
        );
        assert_eq!(fill("没有占位", &["x"]), "没有占位");
        assert_eq!(fill("{}和{}", &["甲"]), "甲和", "a place without an argument is empty");
        assert_eq!(fill("{}", &["甲", "乙"]), "甲");
        for (name, text) in ZH.all() {
            if name.starts_with("drawing_msg_") || name.starts_with("drawing_delete_") {
                let places = text.matches("{}").count();
                assert!(places <= 3, "{name}");
            }
        }
    }

    /// Words no Chinese interface text of the repository uses, separated by spaces: the trading App's
    /// list, which the client SDK and the manager App check their texts against too.
    const AVOIDED_WORDS: &str = "设定 汇出 档案 连线 载入 备援 讯息 栏位 回传 点选 部位 钱包 分行";

    #[test]
    fn the_strings_avoid_the_words_the_other_apps_avoid() {
        let trading = include_str!("../../kunlun-trading-app/src/i18n.rs");
        assert!(
            trading.contains(&format!("\"{AVOIDED_WORDS}\"")),
            "the trading App lists other words"
        );
        for (name, text) in ZH.all() {
            for word in AVOIDED_WORDS.split(' ') {
                assert!(!text.contains(word), "{name}: {word:?} in {text:?}");
            }
        }
    }

    #[test]
    fn every_interface_string_is_in_the_embedded_font() {
        let definitions = kunlun_trading_app::fonts::definitions();
        let fonts: Vec<FontRef> = definitions
            .font_data
            .values()
            .map(|data| FontRef::try_from_slice(&data.font).expect("an embedded font parses"))
            .collect();
        assert!(!fonts.is_empty());
        for (name, text) in ZH.all() {
            for c in text.chars().filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation()) {
                assert!(
                    fonts.iter().any(|f| f.glyph_id(c).0 != 0),
                    "{name}: {c:?} is in none of the embedded fonts"
                );
            }
        }
    }

    #[test]
    fn the_marks_and_symbols_the_windows_draw_outside_the_strings_are_in_the_embedded_font() {
        let definitions = kunlun_trading_app::fonts::definitions();
        let fonts: Vec<FontRef> = definitions
            .font_data
            .values()
            .map(|data| FontRef::try_from_slice(&data.font).expect("an embedded font parses"))
            .collect();
        // The marks of the tables, the bull and bear words, what the texts of the settlement, the
        // ticker and the bar join their parts with, the bullet of her lists and the dot between the words of a dialog's title.
        for c in "她你他多空｜→—、：（）【】%+-▲▼•·".chars() {
            assert!(
                fonts.iter().any(|f| f.glyph_id(c).0 != 0),
                "{c:?} is in none of the embedded fonts"
            );
        }
    }
}
