//! The model and DSP base descriptors must use the same numeric ranges.

use lambda_dsp::{Kernel, Unit, base::Base};
use lambda_model::range;

#[test]
fn channel_and_bus_ranges_match_the_base_descriptors() {
    // Fader and pan are shared by channels and buses. Direct send and cue
    // gain primitives have a wider range and no matching descriptors.
    for (key, model_range, unit) in [
        ("trim_db", range::TRIM_DB, Unit::Db),
        ("delay_ms", range::ALIGN_MS, Unit::Ms),
        ("fader_db", range::FADER_DB, Unit::Db),
        ("pan_percent", range::PAN, Unit::Percent),
    ] {
        let descriptor = Base::PARAMS
            .iter()
            .find(|descriptor| descriptor.key == key)
            .expect("shared base parameter must have a descriptor");
        assert_eq!(model_range, descriptor.min..=descriptor.max, "{key}");
        assert_eq!(descriptor.unit, unit, "{key}");
    }
}
