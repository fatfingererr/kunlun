//! The part of a round's prompt that tells her what is drawn on the charts of the symbols she looks
//! at: one line for each drawing, who made it, and what the player did to the drawings since her last
//! round. It is cut to [`LINES_MAX`] drawings and [`CHARS_MAX`] characters by itself, so that the
//! prompt's own cutting of the market summary never has to touch it. The drawings an explanation made
//! (those of a group) are not listed one by one; one line says how many there are. Pure.

use kunlun_trading_app::model::chart_objects::{price_value, Geometry};

use super::drawings::{dir_name, ChangeCount, Drawing, DrawingStore, Origin};
use crate::ui::drawing_dialog::format_time;

/// The most drawings listed.
pub const LINES_MAX: usize = 20;
/// The most characters of the section.
pub const CHARS_MAX: usize = 1500;
/// The most characters of what is quoted from a drawing (its description or its words).
const QUOTE_MAX: usize = 30;

/// `12/09 10:35` for the time `us` (UTC microseconds).
fn month_day_time(us: i64) -> String {
    let full = format_time(us);
    match (full.get(5..7), full.get(8..10), full.get(11..16)) {
        (Some(m), Some(d), Some(t)) => format!("{m}/{d} {t}"),
        _ => full,
    }
}

/// `10:35` for a time on the same day as `reference`, else `12/09 10:35`.
fn short_time(us: i64, reference: i64) -> String {
    let (a, b) = (format_time(us), format_time(reference));
    match a.get(11..16) {
        Some(clock) if a.get(..10) == b.get(..10) => clock.to_string(),
        _ => month_day_time(us),
    }
}

/// What to quote of a drawing: the words of a text, else its description.
fn quote(d: &Drawing) -> String {
    let words = match &d.shape {
        Geometry::Text { text, .. } => text.as_str(),
        _ => d.description.as_str(),
    };
    let flat = words.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return String::new();
    }
    let cut: String = flat.chars().take(QUOTE_MAX).collect();
    let dots = if flat.chars().count() > QUOTE_MAX { "…" } else { "" };
    format!("「{cut}{dots}」")
}

/// Where the drawing lies.
fn place(d: &Drawing) -> String {
    match &d.shape {
        Geometry::HLine { price } => price.to_string(),
        Geometry::VLine { time_us } => month_day_time(*time_us),
        Geometry::Trend { a, b, .. } => format!(
            "{} {} → {} {}",
            month_day_time(a.time_us),
            a.price,
            month_day_time(b.time_us),
            b.price
        ),
        Geometry::Rect { a, b } => {
            let (first, second) = if a.time_us <= b.time_us { (a, b) } else { (b, a) };
            let (low, high) = if price_value(a.price) <= price_value(b.price) {
                (a.price, b.price)
            } else {
                (b.price, a.price)
            };
            format!(
                "{}–{} {low}–{high}",
                month_day_time(first.time_us),
                short_time(second.time_us, first.time_us)
            )
        }
        Geometry::Text { at, .. } => format!("{} {}", month_day_time(at.time_us), at.price),
        Geometry::Arrow { at, dir } => {
            format!("{} {} {}", month_day_time(at.time_us), at.price, dir_name(*dir))
        }
    }
}

/// One line of the section.
fn line(d: &Drawing) -> String {
    let mut who = match d.origin {
        Origin::Player => "玩家画的".to_string(),
        Origin::Chan => "你画的".to_string(),
    };
    if d.locked {
        who.push_str("，已锁定");
    }
    if d.hidden {
        who.push_str("，已隐藏");
    }
    let quoted = quote(d);
    let name = if quoted.is_empty() {
        d.name.clone()
    } else {
        format!("{}{quoted}", d.name)
    };
    format!("- {name} {}（{who}）", place(d))
}

