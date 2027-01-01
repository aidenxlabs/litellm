//! The list prices of vendors with a site outside mainland China, copied from the vendor's price
//! page (appendices A and B of the design of 2026-12-30) and compared with the catalog rate by
//! rate. A table holds the numbers as the page prints them, so it can be read next to the page.
//!
//! The table of videos is the exception: the page prices a million tokens, the table holds what a
//! second costs. A second of a 16:9 video is width x height x 24 / 1024 tokens, in the pixels the
//! page gives for the model and the resolution, so its rate is width x height x 24 / 1024 x
//! dollars a million tokens / 1,000,000, rounded to six decimals.

use litellm_domain::cost::meter::*;
use litellm_domain::cost::price::*;
use litellm_domain::money::{Quantity, UnitPrice};
use litellm_domain::usage::{ImageSize, Usage, VideoResolution};
use serde_json::{Value, json};

use super::cost_apply::{AT_PEAK, cost, ctx};
use super::cost_lower::{CACHE_READ, TEXT_IN, TEXT_OUT, catalog, dec, lowered, over};

/// Dollars a million text tokens: input, cached input, output.
type Text = [&'static str; 3];
/// Dollars a million audio tokens: input, cached input.
type Audio = [&'static str; 2];
type Rate = (Meter, Band, UnitPrice);

const AUDIO_IN: Meter = Meter::Input(InputUnit::Token(TokenKind::Audio));
const CACHED_AUDIO: Meter = Meter::CacheRead {
    kind: TokenKind::Audio,
    mode: CacheReadMode::Implicit,
};

struct Language {
    model: &'static str,
    text: Text,
    off_peak: Option<Text>,
    /// The text rates of a prompt above 128K tokens.
    long: Option<Text>,
    /// The audio rates up to 128K tokens of prompt, and above.
    audio: Option<[Audio; 2]>,
}

const fn language(model: &'static str, text: Text) -> Language {
    Language {
        model,
        text,
        off_peak: None,
        long: None,
        audio: None,
    }
}

fn each(dollars: &str) -> UnitPrice {
    UnitPrice::new(dec(dollars)).unwrap()
}

fn per_million(dollars: &str) -> UnitPrice {
    UnitPrice::new(dec(dollars) * dec("0.000001")).unwrap()
}

fn text_rates(band: Band, [input, cached, output]: Text) -> [Rate; 3] {
    [
        (TEXT_IN, band, per_million(input)),
        (CACHE_READ, band, per_million(cached)),
        (TEXT_OUT, band, per_million(output)),
    ]
}

fn language_rates(row: &Language) -> Vec<Rate> {
    let long = over(128_000);
    let mut rates = Vec::from(text_rates(Band::Base, row.text));
    rates.extend(row.long.into_iter().flat_map(|text| text_rates(long, text)));
    for (band, [input, cached]) in [Band::Base, long]
        .into_iter()
        .zip(row.audio.iter().flatten())
    {
        rates.push((AUDIO_IN, band, per_million(input)));
        rates.push((CACHED_AUDIO, band, per_million(cached)));
    }
    rates
}

/// The catalog entry `name` has exactly these rates: one more, one fewer or one off fails. The
/// off-peak hours are not compared here.
fn assert_rates(name: &str, rates: Vec<Rate>, off_peak: Option<Text>) {
    let prices = lowered(name).prices;
    let rates = rates
        .into_iter()
        .map(|(meter, band, rate)| {
            let when = When {
                band,
                ..When::default()
            };
            (Price::online(meter, when), rate)
        })
        .collect();
    let off_peak = off_peak.map(|[input, cached, output]| {
        let hours = prices.off_peak().expect("off-peak hours").schedule();
        let rates = OffPeakRates {
            input: Some(per_million(input)),
            cache_read: Some(per_million(cached)),
            output: Some(per_million(output)),
            ..OffPeakRates::default()
        };
        OffPeak::new(hours.clone(), rates).unwrap()
    });
    let page = Prices::new(rates, off_peak, prices.billing(), None);
    assert_eq!(prices, page, "{name}");
}

fn rows_with_provider(provider: &str) -> Vec<&'static str> {
    catalog()
        .iter()
        .filter(|(_, entry)| entry["litellm_provider"] == provider)
        .map(|(name, _)| name.as_str())
        .collect()
}

/// The `supports_*` keys of an entry that are true, and no other `supports_*` key is stated.
fn capabilities(entry: &Value) -> Vec<&str> {
    let stated = entry.as_object().unwrap().iter();
    stated
        .filter_map(|(key, value)| Some((key.strip_prefix("supports_")?, value)))
        .map(|(capability, value)| {
            assert_eq!(value, &json!(true), "{capability}");
            capability
        })
        .collect()
}

fn cache_write(ttl: CacheTtl) -> Meter {
    Meter::CacheWrite {
        kind: TokenKind::Text,
        ttl,
    }
}

/// What each token of `meter` is billed at in a call with a prompt of `prompt_tokens`.
fn rate_at(prices: &Prices, meter: &Meter, prompt_tokens: u64) -> UnitPrice {
    let band = prices.band(RateTier::Standard, prompt_tokens);
    let at = jiff::Timestamp::UNIX_EPOCH;
    let billed = prices.billed_rate(meter, Channel::Online, RateTier::Standard, band, at);
    billed.unwrap().price
}

/// The entry `name` is billed at `peak` on Monday to Friday, 09:00-12:00 and 14:00-18:00 in
/// UTC+8, and at `off_peak` at any other time. Every minute of a week, so a window read on the UTC
/// calendar or cut an hour short is seen.
fn assert_peak_is_the_office_hours_of_beijing(name: &str, peak: Text, off_peak: Text) {
    let monday: jiff::Timestamp = "2026-11-01T16:00:00Z".parse().unwrap();
    let prices = lowered(name).prices;
    for minute in 0..7 * 24 * 60 {
        let at = monday + jiff::SignedDuration::from_mins(minute);
        let (day, hour) = (minute / (24 * 60), minute / 60 % 24);
        let working = day < 5 && matches!(hour, 9..12 | 14..18);
        let page = text_rates(Band::Base, if working { peak } else { off_peak });
        for (meter, band, rate) in page {
            let billed = prices.billed_rate(&meter, Channel::Online, RateTier::Standard, band, at);
            assert_eq!(billed.unwrap().price, rate, "{name} {at} {meter:?}");
        }
    }
}

/// The chat entry `name` states these limits (input, output), endpoints and capabilities, and no
/// other capability.
fn assert_chat_row(name: &str, limits: [u64; 2], endpoints: &[&str], mut expected: Vec<&str>) {
    let entry = &catalog()[name];
    assert_eq!(entry["mode"], "chat", "{name}");
    let stated = [&entry["max_input_tokens"], &entry["max_output_tokens"]];
    assert_eq!(stated, [&json!(limits[0]), &json!(limits[1])], "{name}");
    assert_eq!(entry["supported_endpoints"], json!(endpoints), "{name}");
    let mut found = capabilities(entry);
    found.sort_unstable();
    expected.sort_unstable();
    assert_eq!(found, expected, "{name}");
}

const BYTEPLUS_LANGUAGE: [Language; 17] = {
    const DEEPSEEK_FLASH: Language = Language {
        off_peak: Some(["0.15", "0.003", "0.60"]),
        ..language("", ["0.30", "0.006", "1.20"])
    };
    const DEEPSEEK_FLASH_ECONOMY: Language = Language {
        off_peak: Some(["0.12", "0.002", "0.48"]),
        ..language("", ["0.24", "0.005", "0.96"])
    };
    const SEED_PRO: Language = Language {
        long: Some(["1.00", "0.20", "6.00"]),
        ..language("", ["0.50", "0.10", "3.00"])
    };
    [
        language("dola-seed-2-1-turbo-260628", ["0.50", "0.10", "2.50"]),
        Language {
            long: Some(["0.50", "0.10", "4.00"]),
            audio: Some([["3.75", "0.75"], ["7.50", "1.50"]]),
            ..language("seed-2-0-lite-260428", ["0.25", "0.05", "2.00"])
        },
        Language {
            long: Some(["0.20", "0.04", "0.80"]),
            audio: Some([["1.50", "0.30"], ["3.00", "0.60"]]),
            ..language("seed-2-0-mini-260428", ["0.10", "0.02", "0.40"])
        },
        Language {
            model: "seed-2-0-pro-260328",
            ..SEED_PRO
        },
        Language {
            model: "seed-2-0-code-preview-260328",
            ..SEED_PRO
        },
        Language {
            model: "deepseek-v4-1-flash-261214",
            ..DEEPSEEK_FLASH
        },
        Language {
            model: "deepseek-v4-1-flash-261017",
            ..DEEPSEEK_FLASH
        },
        Language {
            model: "deepseek-v4-1-flash-260910",
            ..DEEPSEEK_FLASH
        },
        Language {
            model: "deepseek-v4-1-flash-economy-261214",
            ..DEEPSEEK_FLASH_ECONOMY
        },
        Language {
            model: "deepseek-v4-1-flash-economy-261017",
            ..DEEPSEEK_FLASH_ECONOMY
        },
        language("deepseek-v4-pro-ga-260813", ["1.32", "0.044", "3.96"]),
        language("deepseek-v4-pro-260425", ["1.32", "0.044", "3.96"]),
        language("deepseek-v4-flash-ga-260731", ["0.44", "0.014", "1.32"]),
        language("deepseek-v4-flash-260425", ["0.44", "0.014", "1.32"]),
        language("glm-5-4-261123", ["1.40", "0.26", "4.40"]),
        language("glm-5-2-260617", ["1.40", "0.26", "4.40"]),
        language("glm-5-3-flash-260828", ["0.15", "0.03", "0.50"]),
    ]
};

/// Dollars an image: every size without a rate of its own, the sizes with one, an input image.
type Image = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
);

