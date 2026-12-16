//! Volcengine Ark Responses ([协调方按推荐裁定 2026-12-07：ruling 200]). Ark may leave out fields
//! the OpenAI Responses shape requires; the reference (`volcengine/responses/transformation.py`,
//! `transform_streaming_response`, `_fill_missing_fields`, `_default_for_annotation` and
//! `transform_response_api_response`, git a713ed6bab) fills them before parsing, and so does this
//! hook, on the raw JSON:
//!
//! - a stream event's `response` object without `output` gets `[]` and without `created_at`
//!   gets `0` (the reference's default for a missing integer);
//! - an event of a known type without one of its integer fields gets the reference's value: `0`,
//!   except `sequence_number` of `response.output_item.done`, which defaults to `1`;
//! - a response body without `output` gets `[]` (the reference keeps such a body through
//!   `model_construct`), and a `created_at` sent as a fraction or a numeric string becomes the
//!   whole seconds (`safe_convert_created_field`); one that is not a number is left out, where the
//!   reference writes the current time.
//!
//! Optional fields the reference sets to `null` are left absent: the typed protocol reads absent
//! and `null` alike. Chat and embeddings ([协调方按推荐裁定 2026-12-07：ruling 189], OpenAI shaped)
//! pass unchanged; the hook covers every protocol the spec declares.

use litellm_ports::provider::{Protocol, ProtocolSet};
use serde_json::{Map, Number, Value};

use super::{CompatQuirks, QuirkCx, QuirkError};

const ID: &str = "volcengine";

const OUTPUT_INDEX: (&str, u64) = ("output_index", 0);
const CONTENT_INDEX: (&str, u64) = ("content_index", 0);
const TEXT_PART: &[(&str, u64)] = &[OUTPUT_INDEX, CONTENT_INDEX];

/// The integer fields each event type requires, with the value filled in when Ark leaves one out
/// (the event models of the reference's `get_event_model_class`).
const EVENT_INTEGERS: [(&str, &[(&str, u64)]); 12] = [
    ("response.output_item.added", &[OUTPUT_INDEX]),
    (
        "response.output_item.done",
        &[OUTPUT_INDEX, ("sequence_number", 1)],
    ),
    ("response.content_part.added", TEXT_PART),
    ("response.content_part.done", TEXT_PART),
    ("response.output_text.delta", TEXT_PART),
    ("response.output_text.done", TEXT_PART),
    (
        "response.output_text.annotation.added",
        &[OUTPUT_INDEX, CONTENT_INDEX, ("annotation_index", 0)],
    ),
    ("response.refusal.delta", TEXT_PART),
    ("response.refusal.done", TEXT_PART),
    ("response.function_call_arguments.delta", &[OUTPUT_INDEX]),
    ("response.function_call_arguments.done", &[OUTPUT_INDEX]),
    ("error", &[("sequence_number", 0)]),
];

pub struct Volcengine;

pub static VOLCENGINE: Volcengine = Volcengine;

impl CompatQuirks for Volcengine {
    fn id(&self) -> &'static str {
        ID
    }

    fn protocols(&self) -> ProtocolSet {
        ProtocolSet::EMPTY
            .with(Protocol::Chat)
            .with(Protocol::Responses)
            .with(Protocol::Embeddings)
    }

    fn rewrites_raw(&self, cx: &QuirkCx<'_>) -> bool {
        cx.protocol == Protocol::Responses
    }

    fn rewrite_raw(&self, _cx: &QuirkCx<'_>, body: &mut Value) -> Result<(), QuirkError> {
        let object = body.as_object_mut().ok_or_else(|| QuirkError {
            quirk: ID,
            reason: "a Responses answer is not a JSON object".to_owned(),
        })?;
        let Some(kind) = object
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            fill_response(object);
            whole_created_at(object);
            return Ok(());
        };
        if let Some(Value::Object(response)) = object.get_mut("response") {
            fill_response(response);
            response
                .entry("created_at")
                .or_insert_with(|| Value::from(0_u64));
        }
        if let Some((_, fields)) = EVENT_INTEGERS.iter().find(|(name, _)| *name == kind) {
            for (field, default) in *fields {
                object
                    .entry(*field)
                    .or_insert_with(|| Value::from(*default));
            }
        }
        Ok(())
    }
}

fn fill_response(response: &mut Map<String, Value>) {
    response
        .entry("output")
        .or_insert_with(|| Value::Array(Vec::new()));
}

/// `created_at` in whole seconds: a fraction is cut, a numeric string read; any other value but
/// an integer or `null` is left out.
fn whole_created_at(response: &mut Map<String, Value>) {
    let seconds = match response.get("created_at") {
        None | Some(Value::Null) => return,
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => return,
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
        Some(_) => None,
    };
    match seconds
        .filter(|seconds| seconds.is_finite())
        .and_then(|seconds| i64::try_from(seconds.trunc() as i128).ok())
    {
        Some(whole) => {
            response.insert("created_at".to_owned(), Value::Number(Number::from(whole)));
        }
        None => {
            response.remove("created_at");
        }
    }
}
