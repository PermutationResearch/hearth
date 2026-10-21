//! A provider's event stream, cut anywhere by the network: the frames must
//! not depend on where the cuts fall, and nothing may panic.
#![no_main]
use hearth_agent_provider_http::fuzzing::sse;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (Vec<u8>, Vec<usize>)| {
    let (bytes, cuts) = input;
    let whole = sse(&bytes, &[]);
    let cut = sse(&bytes, &cuts);
    match (&whole, &cut) {
        (Ok(a), Ok(b)) => assert_eq!(a, b, "frames depend on how the stream was cut"),
        (Err(_), Err(_)) => {}
        _ => panic!("whole stream {whole:?}, cut stream {cut:?}"),
    }
});