const BYTEPLUS_IMAGE: [Image; 7] = [
    ("seedream-4-5-251128", "0.04", &[], "0"),
    ("seedream-4-0-250828", "0.03", &[], "0"),
    ("seedream-5-0-lite-260128", "0.035", &[], "0"),
    ("dola-seedream-5-0-flash-260915", "0.018", &[], "0"),
    ("seededit-3-0-i2i-250628", "0.03", &[], "0"),
    (
        "dola-seedream-5-5-261028",
        "0.079",
        &[("1.5K", "0.020"), ("2K", "0.035")],
        "0.008",
    ),
    (
        "dola-seedream-5-0-pro-260628",
        "0.090",
        &[("1.5K", "0.045"), ("2K", "0.090")],
        "0.003",
    ),
];

/// Dollars a second at each resolution the model renders. The dearest is also the rate of a video
/// that names no resolution.
type Video = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
);

const BYTEPLUS_VIDEO: [Video; 9] = [
    (
        "dreamina-seedance-2-6-261215",
        &[("720p", "0.25272"), ("1080p", "0.62208")],
        "0.62208",
    ),
    (
        "dreamina-seedance-2-6-flash-261215",
        &[
            ("480p", "0.049959"),
            ("720p", "0.10152"),
            ("1080p", "0.20412"),
        ],
        "0.20412",
    ),
    (
        "dreamina-seedance-2-5-260628",
        &[
            ("480p", "0.1028"),
            ("720p", "0.23112"),
            ("1080p", "0.56862"),
        ],
        "0.56862",
    ),
    (
        "dreamina-seedance-2-5-flash-261115",
        &[("480p", "0.067253"), ("720p", "0.1512")],
        "0.1512",
    ),
    (
        "dreamina-seedance-2-0-260128",
        &[
            ("480p", "0.070308"),
            ("720p", "0.1512"),
            ("1080p", "0.37422"),
        ],
        "0.37422",
    ),
    (
        "dreamina-seedance-2-0-fast-260128",
        &[("480p", "0.056246"), ("720p", "0.12096")],
        "0.12096",
    ),
    (
        "dreamina-seedance-2-0-mini-260615",
        &[("480p", "0.035154"), ("720p", "0.0756")],
        "0.0756",
    ),
    (
        "seedance-1-0-pro-250528",
        &[("480p", "0.0243"), ("720p", "0.05148"), ("1080p", "0.1224")],
        "0.1224",
    ),
    (
        "seedance-1-0-pro-fast-251015",
        &[
            ("480p", "0.00972"),
            ("720p", "0.020592"),
            ("1080p", "0.04896"),
        ],
        "0.04896",
    ),
];

