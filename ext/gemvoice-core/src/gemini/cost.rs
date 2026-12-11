//! Token usage and the price of a request: $1.25 per million audio input
//! tokens and $7.50 per million text output tokens.

use serde::Serialize;

/// Prices in USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pricing {
    pub audio_in_per_million: f64,
    pub text_out_per_million: f64,
}

/// `gemini-transcribe-1` list prices.
pub const PRICING: Pricing = Pricing { audio_in_per_million: 1.25, text_out_per_million: 7.50 };

/// Audio tokens per second observed for 16 kHz speech; used only for the
/// estimate shown before a file is sent.
pub const AUDIO_TOKENS_PER_SECOND: f64 = 25.0;

/// Token counts from `usageMetadata`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// All input tokens (`promptTokenCount`).
    pub prompt_tokens: u64,
    /// Input tokens of the `AUDIO` modality (falls back to all input).
    pub audio_tokens: u64,
    /// Output tokens (`candidatesTokenCount`).
    pub output_tokens: u64,
}

impl Pricing {
    /// Price of `usage` in USD. Non-audio input is billed at the audio rate,
    /// the only input price the model lists.
    pub fn cost_usd(&self, usage: &Usage) -> f64 {
        let input = usage.prompt_tokens.max(usage.audio_tokens) as f64;
        input * self.audio_in_per_million / 1e6 + usage.output_tokens as f64 * self.text_out_per_million / 1e6
    }

    /// Rough price of `seconds` of audio with `output_tokens` of text.
    pub fn estimate_usd(&self, seconds: f64, output_tokens: u64) -> f64 {
        let audio = Usage {
            prompt_tokens: (seconds.max(0.0) * AUDIO_TOKENS_PER_SECOND).ceil() as u64,
            audio_tokens: 0,
            output_tokens,
        };
        self.cost_usd(&audio)
    }
}

/// Formats a USD amount with enough precision for fractions of a cent.
pub fn format_usd(amount: f64) -> String {
    if amount >= 0.01 { format!("${amount:.2}") } else { format!("${amount:.5}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn list_prices() {
        let usage = Usage { prompt_tokens: 1_000_000, audio_tokens: 1_000_000, output_tokens: 1_000_000 };
        assert!((PRICING.cost_usd(&usage) - 8.75).abs() < 1e-9);
        let small = Usage { prompt_tokens: 163, audio_tokens: 163, output_tokens: 11 };
        assert!((PRICING.cost_usd(&small) - (163.0 * 1.25 + 11.0 * 7.5) / 1e6).abs() < 1e-12);
        assert_eq!(format_usd(0.000286), "$0.00029");
        assert_eq!(format_usd(1.5), "$1.50");
    }

    proptest! {
        #[test]
        fn cost_is_monotonic(a in 0u64..10_000_000, b in 0u64..10_000_000, o in 0u64..1_000_000) {
            let lo = Usage { prompt_tokens: a.min(b), audio_tokens: a.min(b), output_tokens: o };
            let hi = Usage { prompt_tokens: a.max(b), audio_tokens: a.max(b), output_tokens: o + 1 };
            prop_assert!(PRICING.cost_usd(&lo) < PRICING.cost_usd(&hi));
            prop_assert!(PRICING.cost_usd(&lo) >= 0.0);
        }
    }
}
