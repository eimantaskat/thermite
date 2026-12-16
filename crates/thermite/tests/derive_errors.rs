// trybuild compiles each file and compares the compiler's output with the .stderr file next to it
#[test]
fn derive_model_reports_mistakes_at_compile_time() {
    trybuild::TestCases::new().compile_fail("tests/derive_errors/*.rs");
}

#[cfg(not(feature = "regex"))]
#[test]
fn derive_model_refuses_a_pattern_without_the_regex_feature() {
    trybuild::TestCases::new().compile_fail("tests/derive_errors/without_regex/*.rs");
}

#[cfg(feature = "time")]
#[test]
fn derive_model_refuses_an_offset_date_time_not_read_as_rfc_3339() {
    trybuild::TestCases::new().compile_fail("tests/derive_errors/with_time/*.rs");
}

#[cfg(not(feature = "time"))]
#[test]
fn derive_model_refuses_time_types_without_the_time_feature() {
    trybuild::TestCases::new().compile_fail("tests/derive_errors/without_time/*.rs");
}