#[test]
fn byteplus_prices_match_the_official_page() {
    assert_eq!(rows_with_provider("byteplus").len(), 33);
    for row in &BYTEPLUS_LANGUAGE {
        let name = format!("byteplus/{}", row.model);
        assert_rates(&name, language_rates(row), row.off_peak);
    }
    for (model, dollars, sizes, input) in BYTEPLUS_IMAGE {
        let output = |size| Meter::Output(OutputUnit::Image(size));
        let mut rates = vec![
            (output(None), Band::Base, each(dollars)),
            (Meter::Input(InputUnit::Image), Band::Base, each(input)),
        ];
        for (size, dollars) in sizes {
            let size = Some(ImageSize::new(size));
            rates.push((output(size), Band::Base, each(dollars)));
        }
        assert_rates(&format!("byteplus/{model}"), rates, None);
    }
    for (model, resolutions, dearest) in BYTEPLUS_VIDEO {
        let output = |resolution| Meter::Output(OutputUnit::VideoSecond(resolution));
        let mut rates = vec![(output(None), Band::Base, each(dearest))];
        for (resolution, dollars) in resolutions {
            let resolution = Some(VideoResolution::new(resolution));
            rates.push((output(resolution), Band::Base, each(dollars)));
        }
        assert_rates(&format!("byteplus/{model}"), rates, None);
    }
}

