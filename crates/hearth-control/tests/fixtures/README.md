Test-only key material, generated for these tests with
`openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256`. Never used
outside the test suite. The provider key lives inline in `tests/common/idp.rs`.
