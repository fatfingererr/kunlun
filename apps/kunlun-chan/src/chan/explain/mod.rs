//! The explanation of a chat reply: she tells the player, one sentence at a time in a speech bubble,
//! why she said what she said, puts the lines she talks about on the chart, and turns the chart to
//! another symbol when she talks about it.
//!
//! The work is split so that what decides is pure. A script (a text of lines, see [`script`]) says
//! what to tell and what to draw; the sheet of the symbols ([`sheet`]) is every price the script may
//! mention, as it was when the reply was written, so that a price in a sentence or on a line is
//! never one a model made up; [`check`] turns the script into [`Step`]s and drops what does not hold;
//! [`local`] makes steps from the reply's own text when no script is to be had; [`annotate`] gives
//! every price the steps say a drawing; [`player`] steps
//! through them with the clock as an argument; [`scene`] keeps the steps and the drawings of an
//! explanation in the account's working folder; [`prompt`] asks the model for a script and
//! [`words`] knows which words of hers the player has heard explained. Nothing here touches egui or the window.

pub mod annotate;
pub mod check;
pub mod local;
pub mod mention;
pub mod player;
pub mod prompt;
pub mod scene;
pub mod script;
pub mod sheet;
pub mod words;

use kunlun_client::Price;
use kunlun_trading_app::model::chart_objects::{price_value, Anchor, ArrowDir, Geometry, LineStyle, ObjectStyle};
use serde::{Deserialize, Serialize};

use super::layers::PLAN_RGB;

/// The longest name of a drawing an explanation makes, in characters.
pub const NAME_MAX: usize = 10;
/// How opaque the fill of a box is: 20 %.
const BOX_ALPHA: u8 = 51;

/// What a drawing means to the player; it decides the colour (never the red or the green of a buy or
/// a sell) and the way an arrow points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// A price that holds the price up
    Support,
    /// A price that holds the price down
    Resist,
    /// A price that is only pointed at
    Neutral,
}

impl Role {
    /// The role a word of the script names.
    pub fn from_word(word: &str) -> Option<Role> {
        match word.trim() {
            "支撑" => Some(Role::Support),
            "压力" => Some(Role::Resist),
            "中性" => Some(Role::Neutral),
            _ => None,
        }
    }

    /// The colour of the role, RGB.
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Role::Support => [0xE8, 0xC5, 0x47],
            Role::Resist => [0xB4, 0x8A, 0xF0],
            Role::Neutral => PLAN_RGB,
        }
    }
}

/// How she looks while she says a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mood {
    /// Pleased
    Happy,
    /// Worried
    Worried,
    /// Surprised
    Surprised,
    /// Thinking it over
    Thinking,
}

impl Mood {
    /// The mood a word of the script names.
    pub fn from_word(word: &str) -> Option<Mood> {
        match word.trim() {
            "开心" => Some(Mood::Happy),
            "担心" => Some(Mood::Worried),
            "惊讶" => Some(Mood::Surprised),
            "思考" => Some(Mood::Thinking),
            _ => None,
        }
    }
}

/// Where the steps of an explanation came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A script the model wrote
    Ai,
    /// The reply cut into sentences by the program
    Local,
}

/// A drawing an explanation is to make, ready for the drawings store.
#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    /// Its shape and points
    pub shape: Geometry,
    /// Its look
    pub style: ObjectStyle,
    /// Whether a horizontal line has its price on the axis
    pub show_price: bool,
    /// The name it is shown with
    pub name: String,
    /// What it means
    pub role: Role,
}

fn look(role: Role, fill: bool) -> ObjectStyle {
    let [r, g, b] = role.rgb();
    ObjectStyle {
        rgba: [r, g, b, 255],
        width: 1,
        line: LineStyle::Solid,
        fill,
        fill_alpha: BOX_ALPHA,
        background: fill,
    }
}

