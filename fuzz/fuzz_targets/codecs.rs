//! Any reply body, buffered or streamed, through each model API's decoder
//! (OpenAI-compatible, Anthropic, OpenAI Responses): refusing it is fine,
//! panicking is not.
#![no_main]
use hearth_agent_provider_http::fuzzing::decode;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (u8, Option<String>, Vec<u8>)| {
    let (which, event, body) = input;
    decode(which, event.as_deref(), &body);
});
