//! The chart's price zoom: how much of the price axis the plot shows against the range the bars
//! on it fill (fitted, see [`crate::ui::chart`]), and how far it is moved up or down from it. The
//! time axis is not touched.
//!
//! A vertical drag on the price axis zooms the prices around the plot's middle, by a factor that
//! doubles or halves every [`DOUBLING_PX`] pixels the pointer moves ([`PriceZoom::dragged`]).
//! Which way depends on the half of the axis the drag started in: from the upper half, upwards
//! shows fewer prices (zoom in) and downwards more (zoom out); from the lower half the other way
//! round, so moving away from the middle zooms in and moving towards it zooms out.
//!
//! A vertical drag on the plot moves the prices with the pointer ([`PriceZoom::panned`]): the
//! candles follow it up or down, so dragging down shows higher prices. The shift is kept in parts
//! of the fitted range, at most so far that the middle of the fitted range stays on the plot (half
//! the factor either way); zooming in pulls a larger shift back to that limit.
//!
//! The plot then shows the fitted range times the factor around the fitted range's middle moved by
//! the shift ([`PriceZoom::range`]), from [`MIN_PRICE_ZOOM`] to [`MAX_PRICE_ZOOM`] times it, never
//! fewer prices than a few ticks (unless the fitted range is smaller) and never below 0. As both
//! are against the fitted range, the prices follow the bars while the plot pans, zooms its time or
//! gets new bars.

/// Fewest prices the plot shows against the fitted range.
pub const MIN_PRICE_ZOOM: f64 = 0.1;

/// Most prices the plot shows against the fitted range.
pub const MAX_PRICE_ZOOM: f64 = 10.0;

/// Pixels of a drag on the price axis that double or halve the prices shown.
pub const DOUBLING_PX: f64 = 100.0;

/// The prices the plot shows against the fitted range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PriceZoom {
    /// Prices shown against the fitted range: 1 fitted, below 1 fewer (zoomed in), above 1 more
    /// (zoomed out)
    factor: f64,
    /// How far the middle of the shown prices lies above the fitted range's middle, in fitted
    /// ranges (below it when negative); at most half the factor either way
    shift: f64,
}

impl Default for PriceZoom {
    /// Fitted and not moved.
    fn default() -> Self {
        Self {
            factor: 1.0,
            shift: 0.0,
        }
    }
}

impl PriceZoom {
    /// The factor on the fitted range.
    #[cfg(test)]
    pub fn factor(self) -> f64 {
        self.factor
    }

    /// The shift, in fitted ranges.
    #[cfg(test)]
    pub fn shift(self) -> f64 {
        self.shift
    }

    /// Whether the prices are moved up or down.
    #[cfg(test)]
    pub fn is_shifted(self) -> bool {
        self.shift != 0.0
    }

    /// The same zoom with the prices back at the fitted range's middle.
    pub fn unshifted(self) -> Self {
        Self { shift: 0.0, ..self }
    }

    /// The zoom after the pointer moved `dy` pixels down (up for a negative `dy`) in a drag that
    /// started in the `upper` half of the price axis (the lower half otherwise), kept from
    /// [`MIN_PRICE_ZOOM`] to [`MAX_PRICE_ZOOM`], the shift kept inside its limit. A `dy` that is
    /// not a number changes nothing.
    pub fn dragged(self, dy: f32, upper: bool) -> Self {
        let dy = f64::from(dy);
        if !dy.is_finite() {
            return self;
        }
        let away = if upper { -dy } else { dy };
        Self {
            factor: (self.factor * (-away / DOUBLING_PX).exp2()).clamp(MIN_PRICE_ZOOM, MAX_PRICE_ZOOM),
            ..self
        }
        .limited()
    }

    /// The zoom after a drag on a plot `height` pixels high moved the pointer `dy` pixels down (up
    /// for a negative `dy`): the prices move with it, inside the shift's limit. A `dy` that is not
    /// a number, or a height that is not positive, changes nothing.
    pub fn panned(self, dy: f32, height: f32) -> Self {
        let (dy, height) = (f64::from(dy), f64::from(height));
        if !dy.is_finite() || height.is_nan() || height <= 0.0 {
            return self;
        }
        Self {
            shift: self.shift + dy / height * self.factor,
            ..self
        }
        .limited()
    }

    /// The same zoom with its shift no more than half its factor either way.
    fn limited(self) -> Self {
        let most = self.factor / 2.0;
        Self {
            shift: self.shift.clamp(-most, most),
            ..self
        }
    }

