//! A thread's stored provider binding, as any text: decoding never panics,
//! and a binding that decodes encodes to text that decodes to it again.
#![no_main]
use hearth_provider_registry::ProviderBinding;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(binding) = ProviderBinding::decode(text) {
        let encoded = binding.encode().expect("a decoded binding encodes");
        let again = ProviderBinding::decode(&encoded).expect("its encoding decodes");
        assert_eq!(again, binding);
    }
});