/// What the player did since her last round, as a sentence; empty when nothing.
fn changes_line(changes: ChangeCount) -> String {
    let parts: Vec<String> = [
        ("新增", changes.added),
        ("修改", changes.changed),
        ("删除", changes.deleted),
    ]
    .iter()
    .filter(|(_, n)| *n > 0)
    .map(|(word, n)| format!("{word} {n} 个"))
    .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("自上一回合以来：玩家{}。", parts.join("、"))
    }
}

/// The section for the drawings of `symbols` (the attention list and the chart's symbol, in the
/// order to list them), with `names` for the short names and `changes` for what the player did
/// since her last round. Empty when there is nothing to say.
pub fn section(
    store: &DrawingStore,
    symbols: &[String],
    names: &dyn Fn(&str) -> Option<String>,
    changes: ChangeCount,
) -> String {
    let mut text = String::from("【图形】（观察清单与目前图表的商品，最多 20 个）");
    let mut listed = 0usize;
    let mut left_out = 0usize;
    let mut seen: Vec<&str> = Vec::new();
    let mut grouped = 0usize;
    for symbol in symbols {
        if seen.contains(&symbol.as_str()) {
            continue;
        }
        seen.push(symbol);
        let of_symbol = store.drawings().iter().filter(|d| &d.symbol == symbol);
        let (in_group, drawings): (Vec<&Drawing>, Vec<&Drawing>) = of_symbol.partition(|d| d.group.is_some());
        grouped += in_group.len();
        if drawings.is_empty() {
            continue;
        }
        let head = match names(symbol) {
            Some(name) => format!("\n{symbol} {name}"),
            None => format!("\n{symbol}"),
        };
        let mut head_written = false;
        for d in drawings {
            let line = format!("\n{}", line(d));
            if listed >= LINES_MAX || text.chars().count() + head.chars().count() + line.chars().count() > CHARS_MAX {
                left_out += 1;
            } else {
                if !head_written {
                    text.push_str(&head);
                    head_written = true;
                }
                listed += 1;
                text.push_str(&line);
            }
        }
    }
    if left_out > 0 {
        text.push_str(&format!("\n……另有 {left_out} 个没有列出"));
    }
    if grouped > 0 {
        text.push_str(&format!("\n讲解留下的图形 {grouped} 个"));
    }
    if listed == 0 && left_out == 0 && grouped == 0 {
        if changes.is_empty() {
            return String::new();
        }
        text.push('无');
    }
    let changes = changes_line(changes);
    if !changes.is_empty() {
        text.push('\n');
        text.push_str(&changes);
    }
    text
}

#[cfg(test)]
mod tests {
    use kunlun_client::{market_local_to_utc, Market};
    use kunlun_trading_app::model::chart_objects::Anchor;

    use super::super::drawings::{Actor, DrawingCommand};
    use super::*;

    fn us(day: (i32, u32, u32), h: u32, m: u32) -> i64 {
        let date = chrono::NaiveDate::from_ymd_opt(day.0, day.1, day.2).unwrap();
        market_local_to_utc(Market::CnA, date.and_hms_opt(h, m, 0).unwrap()).unwrap()
    }

    fn at(day: (i32, u32, u32), h: u32, m: u32, price: &str) -> Anchor {
        Anchor {
            time_us: us(day, h, m),
            price: price.parse().unwrap(),
        }
    }

    fn make(store: &mut DrawingStore, actor: Actor, symbol: &str, shape: Geometry, description: &str) -> u64 {
        let cmd = DrawingCommand::Create {
            symbol: symbol.into(),
            shape,
            style: None,
            show_price: None,
            name: None,
            description: (!description.is_empty()).then(|| description.to_string()),
        };
        match store.apply(cmd, actor, 1) {
            Ok(super::super::drawings::Applied::Created { id, .. }) => id,
            other => panic!("{other:?}"),
        }
    }

    fn open() -> DrawingStore {
        let mut s = DrawingStore::default();
        s.reset(true);
        s
    }