/// The page: "Peak hours: (UTC+8) Monday to Friday, 09:00-12:00 and 14:00-18:00".
#[test]
fn byteplus_peak_hours_are_the_office_hours_of_beijing() {
    let mut priced = 0;
    for row in &BYTEPLUS_LANGUAGE {
        let Some(off_peak) = row.off_peak else {
            continue;
        };
        priced += 1;
        let name = format!("byteplus/{}", row.model);
        assert_peak_is_the_office_hours_of_beijing(&name, row.text, off_peak);
    }
    assert_eq!(priced, 5);
    // The same in UTC, as a reader of the catalog would check it.
    let flash = lowered("byteplus/deepseek-v4-1-flash-261214").prices;
    for (at, dollars) in [
        ("2026-11-02T02:00:00Z", "0.30"),
        ("2026-11-02T05:00:00Z", "0.15"),
        ("2026-11-07T02:00:00Z", "0.15"),
    ] {
        let at: jiff::Timestamp = at.parse().unwrap();
        let billed = flash.billed_rate(
            &TEXT_IN,
            Channel::Online,
            RateTier::Standard,
            Band::Base,
            at,
        );
        assert_eq!(billed.unwrap().price, per_million(dollars), "{at}");
    }
}

#[test]
fn byteplus_bills_the_whole_call_at_the_second_band_above_128k_tokens() {
    let prices = lowered("byteplus/seed-2-0-lite-260428").prices;
    for (meter, up_to, above) in [
        (TEXT_IN, "0.25", "0.50"),
        (CACHE_READ, "0.05", "0.10"),
        (TEXT_OUT, "2.00", "4.00"),
        (AUDIO_IN, "3.75", "7.50"),
        (CACHED_AUDIO, "0.75", "1.50"),
    ] {
        let rate = |prompt_tokens| rate_at(&prices, &meter, prompt_tokens);
        assert_eq!(rate(128_000), per_million(up_to), "{meter:?}");
        assert_eq!(rate(128_001), per_million(above), "{meter:?}");
    }
}

/// The endpoints of a model whose chat, Responses and Messages the vendor serves itself.
const NATIVE_RESPONSES: [&str; 3] = ["/v1/chat/completions", "/v1/responses", "/v1/messages"];

