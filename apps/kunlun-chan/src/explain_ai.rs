//! The source of scripts that asks the model.
//!
//! The prompt is made from what the stage gathered ([`ScriptRequest`]), asked of the brain as a
//! conversation of its own, and the text that comes back is read and checked against the sheet. A
//! script that qualifies gives the steps, with a drawing added for every price it says and did not
//! draw. Anything else (nothing is connected, the model failed or
//! took too long, too little of the script was good) gives the steps cut out of the reply's own
//! text, with the reason as a plain sentence to say first, so that the player is never left with
//! nothing. What was dropped on the way is logged by name and count only, with the seconds waited.

use kunlun_trading_app::model::timefmt::now_us;

use crate::brain::{Brain, ExplainFail, ExplainResult};
use crate::chan::explain::annotate::{annotate, Facts};
use crate::chan::explain::check::{self, Checked};
use crate::chan::explain::{local, prompt, Source, Step};
use crate::explain_stage::{ScriptAnswer, ScriptRequest, ScriptSource};
use crate::i18n::{named, ZH};

/// Why the model's script is not the one played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// Nothing is connected
    Offline,
    /// It took longer than the limit
    Timeout,
    /// It failed, or was stopped by someone else
    Failed,
    /// Too few sentences of it were good
    Unusable,
}

impl Why {
    fn name(self) -> &'static str {
        match self {
            Why::Offline => "offline",
            Why::Timeout => "timeout",
            Why::Failed => "failed",
            Why::Unusable => "unusable",
        }
    }

    /// What she says first, in her voice.
    fn sentence(self) -> String {
        let text = match self {
            Why::Offline => ZH.explain_why_offline,
            Why::Timeout => ZH.explain_why_timeout,
            Why::Failed => ZH.explain_why_failed,
            Why::Unusable => ZH.explain_why_unusable,
        };
        named(text).into_owned()
    }
}

/// The request that is open.
struct Open {
    request: ScriptRequest,
    /// The brain's number of the request; none when the answer was known at once
    brain_id: Option<u64>,
    /// When it was asked, in microseconds
    asked_us: u64,
    /// The answer, when it was known at once
    ready: Option<ScriptAnswer>,
}

/// Asks the model for the script, and falls back to the reply's own text.
#[derive(Default)]
pub struct AiSource {
    open: Option<Open>,
}

/// The steps cut out of the reply, with the reason to say first.
fn fallback(request: &ScriptRequest, why: Why, waited_s: u64) -> ScriptAnswer {
    tracing::info!("chan.explain: script.local reason={} waited_s={waited_s}", why.name());
    let steps: Vec<Step> = local::steps(&local::Input {
        reply: &request.reply,
        player: &request.player,
        vocabulary: &request.vocabulary,
        sheet: &request.sheet,
        last_prices: &request.last_prices,
    });
    ScriptAnswer::Ready {
        source: Source::Local,
        steps,
        notice: Some(why.sentence()),
    }
}

/// What the model's answer comes to: its steps when enough of the script holds, else the fallback.
fn judge(request: &ScriptRequest, result: ExplainResult, waited_s: u64) -> ScriptAnswer {
    let text = match result {
        Ok(text) => text,
        Err(ExplainFail::NotConnected) => return fallback(request, Why::Offline, waited_s),
        Err(ExplainFail::Timeout) => return fallback(request, Why::Timeout, waited_s),
        Err(ExplainFail::Cancelled | ExplainFail::Failed(_)) => return fallback(request, Why::Failed, waited_s),
    };
    let Checked { steps, report } = check::check_text(
        &text,
        &check::Context {
            sheet: &request.sheet,
            reply: &request.reply,
            player: &request.player,
        },
    );
    let qualifies = steps.len() >= crate::chan::explain::STEPS_MIN;
    let drawn: usize = steps.iter().map(|s| s.draws.len()).sum();
    let (steps, added) = annotate(
        steps,
        &Facts {
            sheet: &request.sheet,
            reply: &request.reply,
            player: &request.player,
            last_prices: &request.last_prices,
        },
    );
    tracing::info!(
        "chan.explain: script.checked waited_s={waited_s} steps={} qualifies={qualifies} drawn={drawn} added={added} {}",
        steps.len(),
        report.log_text()
    );
    if !qualifies {
        return fallback(request, Why::Unusable, waited_s);
    }
    ScriptAnswer::Ready {
        source: Source::Ai,
        steps,
        notice: None,
    }
}

