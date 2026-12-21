//! Local, reproducible comparison of two text inputs. No inference, provider
//! billing data, speculative conversation overhead, or assumed polling rate.
use crate::{monitor::State, progress::Progress, util, view::JobView};
use serde::Serialize;

pub fn status_text(
    state: State,
    title: &str,
    why: &str,
    progress: Option<&Progress>,
    last: Option<&str>,
) -> String {
    let mut s = format!("{}: {title} — {why}\n", state.tag());
    if let Some(p) = progress {
        s.push_str(&format!("progress: {}\n", p.summary()))
    }
    if let Some(line) = last {
        s.push_str(&format!("last line: {}\n", util::fit(line.trim(), 200)))
    }
    s
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Sample {
    pub lines: usize,
    pub log_tokens: usize,
    pub status_tokens: usize,
}
pub const CHECKS: [usize; 6] = [1, 2, 5, 12, 24, 60];

impl Sample {
    pub fn from_job(j: &JobView) -> Option<Self> {
        // Keep only complete lines and bound work on large or binary logs.
        let mut tail = Vec::new();
        let mut bytes = 0;
        for l in j.lines.iter().rev().take(100) {
            bytes += l.text.len() + 1;
            if bytes > 64 * 1024 {
                break;
            }
            tail.push(l.text.as_str());
        }
        tail.reverse();
        if tail.is_empty() || tail.iter().all(|l| l.trim().is_empty()) {
            return None;
        }
        let mut log = tail.join("\n");
        log.push('\n');
        let summary = status_text(
            j.state,
            &j.title,
            &j.why,
            j.progress.as_ref(),
            tail.last().copied(),
        );
        let tokenizer = tiktoken_rs::o200k_base_singleton();
        Some(Self {
            lines: tail.len(),
            log_tokens: tokenizer.encode_ordinary(&log).len(),
            status_tokens: tokenizer.encode_ordinary(&summary).len(),
        })
    }

    pub fn compare(&self, reads: usize, usd_per_million: Option<f64>) -> Comparison {
        let reads = reads.clamp(1, 10_000);
        let total = self.log_tokens as i64 * reads as i64;
        let difference = total - self.status_tokens as i64;
        Comparison {
            encoding: "o200k_base",
            sample: self.clone(),
            reads,
            difference,
            fewer_polls: reads - 1,
            percent: 100.0 * difference as f64 / total.max(1) as f64,
            usd_per_million,
            projected_usd: usd_per_million.map(|price| difference as f64 / 1_000_000.0 * price),
            basis: "Scenario only. Repeated reads of this same log sample vs one compact status. Input text only. Excludes tools, history, replies and caching.",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Comparison {
    pub encoding: &'static str,
    pub sample: Sample,
    pub reads: usize,
    pub difference: i64,
    pub fewer_polls: usize,
    pub percent: f64,
    pub usd_per_million: Option<f64>,
    pub projected_usd: Option<f64>,
    pub basis: &'static str,
}

impl Comparison {
    pub fn description(&self) -> String {
        if self.difference == 0 {
            return "Same input token count".into();
        }
        let direction = if self.difference >= 0 {
            "fewer"
        } else {
            "more"
        };
        format!(
            "{} {direction} input token{} ({:.1}%)",
            self.difference.abs(),
            if self.difference.abs() == 1 { "" } else { "s" },
            self.percent.abs()
        )
    }
    pub fn cost(&self) -> Option<String> {
        self.projected_usd
            .zip(self.usd_per_million)
            .map(|(usd, price)| {
                if usd == 0.0 {
                    return "No projected cost difference".into();
                }
                let direction = if usd > 0.0 { "less" } else { "more" };
                format!("~${:.6} {direction} at ${price}/M input tokens", usd.abs())
            })
    }
}

pub fn price(text: &str) -> Result<f64, String> {
    text.parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && *x >= 0.0 && *x <= 1_000_000.0)
        .ok_or_else(|| "enter a non-negative USD rate per million tokens".into())
}

pub fn configured_price() -> Option<f64> {
    std::env::var("VITALS_INPUT_USD_PER_MILLION")
        .ok()
        .and_then(|v| price(&v).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_logs_can_cost_more_and_prices_are_optional() {
        let sample = Sample {
            lines: 1,
            log_tokens: 5,
            status_tokens: 10,
        };
        let one = sample.compare(1, None);
        assert!(one.description().contains("5 more"));
        assert_eq!(one.projected_usd, None);
        let four = sample.compare(4, Some(2.0));
        assert_eq!(four.difference, 10);
        assert_eq!(four.fewer_polls, 3);
        assert_eq!(four.percent, 50.);
        assert_eq!(four.projected_usd, Some(0.00002));
        assert!(price("NaN").is_err() && price("-1").is_err());
    }
    #[test]
    fn tokenizes_visible_text_only_and_does_not_store_it() {
        let mut j = crate::demo::snapshot(1797641320).jobs.remove(0);
        j.lines.truncate(1);
        j.lines[0].text = "hello world".into();
        let sample = Sample::from_job(&j).unwrap();
        assert_eq!(sample.log_tokens, 3);
        assert!(!serde_json::to_string(&sample).unwrap().contains("hello"));
        j.lines.clear();
        assert!(Sample::from_job(&j).is_none());
    }
}