/// What the vendor's model list states of each language model; 1K is 1000 tokens. The page of the
/// chat API caps an output at 65536 tokens and gives DeepSeek V4.1 Flash a default of 131072, below
/// what the model list says, so the catalog holds the lower number.
#[test]
fn byteplus_language_models_state_their_limits_and_capabilities() {
    let mut stated = 0;
    for (models, input, output, extra) in [
        (
            &["dola-seed-2-1-turbo-260628"][..],
            256_000,
            65_536,
            &["reasoning", "response_schema", "vision"][..],
        ),
        (
            &["seed-2-0-lite-260428", "seed-2-0-mini-260428"],
            224_000,
            65_536,
            &["audio_input", "reasoning", "response_schema", "vision"],
        ),
        (
            &["seed-2-0-pro-260328", "seed-2-0-code-preview-260328"],
            224_000,
            65_536,
            &["reasoning", "vision"],
        ),
        (
            &[
                "deepseek-v4-1-flash-261214",
                "deepseek-v4-1-flash-261017",
                "deepseek-v4-1-flash-260910",
                "deepseek-v4-1-flash-economy-261214",
                "deepseek-v4-1-flash-economy-261017",
            ],
            1_024_000,
            131_072,
            &["reasoning", "response_schema", "vision"],
        ),
        (
            &["deepseek-v4-pro-ga-260813", "deepseek-v4-flash-ga-260731"],
            1_024_000,
            65_536,
            &["reasoning", "response_schema"],
        ),
        (
            &["deepseek-v4-pro-260425", "deepseek-v4-flash-260425"],
            1_024_000,
            65_536,
            &["reasoning"],
        ),
        (
            &["glm-5-4-261123"],
            1_024_000,
            65_536,
            &["reasoning", "response_schema", "vision"],
        ),
        (
            &["glm-5-3-flash-260828"],
            1_024_000,
            65_536,
            &["reasoning", "vision"],
        ),
        (
            &["glm-5-2-260617"],
            1_024_000,
            65_536,
            &["reasoning", "response_schema"],
        ),
    ] {
        let mut expected = Vec::from(extra);
        expected.extend([
            "function_calling",
            "native_streaming",
            "prompt_caching",
            "system_messages",
        ]);
        for model in models {
            stated += 1;
            assert_chat_row(
                &format!("byteplus/{model}"),
                [input, output],
                &NATIVE_RESPONSES,
                expected.clone(),
            );
        }
    }
    assert_eq!(stated, BYTEPLUS_LANGUAGE.len());
}

#[test]
fn byteplus_media_models_state_the_endpoints_that_serve_them() {
    for (model, ..) in BYTEPLUS_IMAGE {
        let entry = &catalog()[&format!("byteplus/{model}")];
        // The page of SeedEdit describes edits of an image alone.
        let (mode, endpoints) = if model == "seededit-3-0-i2i-250628" {
            ("image_edit", json!(["/v1/images/edits"]))
        } else {
            (
                "image_generation",
                json!(["/v1/images/generations", "/v1/images/edits"]),
            )
        };
        assert_eq!(entry["mode"], mode, "{model}");
        assert_eq!(entry["supported_endpoints"], endpoints, "{model}");
    }
    for (model, ..) in BYTEPLUS_VIDEO {
        let entry = &catalog()[&format!("byteplus/{model}")];
        assert_eq!(entry["mode"], "video_generation", "{model}");
        assert_eq!(entry["supported_endpoints"], json!(["/v1/videos"]));
    }
}

const TENCENT_LANGUAGE: [Language; 20] = {
    const DEEPSEEK_FLASH: Language = Language {
        off_peak: Some(["0.15", "0.003", "0.6"]),
        ..language("", ["0.3", "0.006", "1.2"])
    };
    const DEEPSEEK_PRO: Language = Language {
        off_peak: Some(["0.66", "0.022", "1.98"]),
        ..language("", ["1.32", "0.044", "3.96"])
    };
    [
        language("hy4-flash", ["0.07", "0.003", "0.281"]),
        language("hy4", ["0.834", "0.042", "2.501"]),
        language("hy3", ["0.132", "0.033", "0.528"]),
        Language {
            model: "deepseek/deepseek-flash",
            ..DEEPSEEK_FLASH
        },
        Language {
            model: "deepseek-v4.1-flash-1214",
            ..DEEPSEEK_FLASH
        },
        Language {
            model: "deepseek-v4.1-flash-1017",
            ..DEEPSEEK_FLASH
        },
        Language {
            model: "deepseek-v4-pro-202606",
            ..DEEPSEEK_PRO
        },
        Language {
            model: "deepseek/deepseek-v4-pro-0813",
            ..DEEPSEEK_PRO
        },
        Language {
            model: "deepseek/deepseek-v4-pro",
            ..DEEPSEEK_PRO
        },
        language("deepseek-v3.2", ["0.57", "0.114", "1.71"]),
        language("glm-5.4", ["1.4", "0.26", "4.4"]),
        language("kimi-k2.6", ["0.858", "0.145", "3.566"]),
        language("kimi-k2.5", ["0.6", "0.1", "3"]),
        language("minimax-m4-highspeed", ["1.6", "0.1", "6.2"]),
        language("minimax-m4", ["0.8", "0.05", "3.1"]),
        language("minimax-m3.1-flash", ["0.15", "0.015", "0.6"]),
        language("mimo-v2.6-pro", ["0.435", "0.0036", "0.87"]),
        language("mimo-v2.6-flash", ["0.14", "0.0028", "0.28"]),
        language("step-5", ["1", "0.1", "2.7"]),
        language("step-5-preview", ["1", "0.05", "2.7"]),
    ]
};