impl ScriptSource for AiSource {
    fn ask(&mut self, brain: &mut Brain, request: ScriptRequest) {
        self.cancel(brain);
        let asked_us = now_us();
        let text = prompt::build(&prompt::Input {
            reply: &request.reply,
            reply_us: request.reply_us,
            player: &request.player,
            sheet: &request.sheet,
            named: request.named.len(),
            chart: request.chart.as_deref(),
            now_us: request.wall_us,
            last_prices: &request.last_prices,
            known: &request.known,
            user_md: &request.user_md,
            length: request.length,
            style: &prompt::Style::with(&request.style_md),
        });
        let brain_id = brain.explain(text, request.effort);
        let ready = brain_id.is_none().then(|| fallback(&request, Why::Offline, 0));
        self.open = Some(Open {
            request,
            brain_id,
            asked_us,
            ready,
        });
    }

    fn poll(&mut self, brain: &mut Brain, reply_us: u64) -> ScriptAnswer {
        let Some(open) = self.open.as_mut().filter(|o| o.request.reply_us == reply_us) else {
            return ScriptAnswer::Waiting;
        };
        if let Some(answer) = open.ready.take() {
            self.open = None;
            return answer;
        }
        let Some(result) = open.brain_id.and_then(|id| brain.take_explain(id)) else {
            return ScriptAnswer::Waiting;
        };
        let waited_s = now_us().saturating_sub(open.asked_us) / 1_000_000;
        let answer = judge(&open.request, result, waited_s);
        self.open = None;
        answer
    }