impl Planned {
    /// A horizontal line at `price`.
    pub fn level(price: Price, name: &str, role: Role) -> Planned {
        Planned {
            shape: Geometry::HLine { price },
            style: look(role, false),
            show_price: true,
            name: name.to_string(),
            role,
        }
    }

    /// A box between two prices and two times, filled and under the candles.
    pub fn zone(prices: (Price, Price), times: (i64, i64), name: &str, role: Role) -> Planned {
        Planned {
            shape: Geometry::Rect {
                a: Anchor {
                    time_us: times.0,
                    price: prices.0,
                },
                b: Anchor {
                    time_us: times.1,
                    price: prices.1,
                },
            },
            style: look(role, true),
            show_price: false,
            name: name.to_string(),
            role,
        }
    }

    /// An arrow at a price and a time, pointing up for a support, down for a resistance, and as
    /// `neutral` says for anything else.
    pub fn arrow(at: Anchor, neutral: ArrowDir, name: &str, role: Role) -> Planned {
        let dir = match role {
            Role::Support => ArrowDir::Up,
            Role::Resist => ArrowDir::Down,
            Role::Neutral => neutral,
        };
        Planned {
            shape: Geometry::Arrow { at, dir },
            style: look(role, false),
            show_price: false,
            name: name.to_string(),
            role,
        }
    }

    /// The price her hand points at while the drawing is made: the line's price, the arrow's price,
    /// the middle of a box. `None` for a shape that has no price.
    pub fn focus_price(&self) -> Option<f64> {
        match &self.shape {
            Geometry::HLine { price } => Some(price_value(*price)),
            Geometry::Arrow { at, .. } | Geometry::Text { at, .. } => Some(price_value(at.price)),
            Geometry::Rect { a, b } | Geometry::Trend { a, b, .. } => {
                Some((price_value(a.price) + price_value(b.price)) / 2.0)
            }
            Geometry::VLine { .. } => None,
        }
    }
}

/// Which drawing of an earlier step of the same explanation a step shows again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawRef {
    /// The index of the step that made it
    pub step: usize,
    /// The index in that step's drawings
    pub draw: usize,
}

/// One sentence of an explanation, with what goes with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// The symbol whose chart is to be shown while the sentence is said; `None` before the first
    /// symbol is talked about, when the chart stays as it is
    pub symbol: Option<String>,
    /// The sentence, every key already replaced by its price
    pub say: String,
    /// How she looks
    pub mood: Option<Mood>,
    /// What is drawn when the sentence begins
    pub draws: Vec<Planned>,
    /// Drawings of earlier steps the sentence points at again, for a line already on the chart
    pub again: Vec<DrawRef>,
}

impl Step {
    /// A sentence with nothing else.
    pub fn plain(say: &str) -> Step {
        Step {
            symbol: None,
            say: say.to_string(),
            mood: None,
            draws: Vec::new(),
            again: Vec::new(),
        }
    }
}

/// `steps` with the plain sentence `text` before them, as they are played when something is to be
/// told first. What a step points at again is renumbered, since every step moved one place on.
pub fn with_notice(steps: &[Step], text: &str) -> Vec<Step> {
    let mut out = vec![Step::plain(text)];
    out.extend(steps.iter().map(|s| {
        Step {
            again: s
                .again
                .iter()
                .map(|r| DrawRef {
                    step: r.step + 1,
                    draw: r.draw,
                })
                .collect(),
            ..s.clone()
        }
    }));
    out
}

/// The most characters of one sentence.
pub const SAY_MAX: usize = 40;
/// The most steps of one explanation.
pub const STEPS_MAX: usize = 40;
/// The fewest steps an explanation made from a script has to have.
pub const STEPS_MIN: usize = 3;

