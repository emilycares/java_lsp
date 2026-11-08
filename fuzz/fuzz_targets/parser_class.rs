#![no_main]

use dto::SourceDestination;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = class::load_class(
        data,
        SourceDestination::None,
        false,
    );
});