    fn cancel(&mut self, brain: &mut Brain) {
        if let Some(open) = self.open.take() {
            if let Some(id) = open.brain_id {
                brain.cancel_explain(id);
                let waited_s = now_us().saturating_sub(open.asked_us) / 1_000_000;
                tracing::info!("chan.explain: script.cancelled waited_s={waited_s}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::errors::ErrorClass;
    use crate::brain::Effort;
    use crate::chan::explain::mention::Vocabulary;
    use crate::chan::explain::sheet::{Fact, Sheet, SymbolSheet};

    fn request(reply: &str) -> ScriptRequest {
        ScriptRequest {
            reply_us: 9,
            reply: reply.to_string(),
            player: String::new(),
            vocabulary: Vocabulary::default(),
            sheet: Sheet::default(),
            last_prices: Vec::new(),
            named: Vec::new(),
            chart: None,
            wall_us: 0,
            known: Vec::new(),
            user_md: String::new(),
            style_md: String::new(),
            length: prompt::Length::Normal,
            effort: Effort::High,
        }
    }

    const REPLY: &str = "先看量。再看价。最后说结论。";

    fn ready(answer: ScriptAnswer) -> (Source, Vec<String>, Option<String>) {
        let ScriptAnswer::Ready { source, steps, notice } = answer else {
            panic!("an answer was expected");
        };
        (source, steps.into_iter().map(|s| s.say).collect(), notice)
    }

    #[test]
    fn a_script_with_enough_good_sentences_gives_its_steps_and_no_notice() {
        let text = "说 先看结论，量比昨天大。\n说 买方愿意在更高的价格成交。\n说 所以接下来看它守不守得住。\n";
        let (source, says, notice) = ready(judge(&request(REPLY), Ok(text.to_string()), 12));
        assert_eq!(source, Source::Ai);
        assert_eq!(says.len(), 3);
        assert_eq!(says[0], "先看结论，量比昨天大。");
        assert_eq!(notice, None);
    }

    #[test]
    fn a_price_the_script_says_and_does_not_draw_gets_its_drawing() {
        let price = |text: &str| text.parse::<kunlun_client::Price>().unwrap();
        let mut request = request("历史最大量段的 POC 在 45.10。等放量站上 46.00 再说。");
        request.sheet.symbols.push(SymbolSheet {
            symbol: "600036".to_string(),
            name: None,
            day: 20261209,
            today: (1, 2),
            keys: vec![(
                "NOW".to_string(),
                Fact::Price {
                    price: price("44.48"),
                    time_us: None,
                    what: String::new(),
                },
            )],
        });
        let text = "看 600036\n说 先说结论，上面有人在卖。\n说 你看 45.10，量都堆在这里。\n说 站上 46.00 才算数。\n画 线 46.00 ｜突破位｜压力\n";
        let ScriptAnswer::Ready { source, steps, .. } = judge(&request, Ok(text.to_string()), 5) else {
            panic!("an answer was expected");
        };
        assert_eq!(source, Source::Ai);
        let names: Vec<Vec<&str>> = steps
            .iter()
            .map(|s| s.draws.iter().map(|d| d.name.as_str()).collect())
            .collect();
        assert_eq!(names, [vec![], vec!["历史POC"], vec!["突破位"]]);
    }

    #[test]
    fn a_script_with_too_few_good_sentences_is_the_replys_own_words_with_the_reason() {
        // Two good sentences and one with a key the sheet does not have: two are left.
        let text = "说 先看结论。\n说 价位在 {P0}。\n说 最后一句。\n";
        let (source, says, notice) = ready(judge(&request(REPLY), Ok(text.to_string()), 3));
        assert_eq!(source, Source::Local);
        assert_eq!(says, ["先看量", "再看价", "最后说结论"]);
        assert_eq!(notice, Some(named(ZH.explain_why_unusable).into_owned()));
        // Nothing but chatter is no script at all.
        let (source, _, notice) = ready(judge(&request(REPLY), Ok("好的，我来写。".to_string()), 3));
        assert_eq!(source, Source::Local);
        assert_eq!(notice, Some(named(ZH.explain_why_unusable).into_owned()));
    }

    #[test]
    fn every_way_the_model_can_fail_has_its_own_reason_in_her_voice() {
        for (fail, reason) in [
            (ExplainFail::NotConnected, ZH.explain_why_offline),
            (ExplainFail::Timeout, ZH.explain_why_timeout),
            (ExplainFail::Failed(ErrorClass::Unknown), ZH.explain_why_failed),
            (ExplainFail::Cancelled, ZH.explain_why_failed),
        ] {
            let (source, says, notice) = ready(judge(&request(REPLY), Err(fail), 1));
            assert_eq!(source, Source::Local, "{fail:?}");
            assert_eq!(says.len(), 3, "the reply's own sentences");
            assert_eq!(notice, Some(named(reason).into_owned()), "{fail:?}");
        }
    }

    #[test]
    fn nothing_is_asked_when_nothing_is_connected_and_a_cancel_forgets_the_request() {
        let mut brain = Brain::new(std::sync::Arc::new(|| {}));
        let mut source = AiSource::default();
        assert_eq!(source.poll(&mut brain, 9), ScriptAnswer::Waiting, "nothing asked yet");
        source.ask(&mut brain, request(REPLY));
        // The brain is not connected: the answer is the reply's words at once, with the reason.
        let (kind, _, notice) = ready(source.poll(&mut brain, 9));
        assert_eq!(kind, Source::Local);
        assert_eq!(notice, Some(named(ZH.explain_why_offline).into_owned()));
        assert_eq!(
            source.poll(&mut brain, 9),
            ScriptAnswer::Waiting,
            "an answer is given once"
        );
        source.ask(&mut brain, request(REPLY));
        source.cancel(&mut brain);
        assert_eq!(source.poll(&mut brain, 9), ScriptAnswer::Waiting);
    }
}