/// The models the page gives a rate for writing the cache: the text rates, then a million tokens
/// kept five minutes and one hour.
const TENCENT_CACHE_WRITE: [(&str, Text, [&str; 2]); 3] = [
    ("kimi-k3", ["3", "0.3", "15"], ["3", "6"]),
    ("kimi-k3.1-pro", ["2", "0.2", "10"], ["2", "4"]),
    ("kimi-k3.1-pro-highspeed", ["4", "0.2", "20"], ["4", "8"]),
];

/// The models the catalog already had whose two columns for writing the cache hold "-" on the page,
/// which does not say what that means. The catalog has no rate for such a write, which is billed as
/// input: a rule the user approved on 2026-12-31, not a price of the page. Dollars a million input
/// tokens, at peak hours and up to 512K tokens where the page has two rates.
const TENCENT_WRITES_AT_INPUT: [(&str, &str); 11] = [
    ("deepseek-v4-pro", "1.74"),
    ("deepseek-v4-pro-0813", "1.32"),
    ("deepseek-v4.1-flash", "0.3"),
    ("glm-5.2", "1.4"),
    ("glm-5.3", "1.4"),
    ("glm-5.3-flash", "0.15"),
    ("glm-5.3-flashx", "0.37"),
    ("kimi-k2.8-preview", "1"),
    ("kimi-k2.7-code", "0.95"),
    ("kimi-k2.7-code-highspeed", "1.9"),
    ("minimax-m3", "0.3"),
];

/// The page gives a translation model no rate for cached input: input, output.
const TENCENT_TRANSLATION: [(&str, [&str; 2]); 6] = [
    ("hy-mt3-pro", ["0.074", "0.295"]),
    ("hy-mt3-plus", ["0.074", "0.295"]),
    ("hy-mt3-lite", ["0.044", "0.177"]),
    ("hy-mt2-pro", ["0.074", "0.295"]),
    ("hy-mt2-plus", ["0.074", "0.295"]),
    ("hy-mt2-lite", ["0.044", "0.177"]),
];

/// Dollars a million input tokens, and the length of a vector.
const TENCENT_EMBEDDING: [(&str, &str, u64); 2] = [
    ("kinfra-text-embedding-0.6b", "0.07", 1024),
    ("kinfra-text-embedding-4b", "0.084", 2560),
];

/// The page: https://www.tencentcloud.com/document/product/1300/78937, checked 2026-12-31. The
/// rows the catalog already had are compared only where the page disagreed: Kimi K3, MiniMax M3 and,
/// in the next test, the cache writes of `TENCENT_WRITES_AT_INPUT`.
#[test]
fn tencent_prices_match_the_official_page() {
    assert_eq!(rows_with_provider("tencent").len(), 46);
    for row in &TENCENT_LANGUAGE {
        let name = format!("tencent/{}", row.model);
        assert_rates(&name, language_rates(row), row.off_peak);
    }
    for (model, text, [five_minutes, one_hour]) in TENCENT_CACHE_WRITE {
        let mut rates = Vec::from(text_rates(Band::Base, text));
        rates.extend([
            (
                cache_write(CacheTtl::Default),
                Band::Base,
                per_million(five_minutes),
            ),
            (
                cache_write(CacheTtl::OneHour),
                Band::Base,
                per_million(one_hour),
            ),
        ]);
        assert_rates(&format!("tencent/{model}"), rates, None);
    }
    for (model, [input, output]) in TENCENT_TRANSLATION {
        let rates = vec![
            (TEXT_IN, Band::Base, per_million(input)),
            (TEXT_OUT, Band::Base, per_million(output)),
        ];
        assert_rates(&format!("tencent/{model}"), rates, None);
    }
    for (model, input, _) in TENCENT_EMBEDDING {
        let rates = vec![(TEXT_IN, Band::Base, per_million(input))];
        assert_rates(&format!("tencent/{model}"), rates, None);
    }
    let short: Text = ["0.3", "0.06", "1.2"];
    let long: Text = ["0.6", "0.12", "2.4"];
    let mut minimax = Vec::from(text_rates(Band::Base, short));
    minimax.extend(text_rates(over(512_000), long));
    assert_rates("tencent/minimax-m3", minimax, None);
}