    /// The prices the plot shows, bottom and top, for the fitted range `lo` to `hi`: the range
    /// times the factor around its middle moved by the shift, at least `min_range` (or the fitted
    /// range when that is smaller), moved up to start at 0 when it would reach below it.
    pub fn range(self, lo: f64, hi: f64, min_range: f64) -> (f64, f64) {
        let fitted = hi - lo;
        let shown = (fitted * self.factor).max(min_range.min(fitted));
        let bottom = (lo + hi) / 2.0 + self.shift * fitted - shown / 2.0;
        if bottom < 0.0 && lo >= 0.0 {
            (0.0, shown)
        } else {
            (bottom, bottom + shown)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn zoom(factor: f64, shift: f64) -> PriceZoom {
        PriceZoom { factor, shift }
    }

    #[test]
    fn a_drag_away_from_the_middle_zooms_in_and_towards_it_zooms_out() {
        let fitted = PriceZoom::default();
        assert_eq!(
            (fitted.factor(), fitted.shift(), fitted.is_shifted()),
            (1.0, 0.0, false)
        );
        // Upper half: up shows fewer prices, down more.
        assert!(close(fitted.dragged(-100.0, true).factor(), 0.5));
        assert!(close(fitted.dragged(100.0, true).factor(), 2.0));
        // Lower half: up shows more prices, down fewer.
        assert!(close(fitted.dragged(-100.0, false).factor(), 2.0));
        assert!(close(fitted.dragged(100.0, false).factor(), 0.5));
        // Frame by frame it adds up to the same, and back again is where it started.
        let steps = (0..10).fold(fitted, |z, _| z.dragged(-10.0, true));
        assert!(close(steps.factor(), 0.5));
        assert!(close(steps.dragged(100.0, true).factor(), 1.0));
        assert_eq!(fitted.dragged(0.0, true), fitted);
        assert_eq!(
            (fitted.dragged(f32::NAN, true), fitted.dragged(f32::INFINITY, false)),
            (fitted, fitted)
        );
    }

    #[test]
    fn the_zoom_stays_inside_its_limits_and_comes_back_at_once() {
        let fitted = PriceZoom::default();
        let tight = fitted.dragged(-10_000.0, true);
        let wide = fitted.dragged(10_000.0, true);
        assert_eq!((tight.factor(), wide.factor()), (MIN_PRICE_ZOOM, MAX_PRICE_ZOOM));
        // Past a limit, the way back starts at once.
        assert!(close(tight.dragged(100.0, true).factor(), MIN_PRICE_ZOOM * 2.0));
        assert!(close(wide.dragged(-100.0, true).factor(), MAX_PRICE_ZOOM / 2.0));
    }

    #[test]
    fn a_drag_on_the_plot_moves_the_prices_with_the_pointer() {
        let fitted = PriceZoom::default();
        // A quarter of the plot down shows prices a quarter of the shown range higher.
        assert_eq!(fitted.panned(50.0, 200.0), zoom(1.0, 0.25));
        assert_eq!(fitted.panned(-50.0, 200.0), zoom(1.0, -0.25));
        assert!(fitted.panned(50.0, 200.0).is_shifted());
        // Zoomed out, the same pixels move more prices.
        assert_eq!(zoom(2.0, 0.0).panned(50.0, 200.0), zoom(2.0, 0.5));
        // The middle of the fitted range stays on the plot.
        assert_eq!(
            (fitted.panned(1_000.0, 100.0), fitted.panned(-1_000.0, 100.0)),
            (zoom(1.0, 0.5), zoom(1.0, -0.5))
        );
        assert_eq!(zoom(4.0, 0.0).panned(1_000.0, 100.0), zoom(4.0, 2.0));
        // Nothing for what is not a number or a plot without height.
        assert_eq!(
            (
                fitted.panned(f32::NAN, 100.0),
                fitted.panned(10.0, 0.0),
                fitted.panned(10.0, f32::NAN)
            ),
            (fitted, fitted, fitted)
        );
        // Zooming in pulls the shift back to its limit; going back to the middle keeps the zoom.
        assert_eq!(zoom(2.0, 0.8).dragged(-100.0, true), zoom(1.0, 0.5));
        assert_eq!(zoom(2.0, -0.4).dragged(100.0, true), zoom(4.0, -0.4));
        assert_eq!(zoom(2.0, 0.8).unshifted(), zoom(2.0, 0.0));
    }

    #[test]
    fn the_range_grows_and_shrinks_around_its_middle() {
        let (lo, hi) = (1_690.0, 1_710.0);
        assert_eq!(
            PriceZoom::default().range(lo, hi, 0.05),
            (lo, hi),
            "fitted shows the fitted range"
        );
        assert_eq!(zoom(0.5, 0.0).range(lo, hi, 0.05), (1_695.0, 1_705.0));
        assert_eq!(zoom(2.0, 0.0).range(lo, hi, 0.05), (1_680.0, 1_720.0));
        // A few ticks at least, unless the fitted range is smaller.
        let (b, t) = zoom(0.1, 0.0).range(10.0, 10.2, 0.05);
        assert!(close(b, 10.075) && close(t, 10.125));
        assert_eq!(zoom(0.1, 0.0).range(10.0, 10.02, 0.05), (10.0, 10.02));
        assert_eq!(PriceZoom::default().range(10.0, 10.02, 0.05), (10.0, 10.02));
        // Never below 0: the range moves up instead.
        assert_eq!(zoom(10.0, 0.0).range(1.0, 3.0, 0.05), (0.0, 20.0));
    }

    #[test]
    fn the_shift_moves_the_range_in_fitted_ranges() {
        let (lo, hi) = (1_690.0, 1_710.0);
        assert_eq!(zoom(1.0, 0.25).range(lo, hi, 0.05), (1_695.0, 1_715.0));
        assert_eq!(zoom(1.0, -0.5).range(lo, hi, 0.05), (1_680.0, 1_700.0));
        assert_eq!(zoom(2.0, 0.5).range(lo, hi, 0.05), (1_690.0, 1_730.0));
        // Zooming keeps the moved middle where it is.
        let middle = |(b, t): (f64, f64)| (b + t) / 2.0;
        assert_eq!(
            middle(zoom(1.0, 0.25).range(lo, hi, 0.05)),
            middle(zoom(1.0, 0.25).dragged(100.0, true).range(lo, hi, 0.05))
        );
    }
}
