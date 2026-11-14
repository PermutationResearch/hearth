//! What the fuzz targets in the repository's `fuzz/` drive: the stream
//! framer and every codec's decoders, on bytes a provider (or anyone between
//! it and Hearth) could send. Compiled only under `--cfg fuzzing`.

use crate::generic::{HttpCodec, SseDecoder};

/// One decoded SSE frame: its event name and its data.
pub type Frame = (Option<String>, String);

/// Decode `bytes` as they would arrive cut at `cuts` (positions modulo the
/// length): every frame, and whether the stream ended cleanly; `Err` once a
/// record is invalid.
pub fn sse(bytes: &[u8], cuts: &[usize]) -> Result<(Vec<Frame>, bool), String> {
    let mut decoder = SseDecoder::default();
    let mut frames = Vec::new();
    let mut at = 0;
    let mut ends: Vec<usize> = cuts.iter().map(|c| c % (bytes.len() + 1)).collect();
    ends.sort_unstable();
    ends.push(bytes.len());
    for end in ends {
        frames.extend(
            decoder
                .push(&bytes[at..end])?
                .into_iter()
                .map(|f| (f.event, f.data)),
        );
        at = end;
    }
    Ok((frames, decoder.finish().is_ok()))
}

/// Run codec `which` (0 OpenAI-compatible, 1 Anthropic, 2 Responses, by
/// and 3 ChatGPT plan, by remainder) over `body`, buffered, and over each line of it as an SSE
/// record's data, with `event` as the record's event name. Only a panic is
/// a finding; refusing bad input is the decoders' job.
pub fn decode(which: u8, event: Option<&str>, body: &[u8]) {
    fn run(codec: impl HttpCodec, event: Option<&str>, body: &[u8]) {
        let _ = codec.decode(body);
        if let Ok(text) = std::str::from_utf8(body) {
            for line in text.lines() {
                let _ = codec.decode_sse(event, line);
            }
        }
    }
    match which % 4 {
        0 => run(crate::openai::fuzz_codec(), event, body),
        1 => run(crate::anthropic::fuzz_codec(), event, body),
        2 => run(crate::responses::fuzz_codec(), event, body),
        _ => run(crate::responses::fuzz_plan_codec(), event, body),
    }
}