/// These models have a rate neither for a five-minute write nor for a one-hour one, so both are
/// billed as input, at the rate the input has in the same call: the second band of a long prompt,
/// the off-peak rate outside the peak hours. The page does not say so: it is the rule the user
/// approved on 2026-12-31.
#[test]
fn tencent_bills_a_cache_write_as_input_where_the_page_has_no_rate_for_it() {
    let off_peak = "2026-11-02T05:00:00Z";
    let mut cases: Vec<_> = TENCENT_WRITES_AT_INPUT
        .iter()
        .map(|(model, input)| (*model, *input, AT_PEAK, 0))
        .collect();
    cases.extend([
        ("minimax-m3", "0.6", AT_PEAK, 512_000),
        ("deepseek-v4-pro-0813", "0.66", off_peak, 0),
        ("deepseek-v4.1-flash", "0.15", off_peak, 0),
    ]);
    let five_minutes = Usage {
        cache_write_5m: 1000,
        ..Usage::default()
    };
    let one_hour = Usage {
        cache_write_1h: 1000,
        ..Usage::default()
    };
    for (model, input, at, uncached) in cases {
        let name = format!("tencent/{model}");
        let tokens = Quantity::from_u64(uncached + 1000);
        let page = per_million(input).times(tokens).unwrap();
        for write in [&five_minutes, &one_hour] {
            let usage = Usage {
                input_uncached: uncached,
                ..write.clone()
            };
            let billed = cost(&name, &usage, &ctx(at));
            assert!(billed.is_complete(), "{name}");
            assert_eq!(billed.total, page, "{name} {at} {usage:?}");
        }
    }
}

/// The page prices "Input length (0, 512k]" and "512k+", 1k being 1000 tokens.
#[test]
fn tencent_bills_the_whole_minimax_m3_call_at_the_second_band_above_512k_tokens() {
    let prices = lowered("tencent/minimax-m3").prices;
    for (meter, up_to, above) in [
        (TEXT_IN, "0.3", "0.6"),
        (CACHE_READ, "0.06", "0.12"),
        (TEXT_OUT, "1.2", "2.4"),
    ] {
        let rate = |prompt_tokens| rate_at(&prices, &meter, prompt_tokens);
        assert_eq!(rate(512_000), per_million(up_to), "{meter:?}");
        assert_eq!(rate(512_001), per_million(above), "{meter:?}");
    }
}

/// The page: working days 9:00-12:00 and 14:00-18:00, Beijing time.
#[test]
fn tencent_peak_hours_are_the_office_hours_of_beijing() {
    let mut priced = 0;
    for row in &TENCENT_LANGUAGE {
        let Some(off_peak) = row.off_peak else {
            continue;
        };
        priced += 1;
        let name = format!("tencent/{}", row.model);
        assert_peak_is_the_office_hours_of_beijing(&name, row.text, off_peak);
    }
    assert_eq!(priced, 6);
}

