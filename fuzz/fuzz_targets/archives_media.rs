#![no_main]
//! D-142: the PPTX, plain ZIP, MP4 and RAR analyzers and their decode
//! validators.
use lazare::signatures::{
    analyze_with_limits, validate_deep_detail, FileType, Need, PdfEofMode, ValidationLimits,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let limits = ValidationLimits::new(1 << 20);
    for kind in [FileType::Pptx, FileType::Zip, FileType::Mp4, FileType::Rar] {
        for at_limit in [false, true] {
            if let Need::Analyzed(analysis) =
                analyze_with_limits(kind, data, at_limit, PdfEofMode::Smart, limits)
            {
                let end = analysis.end.min(data.len());
                let _ = validate_deep_detail(kind, &data[..end], &analysis, limits);
            }
        }
    }
});