    fn names(s: &str) -> Option<String> {
        match s {
            "600519" => Some("贵州茅台".into()),
            "000001" => Some("平安银行".into()),
            _ => None,
        }
    }

    const D: (i32, u32, u32) = (2026, 12, 9);

    #[test]
    fn the_section_lists_each_drawing_with_where_it_lies_and_who_made_it() {
        let mut store = open();
        make(
            &mut store,
            Actor::Player,
            "600519",
            Geometry::HLine {
                price: "1505.00".parse().unwrap(),
            },
            "前高",
        );
        make(
            &mut store,
            Actor::Chan,
            "600519",
            Geometry::Rect {
                a: at(D, 9, 45, "1490.00"),
                b: at(D, 11, 5, "1470.00"),
            },
            "早盘震荡区",
        );
        make(
            &mut store,
            Actor::Player,
            "000001",
            Geometry::Text {
                at: at(D, 13, 30, "11.20"),
                text: "放量突破？".into(),
                size: 13,
                align: Default::default(),
                boxed: false,
            },
            "",
        );
        make(
            &mut store,
            Actor::Chan,
            "300750",
            Geometry::Trend {
                a: at((2026, 12, 8), 14, 0, "200"),
                b: at(D, 10, 5, "210"),
                ray_left: false,
                ray_right: true,
            },
            "",
        );
        make(
            &mut store,
            Actor::Player,
            "300750",
            Geometry::Arrow {
                at: at(D, 10, 30, "205"),
                dir: kunlun_trading_app::model::chart_objects::ArrowDir::Down,
            },
            "转弱",
        );
        let changes = ChangeCount {
            added: 1,
            changed: 1,
            deleted: 0,
        };
        let symbols: Vec<String> = ["600519", "000001", "600519", "300750", "002594"]
            .map(String::from)
            .to_vec();
        let text = section(&store, &symbols, &names, changes);
        let expected = "【图形】（观察清单与目前图表的商品，最多 20 个）\n\
                        600519 贵州茅台\n\
                        - 水平线 1「前高」 1505.00（玩家画的）\n\
                        - 矩形 1「早盘震荡区」 12/09 09:45–11:05 1470.00–1490.00（你画的）\n\
                        000001 平安银行\n\
                        - 文字 1「放量突破？」 12/09 13:30 11.20（玩家画的）\n\
                        300750\n\
                        - 趋势线 1 12/08 14:00 200.00 → 12/09 10:05 210.00（你画的）\n\
                        - 箭头 1「转弱」 12/09 10:30 205.00 朝下（玩家画的）\n\
                        自上一回合以来：玩家新增 1 个、修改 1 个。";
        assert_eq!(text, expected);
    }

    #[test]
    fn locked_and_hidden_drawings_say_so_and_other_symbols_are_left_out() {
        let mut store = open();
        let id = make(
            &mut store,
            Actor::Player,
            "600519",
            Geometry::HLine {
                price: "1.00".parse().unwrap(),
            },
            "",
        );
        make(
            &mut store,
            Actor::Player,
            "688981",
            Geometry::HLine {
                price: "2.00".parse().unwrap(),
            },
            "不在清单",
        );
        let lock = DrawingCommand::Update {
            id,
            patch: super::super::drawings::DrawingPatch {
                locked: Some(true),
                hidden: Some(true),
                ..Default::default()
            },
            base_updated_us: None,
        };
        store.apply(lock, Actor::Player, 2).unwrap();
        let text = section(&store, &["600519".to_string()], &names, ChangeCount::default());
        assert!(text.contains("（玩家画的，已锁定，已隐藏）"), "{text}");
        assert!(!text.contains("不在清单") && !text.contains("688981"));
    }

