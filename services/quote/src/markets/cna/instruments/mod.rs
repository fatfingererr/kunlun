//! The daily A-share instrument master (商品档): every trading day before the open the service
//! collects the listed shares of the configured boards with their names, statuses, base prices
//! and price limits, stores the day's version and announces it ([`kunlun_common::instrument`]).
//!
//! | Module | Contents |
//! |---|---|
//! | [`source`] | The source interfaces, raw rows, the request pace, the collections under a breaker |
//! | [`eastmoney`] | The list answer format; with the vendor feature, the source of Eastmoney's list endpoint, per board |
//! | `sina` | With the vendor feature: Sina's `hs_a` node list (limits computed by kunlun), and the industries of the shares from its tree of nodes |
//! | [`exdiv`] | The ex-dividend list format; with the vendor feature, the day's list from Eastmoney's data center |
//! | [`file`] | Recorded answers in `files_dir` (`source = "file"`, `exdiv = "file"`), in the list formats above, and recorded industries (`industries = "file"`) |
//! | [`normalize`] | Statuses, flags, base prices, limits, order sizes; the checks; the differences of a confirmation |
//! | [`job`] | [`job::InstrumentJob`]: the schedule (pre-open version, confirmation, retries until the deadline, catch-up at startup), one attempt, the reading of the industries, the push of each version |
//! | [`admin`] | `/admin/instruments*` of the admin interface |
//! | [`cli`] | `kunlun-quote instruments status\|show\|fetch` |
//!
//! The job runs only with `[markets.cna.instruments] enabled = true`. It writes the store's
//! primary database directly ([`crate::store::instruments`]); kunlun-data reads it from there
//! for the gateway and kunlun-system. Each publication goes to the subscribers that declare the
//! `instruments` feature as `MarketEvent::Instruments`; the gateway tells its clients.
//!
//! The requests to the sources have their own pace (`min_interval_ms`) and breaker
//! (`[markets.cna.instruments.breaker]`), apart from those of the bar sources; the scheduled
//! attempts (08:00, 09:20 by default) come before the first bar round of the day.
//!
//! The vendor sources (`eastmoney`, `sina`, the `eastmoney` ex-dividend list, the `sina`
//! industries) are compiled only
//! with the cargo feature `cn-vendor-sources` ([`crate::config::VENDOR_FEATURE`]); the `file`
//! sources work in every build.

pub mod admin;
pub mod cli;
pub mod eastmoney;
pub mod exdiv;
pub mod file;
pub mod job;
pub mod normalize;
#[cfg(feature = "cn-vendor-sources")]
pub mod sina;
pub mod source;

use std::sync::Arc;

use crate::config::{ExdivSourceKind, IndustrySourceKind, InstrumentSourceKind, QuoteConfig};
use source::{ExdivSource, IndustrySource, PageSource};

pub use job::{InstrumentJob, JobParts};

/// The sources of `[markets.cna.instruments]`.
pub struct Sources {
    /// Primary source.
    pub primary: Arc<dyn PageSource>,
    /// Fallback; `None` with `fallback = "none"`.
    pub fallback: Option<Arc<dyn PageSource>>,
    /// Ex-dividend list; `None` with `exdiv = "none"`.
    pub exdiv: Option<Arc<dyn ExdivSource>>,
    /// Industries; `None` with `industries = "none"`.
    pub industries: Option<Arc<dyn IndustrySource>>,
}

#[cfg(feature = "cn-vendor-sources")]
fn sina_node(cfg: &QuoteConfig) -> Result<sina::SinaNode, String> {
    let inst = &cfg.markets.cna.instruments;
    sina::SinaNode::new(
        &inst.sina.node_url,
        &cfg.markets.cna.source.user_agent,
        &inst.sina.referer,
        inst.request_timeout_ms,
        &inst.breaker.block_statuses,
    )
}

fn page_source(cfg: &QuoteConfig, kind: InstrumentSourceKind) -> Result<Option<Arc<dyn PageSource>>, String> {
    #[cfg(feature = "cn-vendor-sources")]
    let (inst, ua) = (&cfg.markets.cna.instruments, &cfg.markets.cna.source.user_agent);
    Ok(match kind {
        #[cfg(feature = "cn-vendor-sources")]
        InstrumentSourceKind::Eastmoney => Some(Arc::new(eastmoney::EastmoneyClist::new(
            &inst.eastmoney.clist_url,
            ua,
            &inst.eastmoney.referer,
            inst.request_timeout_ms,
            &inst.breaker.block_statuses,
        )?)),
        #[cfg(feature = "cn-vendor-sources")]
        InstrumentSourceKind::Sina => Some(Arc::new(sina_node(cfg)?)),
        #[cfg(not(feature = "cn-vendor-sources"))]
        InstrumentSourceKind::Eastmoney | InstrumentSourceKind::Sina => {
            // `require_sources` refuses these sources in this build; kept for an exhaustive match.
            return Err(format!(
                "the {} source needs the cargo feature {}",
                kind.as_str(),
                crate::config::VENDOR_FEATURE
            ));
        }
        InstrumentSourceKind::File => Some(Arc::new(file::FileClist::new(cfg.instruments_dir()))),
        InstrumentSourceKind::None => None,
    })
}

/// Build the sources the configuration names; makes no request. A vendor source in a build
/// without the cargo feature `cn-vendor-sources`, or one without its endpoint, is an error that
/// names what to set.
pub fn build_sources(cfg: &QuoteConfig) -> Result<Sources, String> {
    let inst = &cfg.markets.cna.instruments;
    inst.require_sources()?;
    let primary = page_source(cfg, inst.source)?.ok_or("[markets.cna.instruments] source must not be none")?;
    let fallback = page_source(cfg, inst.fallback)?;
    let exdiv: Option<Arc<dyn ExdivSource>> = match inst.exdiv {
        #[cfg(feature = "cn-vendor-sources")]
        ExdivSourceKind::Eastmoney => Some(Arc::new(exdiv::EastmoneyExdiv::new(
            &inst.eastmoney.exdiv_url,
            &cfg.markets.cna.source.user_agent,
            &inst.eastmoney.exdiv_referer,
            inst.request_timeout_ms,
        )?)),
        #[cfg(not(feature = "cn-vendor-sources"))]
        ExdivSourceKind::Eastmoney => {
            return Err(format!(
                "the eastmoney ex-dividend source needs the cargo feature {}",
                crate::config::VENDOR_FEATURE
            ));
        }
        ExdivSourceKind::File => Some(Arc::new(file::FileExdiv::new(cfg.instruments_dir()))),
        ExdivSourceKind::None => None,
    };
    let industries: Option<Arc<dyn IndustrySource>> = match inst.industries {
        #[cfg(feature = "cn-vendor-sources")]
        IndustrySourceKind::Sina => Some(Arc::new(sina::SinaIndustries::new(
            sina_node(cfg)?,
            &inst.sina.tree_url,
        ))),
        #[cfg(not(feature = "cn-vendor-sources"))]
        IndustrySourceKind::Sina => {
            return Err(format!(
                "the sina industries need the cargo feature {}",
                crate::config::VENDOR_FEATURE
            ));
        }
        IndustrySourceKind::File => Some(Arc::new(file::FileIndustries::new(cfg.instruments_dir()))),
        IndustrySourceKind::None => None,
    };
    Ok(Sources {
        primary,
        fallback,
        exdiv,
        industries,
    })
}
