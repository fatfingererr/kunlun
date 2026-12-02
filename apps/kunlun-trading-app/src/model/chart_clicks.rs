//! Right clicks on the chart's plot: one puts the price under the pointer into the new order form,
//! two in quick succession (a double click) put it into the replace form instead.
//!
//! The second click counts as the double click of the first when it comes at most
//! [`DOUBLE_CLICK_S`] seconds after it and at most [`DOUBLE_CLICK_PX`] pixels away; a third click
//! starts over. The first click has already filled the new order form by then, so the double
//! click hands back the order form's price text from before the first click
//! ([`RightClick::Double`]), which the window puts back: a double click leaves the new order form
//! as it was. The clicks are told apart here and not by the window's own double click, whose timer
//! every mouse button shares.

/// Most seconds between the two clicks of a double click.
pub const DOUBLE_CLICK_S: f64 = 0.3;

/// Most pixels between the two clicks of a double click.
pub const DOUBLE_CLICK_PX: f32 = 6.0;

/// What a right click on the plot is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RightClick {
    /// One click: the price goes into the new order form
    Single,
    /// The second click of a double click: the price goes into the replace form, and the new order
    /// form's price text goes back to `restore`, what it held before the first click
    Double {
        /// The order form's price text before the first click
        restore: String,
    },
}

/// The first click of a possible double click.
#[derive(Debug, Clone, PartialEq)]
struct FirstClick {
    /// When, in seconds of the window's clock
    time: f64,
    /// Where on the screen
    pos: (f32, f32),
    /// The order form's price text before it
    price_before: String,
}

/// Right clicks on the plot, told apart into single and double ones.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RightClicks {
    first: Option<FirstClick>,
}

impl RightClicks {
    /// A right click at `time` (seconds of the window's clock) and screen position `pos`, while the
    /// new order form's price text is `price_before`.
    pub fn on_click(&mut self, time: f64, pos: (f32, f32), price_before: &str) -> RightClick {
        if let Some(first) = self.first.take() {
            let (dx, dy) = (pos.0 - first.pos.0, pos.1 - first.pos.1);
            let near = dx.hypot(dy) <= DOUBLE_CLICK_PX;
            if (0.0..=DOUBLE_CLICK_S).contains(&(time - first.time)) && near {
                return RightClick::Double {
                    restore: first.price_before,
                };
            }
        }
        self.first = Some(FirstClick {
            time,
            pos,
            price_before: price_before.to_string(),
        });
        RightClick::Single
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_click_soon_and_near_is_a_double_click_that_restores_the_order_price() {
        let mut c = RightClicks::default();
        assert_eq!(c.on_click(10.0, (100.0, 50.0), "1450.00"), RightClick::Single);
        assert_eq!(
            c.on_click(10.2, (103.0, 54.0), "1455.00"),
            RightClick::Double {
                restore: "1450.00".into()
            }
        );
        // A third click starts over.
        assert_eq!(c.on_click(10.25, (103.0, 54.0), "1455.00"), RightClick::Single);
        // Too late, or too far: single clicks.
        assert_eq!(c.on_click(10.6, (103.0, 54.0), "1460.00"), RightClick::Single);
        assert_eq!(c.on_click(10.7, (120.0, 54.0), "1465.00"), RightClick::Single);
        // An empty order price is restored as empty.
        let mut c = RightClicks::default();
        c.on_click(1.0, (0.0, 0.0), "");
        assert_eq!(
            c.on_click(1.25, (0.0, 0.0), "1.00"),
            RightClick::Double { restore: String::new() }
        );
        // A clock that went back is no double click.
        let mut c = RightClicks::default();
        c.on_click(5.0, (0.0, 0.0), "1");
        assert_eq!(c.on_click(4.9, (0.0, 0.0), "2"), RightClick::Single);
    }
}