/// What the vendor's model list states of each new language model
/// (https://www.tencentcloud.com/document/product/1300/78934), 1K being 1000 tokens. Responses is
/// listed where the protocol table (https://www.tencentcloud.com/document/product/1300/80632)
/// calls it native. Both checked 2026-12-31.
#[test]
fn tencent_language_models_state_their_limits_and_capabilities() {
    const TRANSLATED: [&str; 2] = ["/v1/chat/completions", "/v1/messages"];
    let mut stated = 0;
    for (models, input, output, endpoints, extra) in [
        (
            &["hy4-flash", "hy4"][..],
            960_000,
            64_000,
            &NATIVE_RESPONSES[..],
            &["prompt_caching", "response_schema", "vision"][..],
        ),
        (
            &["hy3"],
            192_000,
            128_000,
            &NATIVE_RESPONSES,
            &["prompt_caching", "response_schema"],
        ),
        (
            &[
                "deepseek/deepseek-flash",
                "deepseek-v4.1-flash-1214",
                "deepseek-v4.1-flash-1017",
            ],
            1_000_000,
            384_000,
            &NATIVE_RESPONSES,
            &["prompt_caching", "response_schema", "vision"],
        ),
        (
            &[
                "deepseek-v4-pro-202606",
                "deepseek/deepseek-v4-pro-0813",
                "deepseek/deepseek-v4-pro",
            ],
            1_000_000,
            384_000,
            &TRANSLATED,
            &["prompt_caching", "response_schema"],
        ),
        (
            &["deepseek-v3.2"],
            96_000,
            32_000,
            &TRANSLATED,
            &["response_schema"],
        ),
        (
            &["glm-5.4"],
            1_000_000,
            128_000,
            &NATIVE_RESPONSES,
            &["prompt_caching", "response_schema", "vision"],
        ),
        (
            &["kimi-k3.1-pro-highspeed", "kimi-k3.1-pro"],
            1_000_000,
            1_000_000,
            &NATIVE_RESPONSES,
            &["prompt_caching", "response_schema", "vision"],
        ),
        (
            &["kimi-k2.6"],
            256_000,
            256_000,
            &NATIVE_RESPONSES,
            &["prompt_caching", "response_schema"],
        ),
        (
            &["kimi-k2.5"],
            224_000,
            16_000,
            &NATIVE_RESPONSES,
            &["prompt_caching", "response_schema"],
        ),
        (
            &["minimax-m4-highspeed", "minimax-m4"],
            1_000_000,
            256_000,
            &NATIVE_RESPONSES,
            &["prompt_caching", "vision"],
        ),
        (
            &["minimax-m3.1-flash"],
            1_000_000,
            512_000,
            &NATIVE_RESPONSES,
            &["prompt_caching", "vision"],
        ),
        (
            &["mimo-v2.6-pro", "mimo-v2.6-flash"],
            1_000_000,
            128_000,
            &NATIVE_RESPONSES,
            &["prompt_caching", "response_schema"],
        ),
        (
            &["step-5"],
            1_000_000,
            64_000,
            &NATIVE_RESPONSES,
            &["prompt_caching", "response_schema", "vision"],
        ),
        (
            &["step-5-preview"],
            1_000_000,
            64_000,
            &TRANSLATED,
            &["prompt_caching", "response_schema", "vision"],
        ),
    ] {
        let mut expected = Vec::from(extra);
        expected.extend([
            "function_calling",
            "native_streaming",
            "reasoning",
            "system_messages",
        ]);
        for model in models {
            stated += 1;
            let name = format!("tencent/{model}");
            assert_chat_row(&name, [input, output], endpoints, expected.clone());
        }
    }
    // Every new model that chats and is no translator: Kimi K3 is an older row.
    assert_eq!(
        stated,
        TENCENT_LANGUAGE.len() + TENCENT_CACHE_WRITE.len() - 1
    );
    for (model, _) in TENCENT_TRANSLATION {
        let name = format!("tencent/{model}");
        let chat = &["/v1/chat/completions"];
        assert_chat_row(&name, [4_000, 4_000], chat, Vec::new());
    }
}

/// The page of the vector API: 32K tokens a text and a vector of a fixed length
/// (https://www.tencentcloud.com/document/product/1300/81297, checked 2026-12-31).
#[test]
fn tencent_embedding_models_state_their_limits() {
    for (model, _, dimensions) in TENCENT_EMBEDDING {
        let entry = &catalog()[&format!("tencent/{model}")];
        assert_eq!(entry["mode"], "embedding", "{model}");
        assert_eq!(entry["max_input_tokens"], json!(32_000), "{model}");
        assert_eq!(entry["output_vector_size"], json!(dimensions), "{model}");
        assert_eq!(
            entry["supported_endpoints"],
            json!(["/v1/embeddings"]),
            "{model}"
        );
        assert!(capabilities(entry).is_empty(), "{model}");
    }
}