    #[test]
    fn it_is_empty_without_drawings_and_changes_and_says_so_with_only_changes() {
        let store = open();
        assert_eq!(
            section(&store, &["600519".to_string()], &names, ChangeCount::default()),
            ""
        );
        let text = section(
            &store,
            &["600519".to_string()],
            &names,
            ChangeCount {
                added: 0,
                changed: 0,
                deleted: 2,
            },
        );
        assert!(text.ends_with("无\n自上一回合以来：玩家删除 2 个。"), "{text}");
    }

    #[test]
    fn it_is_cut_at_twenty_drawings_and_fifteen_hundred_characters() {
        let mut store = open();
        for i in 0..30 {
            make(
                &mut store,
                Actor::Player,
                "600519",
                Geometry::HLine {
                    price: format!("{}.00", 100 + i).parse().unwrap(),
                },
                "",
            );
        }
        let text = section(&store, &["600519".to_string()], &names, ChangeCount::default());
        assert_eq!(text.matches("\n- ").count(), LINES_MAX);
        assert!(text.ends_with("……另有 10 个没有列出"), "{text}");
        // Long words are quoted short.
        let mut store = open();
        for i in 0..20 {
            make(
                &mut store,
                Actor::Player,
                "600519",
                Geometry::Text {
                    at: at(D, 10, 0, "1.00"),
                    text: format!("{i}{}", "长".repeat(190)),
                    size: 13,
                    align: Default::default(),
                    boxed: false,
                },
                "",
            );
        }
        let text = section(&store, &["600519".to_string()], &names, ChangeCount::default());
        assert!(text.chars().count() <= CHARS_MAX + 30, "{}", text.chars().count());
        assert!(text.contains('…'));
    }

    fn grouped(store: &mut DrawingStore, symbol: &str, price: &str, name: &str) {
        use kunlun_trading_app::model::chart_objects::DrawTool;
        let item = super::super::drawings::GroupedDrawing {
            symbol: symbol.into(),
            shape: Geometry::HLine {
                price: price.parse().unwrap(),
            },
            style: kunlun_trading_app::ui::chart_objects::default_style(DrawTool::HLine),
            show_price: true,
            name: name.into(),
        };
        store.create_in_group(8, item, 1).unwrap();
    }

    #[test]
    fn the_drawings_of_an_explanation_are_not_listed_one_by_one_but_counted_in_a_line() {
        let mut store = open();
        make(
            &mut store,
            Actor::Player,
            "600519",
            Geometry::HLine {
                price: "1505.00".parse().unwrap(),
            },
            "前高",
        );
        grouped(&mut store, "600519", "1500.00", "讲解线甲");
        grouped(&mut store, "600519", "1510.00", "讲解线乙");
        grouped(&mut store, "000001", "11.00", "讲解线丙");
        grouped(&mut store, "300750", "200.00", "别的商品");
        let symbols = ["600519".to_string(), "000001".to_string()];
        let text = section(&store, &symbols, &names, ChangeCount::default());
        assert!(text.contains("前高") && !text.contains("讲解线"), "{text}");
        assert!(text.ends_with("\n讲解留下的图形 3 个"), "{text}");
        let with_changes = section(
            &store,
            &symbols,
            &names,
            ChangeCount {
                added: 1,
                changed: 0,
                deleted: 0,
            },
        );
        assert!(
            with_changes.ends_with("讲解留下的图形 3 个\n自上一回合以来：玩家新增 1 个。"),
            "{with_changes}"
        );
        // With nothing but the group, there is the line and no "none".
        let mut only = open();
        grouped(&mut only, "600519", "1500.00", "讲解线甲");
        let text = section(&only, &symbols, &names, ChangeCount::default());
        assert!(
            text.starts_with("【图形】") && text.ends_with("\n讲解留下的图形 1 个") && !text.contains('无'),
            "{text}"
        );
        // A symbol nobody asks about is not counted.
        assert_eq!(
            section(&only, &["000001".to_string()], &names, ChangeCount::default()),
            ""
        );
    }
}