/// `text` as sentences no longer than [`SAY_MAX`]: a longer one is cut at the comma or semicolon
/// nearest its middle, and each part again while it is still too long. A sentence without a place
/// to cut is left whole. The mark the first part ends with is dropped.
pub fn split_long(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= SAY_MAX {
        return vec![text.to_string()];
    }
    let middle = chars.len() / 2;
    let cut = chars
        .iter()
        .enumerate()
        .filter(|(i, c)| matches!(c, '，' | '；') && *i > 0 && *i + 1 < chars.len())
        .map(|(i, _)| i)
        .min_by_key(|i| i.abs_diff(middle));
    let Some(cut) = cut else {
        return vec![text.to_string()];
    };
    let first: String = chars[..cut].iter().collect();
    let rest: String = chars[cut + 1..].iter().collect();
    let mut parts = split_long(&first);
    parts.extend(split_long(&rest));
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_sentence_is_cut_at_the_mark_nearest_its_middle_until_every_part_fits() {
        let short = "短短一句。";
        assert_eq!(split_long(short), [short]);
        let long = format!("{}，{}。", "前".repeat(25), "后".repeat(25));
        let parts = split_long(&long);
        assert_eq!(parts, ["前".repeat(25), format!("{}。", "后".repeat(25))]);
        let none = "没".repeat(50);
        assert_eq!(
            split_long(&none),
            std::slice::from_ref(&none),
            "nothing to cut at: left whole"
        );
        let three = format!("{}，{}；{}", "甲".repeat(30), "乙".repeat(30), "丙".repeat(30));
        let parts = split_long(&three);
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.chars().count() <= SAY_MAX));
    }

    #[test]
    fn a_notice_goes_before_the_steps_and_what_they_point_at_is_renumbered() {
        let mut second = Step::plain("还是那条线");
        second.symbol = Some("600036".into());
        second.again = vec![DrawRef { step: 0, draw: 1 }];
        let steps = [Step::plain("先看这里"), second.clone()];
        let played = with_notice(&steps, "先说一句");
        assert_eq!(played.len(), 3);
        assert_eq!(played[0], Step::plain("先说一句"));
        assert_eq!(played[1], steps[0]);
        assert_eq!(played[2].again, [DrawRef { step: 1, draw: 1 }]);
        assert_eq!(played[2].say, second.say, "nothing else of a step changes");
        assert!(with_notice(&[], "只有它").len() == 1);
    }

    #[test]
    fn the_roles_and_the_moods_are_the_words_of_the_script() {
        assert_eq!(Role::from_word(" 压力 "), Some(Role::Resist));
        assert_eq!(Role::from_word("支撑"), Some(Role::Support));
        assert_eq!(Role::from_word("中性"), Some(Role::Neutral));
        assert_eq!(Role::from_word("买"), None);
        assert_eq!(Mood::from_word("惊讶"), Some(Mood::Surprised));
        assert_eq!(Mood::from_word("生气"), None);
    }

    #[test]
    fn a_planned_drawing_has_the_look_of_its_role_and_a_box_is_filled_under_the_candles() {
        let price: Price = "24.50".parse().unwrap();
        let line = Planned::level(price, "今日POC", Role::Resist);
        assert_eq!(&line.style.rgba[..3], &Role::Resist.rgb());
        assert!(!line.style.fill && line.show_price);
        let zone = Planned::zone((price, "24.80".parse().unwrap()), (1, 2), "压力带", Role::Support);
        assert!(zone.style.fill && zone.style.background && zone.style.fill_alpha == 51);
        assert!((zone.focus_price().unwrap() - 24.65).abs() < 1e-9);
        let at = Anchor { time_us: 5, price };
        for (role, neutral, want) in [
            (Role::Support, ArrowDir::Down, ArrowDir::Up),
            (Role::Resist, ArrowDir::Up, ArrowDir::Down),
            (Role::Neutral, ArrowDir::Up, ArrowDir::Up),
            (Role::Neutral, ArrowDir::Down, ArrowDir::Down),
        ] {
            let arrow = Planned::arrow(at, neutral, "箭头", role);
            assert!(
                matches!(arrow.shape, Geometry::Arrow { dir, .. } if dir == want),
                "{role:?}"
            );
        }
    }
}
