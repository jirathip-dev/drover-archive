#![no_main]

use drover_core::gate;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let body = String::from_utf8_lossy(data);
    let form = vec!["docs".to_string()];
    let _ = gate::unfit(&body, &form);
    let _ = gate::unfit(&body, &[]);
    let _ = gate::follow_ups(&body);
    let _ = gate::reflow(&body);
    let _ = gate::no_proof(&body);
    let _ = gate::repro_block(&body);
    let _ = gate::form_only(&body, &form);
});
